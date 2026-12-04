//! Cliente da API do Google Drive v3: listar, mudanças, baixar e enviar (retomável).
//!
//! Novas tentativas com espera crescente (`min(2^n s + até 1 s, 64 s)`) para 429, 403 de
//! limite de chamadas e 5xx, como recomenda o Google. 401 renova o acesso uma vez.

use crate::guard::GuardedTransport;
use crate::transport::{HttpRequest, HttpResponse, Method, Transport};
use nuvra_core::db::NewItem;
use nuvra_core::model::ItemKind;
use nuvra_core::provider::{
    Change, ChangesPage, CloudProvider, ListPage, ProviderError, Quota, RemoteFile, UploadStatus,
    UploadTarget,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

pub const API: &str = "https://www.googleapis.com/drive/v3";
pub const FOLDER_MIME: &str = "application/vnd.google-apps.folder";
pub const SHORTCUT_MIME: &str = "application/vnd.google-apps.shortcut";
const GOOGLE_APPS: &str = "application/vnd.google-apps.";
const FILE_FIELDS: &str = "id,name,mimeType,parents,size,modifiedTime,md5Checksum,trashed,version,shortcutDetails(targetId)";
const MAX_RETRIES: u32 = 6;
const MAX_BACKOFF: Duration = Duration::from_secs(64);

/// Fonte do token de acesso (a conta do serviço ou um token fixo nos testes).
pub trait TokenSource: Send + Sync {
    fn token(&self) -> Result<String, ProviderError>;
    /// O Google recusou o token atual (401): renovar na próxima chamada.
    fn invalidate(&self);
}

/// O que vira a raiz da pasta montada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// "Meu Drive" inteiro (uso normal).
    MyDrive,
    /// Só a pasta de testes, por ID. Toda chamada passa pela trava (`GuardedTransport`).
    TestFolder(String),
}

pub type Sleeper = Arc<dyn Fn(Duration) + Send + Sync>;

pub struct DriveClient {
    transport: Arc<dyn Transport>,
    tokens: Arc<dyn TokenSource>,
    scope: Scope,
    base: String,
    sleep: Sleeper,
    /// ID real da raiz (o apelido "root" do Drive vira um ID na primeira consulta).
    root_cache: std::sync::OnceLock<String>,
}

impl DriveClient {
    /// Uso normal: "Meu Drive".
    pub fn my_drive(transport: Arc<dyn Transport>, tokens: Arc<dyn TokenSource>) -> Self {
        Self {
            transport,
            tokens,
            scope: Scope::MyDrive,
            base: API.into(),
            sleep: Arc::new(std::thread::sleep),
            root_cache: Default::default(),
        }
    }

    /// Arnês de testes: só a pasta `test_root_id`, com a trava sempre ligada.
    /// Não existe forma de criar um cliente de teste apontando para "Meu Drive".
    pub fn test_folder(
        transport: Arc<dyn Transport>,
        tokens: Arc<dyn TokenSource>,
        test_root_id: &str,
    ) -> Self {
        let guarded: Arc<dyn Transport> = Arc::new(GuardedTransport::new(transport, test_root_id));
        Self {
            transport: guarded,
            tokens,
            scope: Scope::TestFolder(test_root_id.into()),
            base: API.into(),
            sleep: Arc::new(std::thread::sleep),
            root_cache: Default::default(),
        }
    }

