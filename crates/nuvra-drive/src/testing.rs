//! Servidor simulado para testes (sem rede). Conta chamadas e pode simular "sem conexão".

use crate::transport::{HttpRequest, HttpResponse, Method, Transport, TransportError};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

type HandlerFn = dyn Fn(&HttpRequest) -> HttpResponse + Send + Sync;

pub struct FakeTransport {
    handler: Box<HandlerFn>,
    count: AtomicUsize,
    offline: AtomicBool,
    log: Mutex<Vec<HttpRequest>>,
}

impl FakeTransport {
    pub fn new(handler: impl Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static) -> Self {
        Self {
            handler: Box::new(handler),
            count: AtomicUsize::new(0),
            offline: AtomicBool::new(false),
            log: Mutex::new(Vec::new()),
        }
    }
    /// Pedidos que chegaram ao "servidor".
    pub fn count(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }
    pub fn set_offline(&self, v: bool) {
        self.offline.store(v, Ordering::SeqCst);
    }
    pub fn requests(&self) -> Vec<HttpRequest> {
        self.log.lock().unwrap().clone()
    }
}

impl Transport for FakeTransport {
    fn send(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError> {
        if self.offline.load(Ordering::SeqCst) {
            return Err(TransportError("rede indisponível (simulado)".into()));
        }
        self.count.fetch_add(1, Ordering::SeqCst);
        self.log.lock().unwrap().push(req.clone());
        Ok((self.handler)(req))
    }
}

// ------------------------------------------------------------------ Drive simulado

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

pub const FAKE_ROOT: &str = "root-id";

#[derive(Debug, Clone)]
pub struct FakeFile {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub parents: Vec<String>,
    pub content: Option<Vec<u8>>,
    pub version: u64,
    pub modified_s: u64,
    pub trashed: bool,
    pub shortcut_target: Option<String>,
}

#[derive(Default)]
struct DriveState {
    files: BTreeMap<String, FakeFile>,
    changes: Vec<String>,
    /// Cursores abaixo deste número estão expirados.
    min_cursor: usize,
    next_id: u64,
    page_size: usize,
    fail_next: VecDeque<u16>,
    content_requests: usize,
    content_bytes: u64,
    requests: Vec<HttpRequest>,
    clock: u64,
    next_gen: u64,
    sessions: BTreeMap<String, Session>,
    next_session: u64,
    /// Respostas perdidas: o servidor faz o efeito, mas o cliente recebe erro de rede.
    drop_responses: usize,
    /// O próximo envio concluído grava um byte trocado (testa a conferência de MD5).
    corrupt_next_upload: bool,
    uploads_completed: usize,
    upload_bytes: u64,
    /// O próximo envio concluído grava no servidor, mas a resposta se perde.
    drop_completion: usize,
    /// Falha só nos PUT de partes do envio (ex.: 503 no meio do arquivo).
    fail_next_chunk: VecDeque<u16>,
}

#[derive(Debug, Clone)]
struct Session {
    /// `Some(id)` atualiza; `None` cria com os metadados de `create`.
    existing: Option<String>,
    create: Option<(String, String, String)>,
    size: u64,
    data: Vec<u8>,
}

/// "Meu Drive" em memória, servido pela mesma API REST v3 que o cliente real usa.
pub struct FakeDrive {
    state: Arc<Mutex<DriveState>>,
    offline: Arc<AtomicBool>,
}

impl Default for FakeDrive {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeDrive {
    pub fn new() -> Self {
        let mut st = DriveState {
            page_size: 100,
            clock: 1_796_378_400,
            ..Default::default()
        };
        st.files.insert(
            FAKE_ROOT.into(),
            FakeFile {
                id: FAKE_ROOT.into(),
                name: "Meu Drive".into(),
                mime: crate::drive::FOLDER_MIME.into(),
                parents: vec![],
                content: None,
                version: 1,
                modified_s: st.clock,
                trashed: false,
                shortcut_target: None,
            },
        );
        Self {
            state: Arc::new(Mutex::new(st)),
            offline: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn transport(&self) -> Arc<dyn Transport> {
        Arc::new(FakeDriveTransport {
            state: self.state.clone(),
            offline: self.offline.clone(),
        })
    }

    fn insert(
        &self,
        parent: &str,
        name: &str,
        mime: &str,
        content: Option<&[u8]>,
        target: Option<&str>,
    ) -> String {
        let mut st = self.state.lock().unwrap();
        st.next_id += 1;
        let id = format!("f{:05}", st.next_id);
        drop(st);
        self.insert_with_id(&id, parent, name, mime, content, target)
    }

    fn insert_with_id(
        &self,
        id: &str,
        parent: &str,
        name: &str,
        mime: &str,
        content: Option<&[u8]>,
        target: Option<&str>,
    ) -> String {
        let mut st = self.state.lock().unwrap();
        st.clock += 1;
        let id = id.to_owned();
        let f = FakeFile {
            id: id.clone(),
            name: name.into(),
            mime: mime.into(),
            parents: vec![parent.into()],
            content: content.map(<[u8]>::to_vec),
            version: 1,
            modified_s: st.clock,
            trashed: false,
            shortcut_target: target.map(Into::into),
        };
        st.files.insert(id.clone(), f);
        st.changes.push(id.clone());
        id
    }

    pub fn add_folder(&self, parent: &str, name: &str) -> String {
        self.insert(parent, name, crate::drive::FOLDER_MIME, None, None)
    }
    pub fn add_file(&self, parent: &str, name: &str, content: &[u8]) -> String {
        self.insert(
            parent,
            name,
            "application/octet-stream",
            Some(content),
            None,
        )
    }
    pub fn add_doc(&self, parent: &str, name: &str) -> String {
        self.insert(
            parent,
            name,
            "application/vnd.google-apps.document",
            None,
            None,
        )
    }
    pub fn add_shortcut(&self, parent: &str, name: &str, target: &str) -> String {
        self.insert(
            parent,
            name,
            crate::drive::SHORTCUT_MIME,
            None,
            Some(target),
        )
    }

    fn mutate(&self, id: &str, f: impl FnOnce(&mut FakeFile)) {
        let mut st = self.state.lock().unwrap();
        st.clock += 1;
        let clock = st.clock;
        let file = st.files.get_mut(id).expect("arquivo existe");
        f(file);
        file.version += 1;
        file.modified_s = clock;
        st.changes.push(id.into());
    }
    pub fn rename(&self, id: &str, name: &str) {
        self.mutate(id, |f| f.name = name.into());
    }
    pub fn move_to(&self, id: &str, parent: &str) {
        self.mutate(id, |f| f.parents = vec![parent.into()]);
    }
    pub fn set_content(&self, id: &str, content: &[u8]) {
        self.mutate(id, |f| f.content = Some(content.to_vec()));
    }
    pub fn trash(&self, id: &str) {
        self.mutate(id, |f| f.trashed = true);
    }
    /// Simula remoção definitiva feita por outro cliente (o Nuvra nunca faz isso).
    pub fn remove_by_other_client(&self, id: &str) {
        let mut st = self.state.lock().unwrap();
        st.files.remove(id);
        st.changes.push(id.into());
    }
    pub fn exists(&self, id: &str) -> bool {
        self.state.lock().unwrap().files.contains_key(id)
    }
    pub fn cursor(&self) -> String {
        self.state.lock().unwrap().changes.len().to_string()
    }
    /// Invalida todos os cursores já entregues (o Google expira cursores antigos).
    pub fn expire_cursors(&self) {
        let mut st = self.state.lock().unwrap();
        st.changes.push(FAKE_ROOT.into());
        st.min_cursor = st.changes.len();
    }
    pub fn set_page_size(&self, n: usize) {
        self.state.lock().unwrap().page_size = n.max(1);
    }
    pub fn fail_next(&self, statuses: &[u16]) {
        self.state.lock().unwrap().fail_next.extend(statuses);
    }
    pub fn set_offline(&self, v: bool) {
        self.offline.store(v, Ordering::SeqCst);
    }
    pub fn content_requests(&self) -> usize {
        self.state.lock().unwrap().content_requests
    }
    pub fn content_bytes(&self) -> u64 {
        self.state.lock().unwrap().content_bytes
    }
    pub fn requests_to_server(&self) -> Vec<HttpRequest> {
        self.state.lock().unwrap().requests.clone()
    }
    pub fn content_of(&self, id: &str) -> Option<Vec<u8>> {
        self.state.lock().unwrap().files.get(id)?.content.clone()
    }
    pub fn file(&self, id: &str) -> Option<FakeFile> {
        self.state.lock().unwrap().files.get(id).cloned()
    }
    /// Arquivos (não na lixeira) com este nome nesta pasta.
    pub fn find(&self, parent: &str, name: &str) -> Vec<FakeFile> {
        self.state
            .lock()
            .unwrap()
            .files
            .values()
            .filter(|f| f.name == name && f.parents.first().map(String::as_str) == Some(parent))
            .cloned()
            .collect()
    }
    pub fn children(&self, parent: &str) -> Vec<FakeFile> {
        self.state
            .lock()
            .unwrap()
            .files
            .values()
            .filter(|f| f.parents.first().map(String::as_str) == Some(parent))
            .cloned()
            .collect()
    }
    pub fn drop_next_responses(&self, n: usize) {
        self.state.lock().unwrap().drop_responses = n;
    }
    /// O servidor conclui o próximo envio, mas o cliente não recebe a resposta.
    pub fn drop_next_upload_completion(&self) {
        self.state.lock().unwrap().drop_completion += 1;
    }
    pub fn corrupt_next_upload(&self) {
        self.state.lock().unwrap().corrupt_next_upload = true;
    }
    pub fn expire_sessions(&self) {
        self.state.lock().unwrap().sessions.clear();
    }
    pub fn uploads_completed(&self) -> usize {
        self.state.lock().unwrap().uploads_completed
    }
    pub fn upload_bytes(&self) -> u64 {
        self.state.lock().unwrap().upload_bytes
    }
    pub fn fail_next_chunks(&self, statuses: &[u16]) {
        self.state.lock().unwrap().fail_next_chunk.extend(statuses);
    }
    /// Nenhum item na lixeira foi excluído de vez e nada foi apagado por DELETE.
    pub fn deletes_received(&self) -> usize {
        self.state
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|r| r.method == Method::Delete || r.url.contains("emptyTrash"))
            .count()
    }

    pub fn md5_of(&self, id: &str) -> Option<String> {
        let st = self.state.lock().unwrap();
        st.files.get(id)?.content.as_ref().map(|c| md5_hex(c))
    }
}

pub fn md5_hex(b: &[u8]) -> String {
    use md5::{Digest, Md5};
    Md5::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

struct FakeDriveTransport {
    state: Arc<Mutex<DriveState>>,
    offline: Arc<AtomicBool>,
}

fn file_json(f: &FakeFile) -> serde_json::Value {
    let mut v = serde_json::json!({
        "id": f.id, "name": f.name, "mimeType": f.mime, "parents": f.parents,
        "trashed": f.trashed, "version": f.version.to_string(),
        "modifiedTime": iso(f.modified_s),
    });
    if let Some(c) = &f.content {
        v["size"] = serde_json::json!(c.len().to_string());
        v["md5Checksum"] = serde_json::json!(md5_hex(c));
    }
    if let Some(t) = &f.shortcut_target {
        v["shortcutDetails"] = serde_json::json!({ "targetId": t });
    }
    v
}

fn iso(secs: u64) -> String {
    // Suficiente para testes: segundos dentro de 2026-12-04.
    let base = 1_796_342_400u64; // 2026-12-04T00:00:00Z
    let d = secs.saturating_sub(base);
    format!(
        "2026-12-04T{:02}:{:02}:{:02}.000Z",
        (d / 3600) % 24,
        (d / 60) % 60,
        d % 60
    )
}

fn json_resp(status: u16, v: serde_json::Value) -> HttpResponse {
    HttpResponse::new(status, serde_json::to_vec(&v).unwrap())
}

impl Transport for FakeDriveTransport {
    fn send(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError> {
        if self.offline.load(Ordering::SeqCst) {
            return Err(TransportError("rede indisponível (simulado)".into()));
        }
        let mut st = self.state.lock().unwrap();
        st.requests.push(req.clone());
        if !req
            .header_value("Authorization")
            .is_some_and(|a| a.starts_with("Bearer "))
        {
            return Ok(json_resp(401, serde_json::json!({"error": {"code": 401}})));
        }
        if let Some(code) = st.fail_next.pop_front() {
            let reason = if code == 403 {
                "userRateLimitExceeded"
            } else {
                "backendError"
            };
            return Ok(json_resp(
                code,
                serde_json::json!({"error": {"code": code, "errors": [{"reason": reason}]}}),
            ));
        }
        let url = url::Url::parse(&req.url).map_err(|e| TransportError(e.to_string()))?;
        let q: std::collections::HashMap<String, String> = url.query_pairs().into_owned().collect();
        if let Some(up) = url.path().strip_prefix("/upload/drive/v3") {
            let up = up.to_owned();
            drop(st);
            let resp = self.upload(req, &up, &q);
            if resp.status == 0 {
                return Err(TransportError(
                    "resposta perdida depois de gravar (simulado)".into(),
                ));
            }
            let mut st = self.state.lock().unwrap();
            if st.drop_responses > 0 {
                st.drop_responses -= 1;
                return Err(TransportError("resposta perdida (simulado)".into()));
            }
            return Ok(resp);
        }
        let path = url.path().strip_prefix("/drive/v3").unwrap_or("");
        let ps = st.page_size;
        let resp = match (req.method, path) {
            (Method::Get, "/about") => json_resp(
                200,
                serde_json::json!({"storageQuota": {"limit": "1000000", "usage": "1234"}}),
            ),
            (Method::Get, "/changes/startPageToken") => json_resp(
                200,
                serde_json::json!({"startPageToken": st.changes.len().to_string()}),
            ),
            (Method::Get, "/changes") => {
                let n: usize = match q.get("pageToken").and_then(|t| t.parse().ok()) {
                    Some(n) if n >= st.min_cursor && n <= st.changes.len() => n,
                    _ => return Ok(json_resp(404, serde_json::json!({"error": {"code": 404}}))),
                };
                let end = (n + ps).min(st.changes.len());
                let items: Vec<serde_json::Value> = st.changes[n..end]
                    .iter()
                    .map(|id| match st.files.get(id) {
                        Some(f) => serde_json::json!({"changeType": "file", "fileId": id, "removed": false, "file": file_json(f)}),
                        None => serde_json::json!({"changeType": "file", "fileId": id, "removed": true}),
                    })
                    .collect();
                let mut v = serde_json::json!({ "changes": items });
                if end < st.changes.len() {
                    v["nextPageToken"] = serde_json::json!(end.to_string());
                } else {
                    v["newStartPageToken"] = serde_json::json!(st.changes.len().to_string());
                }
                json_resp(200, v)
            }
            (Method::Get, "/files") => {
                let query = q.get("q").cloned().unwrap_or_default();
                let mut all: Vec<&FakeFile> = st
                    .files
                    .values()
                    .filter(|f| !f.trashed && f.id != FAKE_ROOT)
                    .collect();
                if let Some(rest) = query.strip_prefix("name = '") {
                    let name = rest.split('\'').next().unwrap_or("");
                    all.retain(|f| {
                        f.name == name && f.parents.first().map(String::as_str) == Some(FAKE_ROOT)
                    });
                } else if let Some(rest) = query.strip_prefix('\'') {
                    let parent = rest.split('\'').next().unwrap_or("");
                    let parent = if parent == "root" { FAKE_ROOT } else { parent };
                    all.retain(|f| f.parents.first().map(String::as_str) == Some(parent));
                } else if query != "trashed = false" {
                    return Ok(json_resp(400, serde_json::json!({"error": {"code": 400}})));
                }
                let off: usize = q.get("pageToken").and_then(|t| t.parse().ok()).unwrap_or(0);
                let end = (off + ps).min(all.len());
                let files: Vec<_> = all[off.min(end)..end]
                    .iter()
                    .map(|f| file_json(f))
                    .collect();
                let mut v = serde_json::json!({ "files": files });
                if end < all.len() {
                    v["nextPageToken"] = serde_json::json!(end.to_string());
                }
                json_resp(200, v)
            }
            (Method::Get, "/files/generateIds") => {
                let n: u64 = q.get("count").and_then(|c| c.parse().ok()).unwrap_or(10);
                let mut ids = Vec::new();
                for _ in 0..n.min(1000) {
                    st.next_gen += 1;
                    ids.push(format!("g{:06}", st.next_gen));
                }
                json_resp(200, serde_json::json!({ "ids": ids }))
            }
            (Method::Post, "/files") => {
                let body: serde_json::Value =
                    serde_json::from_slice(req.body.as_deref().unwrap_or(b"{}"))
                        .unwrap_or_default();
                if let Some(id) = body["id"].as_str() {
                    if st.files.contains_key(id) {
                        return Ok(json_resp(
                            409,
                            serde_json::json!({"error": {"code": 409, "errors": [{"reason": "fileIdInUse"}]}}),
                        ));
                    }
                    let id = id.to_owned();
                    let parent = body["parents"][0].as_str().unwrap_or(FAKE_ROOT).to_owned();
                    let name = body["name"].as_str().unwrap_or("sem nome").to_owned();
                    let mime = body["mimeType"]
                        .as_str()
                        .unwrap_or("application/octet-stream")
                        .to_owned();
                    drop(st);
                    let d = self.drive();
                    d.insert_with_id(&id, &parent, &name, &mime, None, None);
                    let st = self.state.lock().unwrap();
                    return Ok(json_resp(200, file_json(&st.files[&id])));
                }
                let parent = body["parents"][0].as_str().unwrap_or(FAKE_ROOT);
                let parent = if parent == "root" {
                    FAKE_ROOT.to_owned()
                } else {
                    parent.to_owned()
                };
                let name = body["name"].as_str().unwrap_or("sem nome").to_owned();
                let mime = body["mimeType"]
                    .as_str()
                    .unwrap_or("application/octet-stream")
                    .to_owned();
                drop(st);
                let id = FakeDrive {
                    state: self.state.clone(),
                    offline: self.offline.clone(),
                }
                .insert(&parent, &name, &mime, None, None);
                return Ok(json_resp(200, serde_json::json!({ "id": id })));
            }
            (m, p) if p.starts_with("/files/") => {
                let id = &p["/files/".len()..];
                let id = if id == "root" { FAKE_ROOT } else { id };
                let Some(f) = st.files.get(id).cloned() else {
                    return Ok(json_resp(404, serde_json::json!({"error": {"code": 404}})));
                };
                match m {
                    Method::Get if q.get("alt").map(String::as_str) == Some("media") => {
                        let Some(content) = f.content else {
                            return Ok(json_resp(
                                403,
                                serde_json::json!({"error": {"errors": [{"reason": "fileNotDownloadable"}]}}),
                            ));
                        };
                        st.content_requests += 1;
                        let (a, b) = match req
                            .header_value("Range")
                            .and_then(|r| r.strip_prefix("bytes="))
                        {
                            Some(r) => {
                                let mut it = r.split('-');
                                let a: usize = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                                let b: usize = it
                                    .next()
                                    .and_then(|x| x.parse().ok())
                                    .unwrap_or(content.len() - 1);
                                (a, b.min(content.len().saturating_sub(1)))
                            }
                            None => (0, content.len().saturating_sub(1)),
                        };
                        if a >= content.len() {
                            return Ok(HttpResponse::new(416, Vec::new()));
                        }
                        st.content_bytes += (b + 1 - a) as u64;
                        HttpResponse::new(206, content[a..=b].to_vec())
                    }
                    Method::Get => json_resp(200, file_json(&f)),
                    Method::Patch => {
                        drop(st);
                        let d = self.drive();
                        let body: serde_json::Value =
                            serde_json::from_slice(req.body.as_deref().unwrap_or(b"{}"))
                                .unwrap_or_default();
                        if let Some(p) = q.get("addParents") {
                            d.move_to(id, p);
                        }
                        if let Some(n) = body["name"].as_str() {
                            if d.file(id).is_some_and(|f| f.name != n) {
                                d.rename(id, n);
                            }
                        }
                        if body["trashed"].as_bool() == Some(true) {
                            d.trash(id);
                        }
                        let st = self.state.lock().unwrap();
                        let mut st = st;
                        if st.drop_responses > 0 {
                            st.drop_responses -= 1;
                            return Err(TransportError("resposta perdida (simulado)".into()));
                        }
                        return Ok(json_resp(200, file_json(&st.files[id])));
                    }
                    _ => json_resp(400, serde_json::json!({"error": {"code": 400}})),
                }
            }
            _ => json_resp(400, serde_json::json!({"error": {"code": 400}})),
        };
        Ok(resp)
    }
}

impl FakeDriveTransport {
    fn drive(&self) -> FakeDrive {
        FakeDrive {
            state: self.state.clone(),
            offline: self.offline.clone(),
        }
    }

    /// Envio retomável (`/upload/drive/v3/...`), como o do Google: sessão aberta por POST
    /// (novo) ou PATCH (existente), partes por PUT com `Content-Range`, 308 até completar.
    fn upload(
        &self,
        req: &HttpRequest,
        path: &str,
        q: &std::collections::HashMap<String, String>,
    ) -> HttpResponse {
        let mut st = self.state.lock().unwrap();
        let size: u64 = req
            .header_value("X-Upload-Content-Length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let body: serde_json::Value = req
            .body
            .as_deref()
            .and_then(|b| serde_json::from_slice(b).ok())
            .unwrap_or_default();
        // Como o Google: a sessão volta no mesmo caminho do pedido que a abriu
        // (`/files` para arquivo novo, `/files/{id}` para conteúdo novo de arquivo existente).
        let open = |st: &mut DriveState, sess: Session| {
            st.next_session += 1;
            let sid = format!("S{}", st.next_session);
            st.sessions.insert(sid.clone(), sess);
            let mut r = HttpResponse::new(200, Vec::new());
            r.headers.push((
                "Location".into(),
                format!(
                    "https://www.googleapis.com/upload/drive/v3{path}?uploadType=resumable&upload_id={sid}"
                ),
            ));
            r
        };
        match (req.method, path) {
            (Method::Post, "/files") if !q.contains_key("upload_id") => {
                let id = body["id"].as_str().unwrap_or("").to_owned();
                if id.is_empty() {
                    return json_resp(400, serde_json::json!({"error": {"code": 400}}));
                }
                if st.files.contains_key(&id) {
                    return json_resp(
                        409,
                        serde_json::json!({"error": {"code": 409, "errors": [{"reason": "fileIdInUse"}]}}),
                    );
                }
                let parent = body["parents"][0].as_str().unwrap_or(FAKE_ROOT).to_owned();
                let name = body["name"].as_str().unwrap_or("sem nome").to_owned();
                open(
                    &mut st,
                    Session {
                        existing: None,
                        create: Some((id, parent, name)),
                        size,
                        data: Vec::new(),
                    },
                )
            }
            (Method::Patch, p) if p.starts_with("/files/") => {
                let id = p["/files/".len()..].to_owned();
                if !st.files.contains_key(&id) {
                    return json_resp(404, serde_json::json!({"error": {"code": 404}}));
                }
                open(
                    &mut st,
                    Session {
                        existing: Some(id),
                        create: None,
                        size,
                        data: Vec::new(),
                    },
                )
            }
            (Method::Put, p) if p == "/files" || p.starts_with("/files/") => {
                let Some(sid) = q.get("upload_id") else {
                    return json_resp(400, serde_json::json!({"error": {"code": 400}}));
                };
                if let Some(code) = st.fail_next_chunk.pop_front() {
                    return json_resp(code, serde_json::json!({"error": {"code": code}}));
                }
                let Some(mut sess) = st.sessions.get(sid).cloned() else {
                    return json_resp(404, serde_json::json!({"error": {"code": 404}}));
                };
                let range = req.header_value("Content-Range").unwrap_or("").to_owned();
                let data = req.body.clone().unwrap_or_default();
                if let Some(rest) = range.strip_prefix("bytes ") {
                    if !rest.starts_with('*') {
                        let start: u64 = rest
                            .split('-')
                            .next()
                            .and_then(|x| x.parse().ok())
                            .unwrap_or(0);
                        if start > sess.data.len() as u64 {
                            // Buraco: o cliente tem que perguntar onde parou.
                            return Self::incomplete(sess.data.len() as u64);
                        }
                        sess.data.truncate(start as usize);
                        sess.data.extend_from_slice(&data);
                        st.upload_bytes += data.len() as u64;
                    }
                }
                if (sess.data.len() as u64) < sess.size {
                    let have = sess.data.len() as u64;
                    st.sessions.insert(sid.clone(), sess);
                    return Self::incomplete(have);
                }
                // Completo: grava o arquivo.
                st.sessions.remove(sid);
                let mut content = sess.data.clone();
                if std::mem::take(&mut st.corrupt_next_upload) && !content.is_empty() {
                    content[0] ^= 0xff;
                }
                st.uploads_completed += 1;
                drop(st);
                let d = self.drive();
                let id = match (&sess.existing, &sess.create) {
                    (Some(id), _) => {
                        if !d.exists(id) {
                            return json_resp(404, serde_json::json!({"error": {"code": 404}}));
                        }
                        d.set_content(id, &content);
                        id.clone()
                    }
                    (None, Some((id, parent, name))) => {
                        if d.exists(id) {
                            d.set_content(id, &content);
                        } else {
                            d.insert_with_id(
                                id,
                                parent,
                                name,
                                "application/octet-stream",
                                Some(&content),
                                None,
                            );
                        }
                        id.clone()
                    }
                    _ => return json_resp(400, serde_json::json!({"error": {"code": 400}})),
                };
                let mut st = self.state.lock().unwrap();
                if st.drop_completion > 0 {
                    st.drop_completion -= 1;
                    return HttpResponse::new(0, Vec::new());
                }
                json_resp(200, file_json(&st.files[&id]))
            }
            _ => json_resp(400, serde_json::json!({"error": {"code": 400}})),
        }
    }

    fn incomplete(have: u64) -> HttpResponse {
        let mut r = HttpResponse::new(308, Vec::new());
        if have > 0 {
            r.headers
                .push(("Range".into(), format!("bytes=0-{}", have - 1)));
        }
        r
    }
}

/// Token fixo para testes.
pub struct StaticToken;

impl crate::drive::TokenSource for StaticToken {
    fn token(&self) -> Result<String, nuvra_core::provider::ProviderError> {
        Ok("token-de-teste".into())
    }
    fn invalidate(&self) {}
}