    pub fn with_sleeper(mut self, sleep: Sleeper) -> Self {
        self.sleep = sleep;
        self
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    fn root_id(&self) -> &str {
        match &self.scope {
            Scope::MyDrive => "root",
            Scope::TestFolder(id) => id,
        }
    }

    /// Envia com autenticação e novas tentativas. Devolve só respostas 2xx (ou 206).
    pub fn call(&self, req: HttpRequest) -> Result<HttpResponse, ProviderError> {
        self.call_accept(req, &[])
    }

    /// Como `call`, mas devolve também os status em `accept` (ex.: 308 do envio retomável).
    pub fn call_accept(
        &self,
        req: HttpRequest,
        accept: &[u16],
    ) -> Result<HttpResponse, ProviderError> {
        let mut renewed = false;
        let mut attempt = 0u32;
        loop {
            let token = self.tokens.token()?;
            let mut r = req.clone();
            r.headers
                .push(("Authorization".into(), format!("Bearer {token}")));
            let resp = match self.transport.send(&r) {
                Ok(resp) => resp,
                Err(_) if attempt < 2 => {
                    self.backoff(&mut attempt);
                    continue;
                }
                Err(_) => return Err(ProviderError::Offline),
            };
            match resp.status {
                200..=299 => return Ok(resp),
                s if accept.contains(&s) => return Ok(resp),
                crate::guard::REFUSED_STATUS => {
                    return Err(ProviderError::Refused(
                        reason_message(&resp.body).unwrap_or_else(|| "trava de testes".into()),
                    ));
                }
                401 if !renewed => {
                    renewed = true;
                    self.tokens.invalidate();
                }
                401 => return Err(ProviderError::Disconnected),
                s if retryable(s, &resp.body) => {
                    if attempt >= MAX_RETRIES {
                        return Err(if s >= 500 {
                            ProviderError::Offline
                        } else {
                            ProviderError::RateLimited
                        });
                    }
                    self.backoff(&mut attempt);
                }
                404 => return Err(ProviderError::NotFound),
                409 => return Err(ProviderError::AlreadyExists),
                400 if reason(&resp.body).as_deref() == Some("fileIdInUse") => {
                    return Err(ProviderError::AlreadyExists);
                }
                403 => {
                    return Err(ProviderError::Forbidden(
                        reason(&resp.body).unwrap_or_else(|| "403".into()),
                    ));
                }
                s => return Err(ProviderError::Protocol(format!("HTTP {s}"))),
            }
        }
    }

    fn backoff(&self, attempt: &mut u32) {
        let jitter_ms = nuvra_drive_jitter();
        let wait =
            Duration::from_secs(1u64 << (*attempt).min(6)) + Duration::from_millis(jitter_ms);
        (self.sleep)(wait.min(MAX_BACKOFF));
        *attempt += 1;
    }

    fn get_json<T: for<'de> Deserialize<'de>>(&self, url: String) -> Result<T, ProviderError> {
        let resp = self.call(HttpRequest::new(Method::Get, url))?;
        serde_json::from_slice(&resp.body)
            .map_err(|_| ProviderError::Protocol("JSON inválido".into()))
    }

    fn url(&self, path: &str, query: &[(&str, &str)]) -> String {
        let mut u = url::Url::parse(&format!("{}{path}", self.base)).expect("URL base válida");
        if !query.is_empty() {
            u.query_pairs_mut().extend_pairs(query);
        }
        u.into()
    }

    fn real_root(&self) -> Result<String, ProviderError> {
        match self.root_cache.get() {
            Some(r) => Ok(r.clone()),
            None => Ok(CloudProvider::root(self)?.id),
        }
    }

    fn list_children_page(
        &self,
        folder: &str,
        token: Option<&str>,
    ) -> Result<FileList, ProviderError> {
        let q = format!("'{folder}' in parents and trashed = false");
        let fields = format!("nextPageToken,files({FILE_FIELDS})");
        let mut query = vec![
            ("q", q.as_str()),
            ("pageSize", "1000"),
            ("fields", fields.as_str()),
            ("spaces", "drive"),
        ];
        if let Some(t) = token {
            query.push(("pageToken", t));
        }
        self.get_json(self.url("/files", &query))
    }

    /// Cria (ou reaproveita) a pasta `Nuvra-Teste` na raiz do "Meu Drive". É a única escrita fora
    /// da trava, e só cria essa pasta: não lê, move nem altera nada existente.
    pub fn bootstrap_test_folder(
        transport: Arc<dyn Transport>,
        tokens: Arc<dyn TokenSource>,
    ) -> Result<String, ProviderError> {
        let c = Self::my_drive(transport, tokens);
        let q = format!(
            "name = 'Nuvra-Teste' and mimeType = '{FOLDER_MIME}' and 'root' in parents and trashed = false"
        );
        let found: FileList = c.get_json(c.url(
            "/files",
            &[("q", &q), ("fields", "files(id)"), ("spaces", "drive")],
        ))?;
        if let Some(f) = found.files.first() {
            return Ok(f.id.clone());
        }
        let req = HttpRequest::new(Method::Post, c.url("/files", &[("fields", "id")]))
            .json(&serde_json::json!({ "name": "Nuvra-Teste", "mimeType": FOLDER_MIME, "parents": ["root"] }));
        let created: DriveFile = serde_json::from_slice(&c.call(req)?.body)
            .map_err(|_| ProviderError::Protocol("JSON".into()))?;
        Ok(created.id)
    }
}

impl DriveClient {
    fn put_session(
        &self,
        session: &str,
        range: String,
        body: Vec<u8>,
    ) -> Result<UploadStatus, ProviderError> {
        if !valid_session(session) {
            return Err(ProviderError::SessionExpired);
        }
        let mut req =
            HttpRequest::new(Method::Put, session.to_owned()).header("Content-Range", range);
        req.body = Some(body);
        let resp = match self.call_accept(req, &[308]) {
            Ok(r) => r,
            Err(ProviderError::NotFound) => return Err(ProviderError::SessionExpired),
            Err(ProviderError::Protocol(s)) if s == "HTTP 410" => {
                return Err(ProviderError::SessionExpired);
            }
            // Trava de testes sem registro da sessão (ex.: depois de reiniciar): nova sessão.
            Err(ProviderError::Refused(_)) => return Err(ProviderError::SessionExpired),
            Err(e) => return Err(e),
        };
        if resp.status == 308 {
            let have = resp
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("range"))
                .and_then(|(_, v)| v.strip_prefix("bytes=0-"))
                .and_then(|n| n.parse::<u64>().ok())
                .map(|n| n + 1)
                .unwrap_or(0);
            return Ok(UploadStatus::Incomplete(have));
        }
        let root = self.real_root()?;
        Ok(UploadStatus::Done(parse_file(&resp.body, &root)?))
    }
}

fn nuvra_drive_jitter() -> u64 {
    crate::oauth::random_bytes::<2>()
        .map(|b| u16::from_le_bytes(b) as u64 % 1001)
        .unwrap_or(500)
}

fn reason(body: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let r = v
        .pointer("/error/errors/0/reason")
        .or_else(|| v.pointer("/error/status"))?
        .as_str()?;
    Some(
        r.chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .take(60)
            .collect(),
    )
}

fn reason_message(body: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    Some(
        v.pointer("/error/message")?
            .as_str()?
            .chars()
            .take(200)
            .collect(),
    )
}

pub const UPLOAD_API: &str = "https://www.googleapis.com/upload/drive/v3";

/// A URL de sessão tem que ser do próprio Google: o token vai junto em cada parte.
fn valid_session(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host_str() == Some("www.googleapis.com")
            && u.path().starts_with("/upload/drive/v3/files")
    })
}

fn parse_file(body: &[u8], root: &str) -> Result<NewItem, ProviderError> {
    let f: DriveFile =
        serde_json::from_slice(body).map_err(|_| ProviderError::Protocol("JSON".into()))?;
    f.to_item(root)
        .ok_or_else(|| ProviderError::Protocol("ID inválido".into()))
}

fn retryable(status: u16, body: &[u8]) -> bool {
    match status {
        429 | 500 | 502 | 503 | 504 => true,
        403 => matches!(
            reason(body).as_deref(),
            Some("rateLimitExceeded" | "userRateLimitExceeded")
        ),
        _ => false,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DriveFile {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    pub parents: Vec<String>,
    pub size: Option<String>,
    pub modified_time: Option<String>,
    pub md5_checksum: Option<String>,
    pub trashed: bool,
    pub version: Option<String>,
    pub shortcut_details: Option<ShortcutDetails>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ShortcutDetails {
    pub target_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct FileList {
    next_page_token: Option<String>,
    files: Vec<DriveFile>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct ChangeList {
    next_page_token: Option<String>,
    new_start_page_token: Option<String>,
    changes: Vec<DriveChange>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct DriveChange {
    change_type: Option<String>,
    removed: bool,
    file_id: Option<String>,
    file: Option<DriveFile>,
}

/// IDs do Drive têm só letras, números, `-` e `_`. Qualquer outra coisa é recusada antes de
/// virar caminho de cache, URL ou consulta.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl DriveFile {
    pub fn to_item(&self, root_id: &str) -> Option<NewItem> {
        if !valid_id(&self.id) {
            return None;
        }
        let (kind, link_target) = if self.mime_type == FOLDER_MIME {
            (ItemKind::Folder, None)
        } else if self.mime_type == SHORTCUT_MIME {
            let t = self
                .shortcut_details
                .as_ref()
                .and_then(|s| s.target_id.clone())
                .filter(|t| valid_id(t));
            (ItemKind::Link, Some(t.unwrap_or_else(|| self.id.clone())))
        } else if self.mime_type.starts_with(GOOGLE_APPS) {
            (ItemKind::Link, Some(self.id.clone()))
        } else {
            (ItemKind::File, None)
        };
        let is_root = self.id == root_id;
        Some(NewItem {
            id: self.id.clone(),
            parent_id: if is_root {
                None
            } else {
                self.parents.first().cloned().filter(|p| valid_id(p))
            },
            remote_name: self.name.clone(),
            kind,
            mime: self.mime_type.clone(),
            size: if kind == ItemKind::File {
                self.size
                    .as_deref()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0)
            } else {
                0
            },
            mtime_ms: self
                .modified_time
                .as_deref()
                .and_then(nuvra_core::time::parse_rfc3339_ms)
                .unwrap_or(0),
            md5: self.md5_checksum.clone(),
            version: self.version.as_deref().and_then(|v| v.parse().ok()),
            link_target,
        })
    }
}

/// Posição retomável da carga completa.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct ListCursor {
    /// Pastas ainda por listar (modo pasta de testes, busca em largura).
    #[serde(default)]
    queue: Vec<String>,
    page: Option<String>,
}

impl CloudProvider for DriveClient {
    fn root(&self) -> Result<NewItem, ProviderError> {
        let fields = FILE_FIELDS;
        let f: DriveFile =
            self.get_json(self.url(&format!("/files/{}", self.root_id()), &[("fields", fields)]))?;
        let mut it = f
            .to_item(&f.id)
            .ok_or_else(|| ProviderError::Protocol("ID inválido".into()))?;
        let _ = self.root_cache.set(it.id.clone());
        it.parent_id = None;
        it.kind = ItemKind::Folder;
        Ok(it)
    }

    fn start_cursor(&self) -> Result<String, ProviderError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct T {
            start_page_token: String,
        }
        let t: T = self.get_json(self.url("/changes/startPageToken", &[]))?;
        Ok(t.start_page_token)
    }

    fn list_page(&self, token: Option<&str>) -> Result<ListPage, ProviderError> {
        // A raiz real do Drive tem outro ID que o apelido "root": precisamos dele para
        // reconhecer os filhos diretos.
        let root = self.real_root()?;
        match &self.scope {
            Scope::MyDrive => {
                let fields = format!("nextPageToken,files({FILE_FIELDS})");
                let mut q = vec![
                    ("q", "trashed = false"),
                    ("pageSize", "1000"),
                    ("fields", fields.as_str()),
                    ("spaces", "drive"),
                    ("corpora", "user"),
                ];
                if let Some(t) = token {
                    q.push(("pageToken", t));
                }
                let list: FileList = self.get_json(self.url("/files", &q))?;
                Ok(ListPage {
                    items: list
                        .files
                        .iter()
                        .filter(|f| !f.trashed)
                        .filter_map(|f| f.to_item(&root))
                        .collect(),
                    next: list.next_page_token,
                })
            }
            Scope::TestFolder(_) => {
                let mut cur: ListCursor = match token {
                    Some(t) => serde_json::from_str(t)
                        .map_err(|_| ProviderError::Protocol("cursor".into()))?,
                    None => ListCursor {
                        queue: vec![root.clone()],
                        page: None,
                    },
                };
                let Some(folder) = cur.queue.first().cloned() else {
                    return Ok(ListPage::default());
                };
                let list = self.list_children_page(&folder, cur.page.as_deref())?;
                let items: Vec<NewItem> =
                    list.files.iter().filter_map(|f| f.to_item(&root)).collect();
                for it in &items {
                    if it.kind == ItemKind::Folder {
                        cur.queue.push(it.id.clone());
                    }
                }
                match list.next_page_token {
                    Some(p) => cur.page = Some(p),
                    None => {
                        cur.queue.remove(0);
                        cur.page = None;
                    }
                }
                let next = (!cur.queue.is_empty())
                    .then(|| serde_json::to_string(&cur).expect("cursor serializável"));
                Ok(ListPage { items, next })
            }
        }
    }

    fn list_subtree(&self, folder_id: &str) -> Result<Vec<NewItem>, ProviderError> {
        if !valid_id(folder_id) {
            return Err(ProviderError::Protocol("ID inválido".into()));
        }
        let root = self.real_root()?;
        let mut out = Vec::new();
        let mut queue = vec![folder_id.to_owned()];
        while let Some(folder) = queue.pop() {
            let mut page: Option<String> = None;
            loop {
                let list = self.list_children_page(&folder, page.as_deref())?;
                for f in &list.files {
                    if let Some(it) = f.to_item(&root) {
                        if it.kind == ItemKind::Folder {
                            queue.push(it.id.clone());
                        }
                        out.push(it);
                    }
                }
                match list.next_page_token {
                    Some(p) => page = Some(p),
                    None => break,
                }
            }
        }
        Ok(out)
    }

    fn changes(&self, page: &str) -> Result<ChangesPage, ProviderError> {
        let root = self.real_root()?;
        let fields = format!(
            "nextPageToken,newStartPageToken,changes(changeType,removed,fileId,file({FILE_FIELDS}))"
        );
        let url = self.url(
            "/changes",
            &[
                ("pageToken", page),
                ("pageSize", "1000"),
                ("fields", fields.as_str()),
                ("spaces", "drive"),
                ("includeRemoved", "true"),
                ("restrictToMyDrive", "true"),
            ],
        );
        let list: ChangeList = match self.get_json(url) {
            Err(ProviderError::NotFound) => return Err(ProviderError::CursorExpired),
            Err(ProviderError::Protocol(s)) if s == "HTTP 400" => {
                return Err(ProviderError::CursorExpired);
            }
            other => other?,
        };
        let mut changes = Vec::new();
        for c in list.changes {
            if c.change_type.as_deref().is_some_and(|t| t != "file") {
                continue;
            }
            let Some(id) = c.file_id.filter(|i| valid_id(i)) else {
                continue;
            };
            match c.file {
                Some(f) if !c.removed && !f.trashed => {
                    if let Some(it) = f.to_item(&root) {
                        changes.push(Change::Upsert(it));
                    }
                }
                _ => changes.push(Change::Removed { id }),
            }
        }
        Ok(ChangesPage {
            changes,
            next_page: list.next_page_token,
            new_cursor: list.new_start_page_token,
        })
    }

    fn download(&self, id: &str, start: u64, end: u64) -> Result<Vec<u8>, ProviderError> {
        if !valid_id(id) || end <= start {
            return Err(ProviderError::Protocol(
                "pedido de download inválido".into(),
            ));
        }
        let req = HttpRequest::new(
            Method::Get,
            self.url(&format!("/files/{id}"), &[("alt", "media")]),
        )
        .header("Range", format!("bytes={start}-{}", end - 1));
        let resp = self.call(req)?;
        let want = (end - start) as usize;
        match resp.status {
            206 if resp.body.len() == want => Ok(resp.body),
            // Servidor ignorou o Range e mandou tudo.
            200 if resp.body.len() as u64 >= end => {
                Ok(resp.body[start as usize..end as usize].to_vec())
            }
            _ => Err(ProviderError::Protocol(
                "download com tamanho inesperado".into(),
            )),
        }
    }

    fn generate_ids(&self, count: u32) -> Result<Vec<String>, ProviderError> {
        #[derive(Deserialize)]
        struct Ids {
            ids: Vec<String>,
        }
        let n = count.clamp(1, 1000).to_string();
        let ids: Ids = self.get_json(self.url(
            "/files/generateIds",
            &[("count", &n), ("space", "drive"), ("type", "files")],
        ))?;
        Ok(ids.ids.into_iter().filter(|i| valid_id(i)).collect())
    }

    fn get(&self, id: &str) -> Result<RemoteFile, ProviderError> {
        if !valid_id(id) {
            return Err(ProviderError::Protocol("ID inválido".into()));
        }
        let root = self.real_root()?;
        let f: DriveFile =
            self.get_json(self.url(&format!("/files/{id}"), &[("fields", FILE_FIELDS)]))?;
        let trashed = f.trashed;
        let item = f
            .to_item(&root)
            .ok_or_else(|| ProviderError::Protocol("ID inválido".into()))?;
        Ok(RemoteFile { item, trashed })
    }

    fn create_folder(&self, id: &str, parent: &str, name: &str) -> Result<NewItem, ProviderError> {
        if !valid_id(id) || !valid_id(parent) {
            return Err(ProviderError::Protocol("ID inválido".into()));
        }
        let root = self.real_root()?;
        let req = HttpRequest::new(Method::Post, self.url("/files", &[("fields", FILE_FIELDS)]))
            .json(&serde_json::json!({
                "id": id, "name": name, "mimeType": FOLDER_MIME, "parents": [parent]
            }));
        parse_file(&self.call(req)?.body, &root)
    }

    fn start_upload(&self, target: &UploadTarget, size: u64) -> Result<String, ProviderError> {
        let base = self.base.replace("/drive/v3", "/upload/drive/v3");
        let req = match target {
            UploadTarget::New { id, parent, name } => {
                if !valid_id(id) || !valid_id(parent) {
                    return Err(ProviderError::Protocol("ID inválido".into()));
                }
                let mut u = url::Url::parse(&format!("{base}/files")).expect("URL");
                u.query_pairs_mut()
                    .append_pair("uploadType", "resumable")
                    .append_pair("fields", FILE_FIELDS);
                HttpRequest::new(Method::Post, String::from(u))
                    .json(&serde_json::json!({ "id": id, "name": name, "parents": [parent] }))
            }
            UploadTarget::Existing { id } => {
                if !valid_id(id) {
                    return Err(ProviderError::Protocol("ID inválido".into()));
                }
                let mut u = url::Url::parse(&format!("{base}/files/{id}")).expect("URL");
                u.query_pairs_mut()
                    .append_pair("uploadType", "resumable")
                    .append_pair("fields", FILE_FIELDS);
                HttpRequest::new(Method::Patch, String::from(u)).json(&serde_json::json!({}))
            }
        }
        .header("X-Upload-Content-Length", size.to_string())
        .header("X-Upload-Content-Type", "application/octet-stream");
        let resp = self.call(req)?;
        let loc = resp
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("location"))
            .map(|(_, v)| v.clone())
            .ok_or_else(|| ProviderError::Protocol("sessão sem endereço".into()))?;
        if !valid_session(&loc) {
            return Err(ProviderError::Protocol(
                "endereço de sessão inesperado".into(),
            ));
        }
        Ok(loc)
    }

    fn upload_status(&self, session: &str, size: u64) -> Result<UploadStatus, ProviderError> {
        self.put_session(session, format!("bytes */{size}"), Vec::new())
    }

    fn upload_chunk(
        &self,
        session: &str,
        offset: u64,
        data: &[u8],
        size: u64,
    ) -> Result<UploadStatus, ProviderError> {
        let range = if data.is_empty() {
            format!("bytes */{size}")
        } else {
            format!("bytes {offset}-{}/{size}", offset + data.len() as u64 - 1)
        };
        self.put_session(session, range, data.to_vec())
    }

    fn move_item(
        &self,
        id: &str,
        name: &str,
        add_parent: Option<&str>,
        remove_parent: Option<&str>,
    ) -> Result<NewItem, ProviderError> {
        if !valid_id(id) || add_parent.is_some_and(|p| !valid_id(p)) {
            return Err(ProviderError::Protocol("ID inválido".into()));
        }
        let root = self.real_root()?;
        let mut q = vec![("fields", FILE_FIELDS)];
        if let Some(a) = add_parent {
            q.push(("addParents", a));
        }
        if let Some(r) = remove_parent.filter(|r| valid_id(r)) {
            q.push(("removeParents", r));
        }
        let req = HttpRequest::new(Method::Patch, self.url(&format!("/files/{id}"), &q))
            .json(&serde_json::json!({ "name": name }));
        parse_file(&self.call(req)?.body, &root)
    }

    fn trash(&self, id: &str) -> Result<(), ProviderError> {
        if !valid_id(id) {
            return Err(ProviderError::Protocol("ID inválido".into()));
        }
        let req = HttpRequest::new(
            Method::Patch,
            self.url(&format!("/files/{id}"), &[("fields", "id,trashed")]),
        )
        .json(&serde_json::json!({ "trashed": true }));
        self.call(req)?;
        Ok(())
    }

    fn quota(&self) -> Result<Quota, ProviderError> {
        let v: serde_json::Value =
            self.get_json(self.url("/about", &[("fields", "storageQuota(limit,usage)")]))?;
        let num = |p: &str| {
            v.pointer(p)
                .and_then(|x| x.as_str())
                .and_then(|s| s.parse::<u64>().ok())
        };
        Ok(Quota {
            limit: num("/storageQuota/limit"),
            usage: num("/storageQuota/usage").unwrap_or(0),
        })
    }
}
