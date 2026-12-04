//! Trava dos testes no Drive real: tudo fica restrito, por ID, à pasta `Nuvra-Teste`.
//!
//! Regras (decididas antes de o pedido sair da máquina; recusa = nada enviado ao Google):
//! - leitura de arquivo/conteúdo só de itens dentro da raiz de testes (ancestral conferido);
//! - listagem só no formato `'<pasta>' in parents and trashed = false` com pasta dentro;
//! - mudanças: permitidas, mas a resposta é filtrada para itens dentro da raiz;
//! - criar/alterar/mover: alvo, origem e destino (pais) dentro da raiz;
//! - DELETE, enviar à lixeira, esvaziar lixeira e qualquer rota desconhecida: sempre recusados.

use crate::transport::{HttpRequest, HttpResponse, Method, Transport, TransportError};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

const DRIVE_PREFIX: &str = "/drive/v3/";
const UPLOAD_PREFIX: &str = "/upload/drive/v3/";
const MAX_DEPTH: usize = 64;

pub struct GuardedTransport {
    inner: Arc<dyn Transport>,
    root: String,
    inside: Mutex<HashSet<String>>,
    outside: Mutex<HashSet<String>>,
    /// Sessões de envio abertas por pedidos que passaram pela trava: (caminho, upload_id)
    /// exatamente como o Google devolveu no `Location`.
    sessions: Mutex<HashSet<(String, String)>>,
}

/// Resposta sintética devolvida quando a trava recusa (nada saiu da máquina).
pub const REFUSED_STATUS: u16 = 451;

impl GuardedTransport {
    pub fn new(inner: Arc<dyn Transport>, test_root_id: &str) -> Self {
        let mut inside = HashSet::new();
        inside.insert(test_root_id.to_owned());
        Self {
            inner,
            root: test_root_id.to_owned(),
            inside: Mutex::new(inside),
            outside: Mutex::new(HashSet::new()),
            sessions: Mutex::new(HashSet::new()),
        }
    }

    /// ID da raiz de testes que esta trava protege.
    pub fn root(&self) -> &str {
        &self.root
    }

    fn refuse(why: &str) -> Result<HttpResponse, TransportError> {
        nuvra_core::log::warn(&format!("trava de testes recusou um pedido: {why}"));
        let body = serde_json::json!({ "error": { "code": REFUSED_STATUS, "status": "NUVRA_TEST_GUARD", "message": why } });
        Ok(HttpResponse::new(
            REFUSED_STATUS,
            serde_json::to_vec(&body).unwrap_or_default(),
        ))
    }

    fn mark_inside(&self, id: &str) {
        self.inside.lock().unwrap().insert(id.to_owned());
    }

    /// `id` está dentro da raiz de testes? Sobe pelos pais consultando só o campo `parents`.
    fn is_inside(&self, id: &str, auth: Option<&str>) -> bool {
        if !crate::drive::valid_id(id) || id == "root" {
            return false;
        }
        let mut chain: Vec<String> = Vec::new();
        let mut cur = id.to_owned();
        for _ in 0..MAX_DEPTH {
            if self.inside.lock().unwrap().contains(&cur) {
                for c in chain {
                    self.mark_inside(&c);
                }
                return true;
            }
            if self.outside.lock().unwrap().contains(&cur) {
                break;
            }
            chain.push(cur.clone());
            let mut req = HttpRequest::new(
                Method::Get,
                format!("https://www.googleapis.com/drive/v3/files/{cur}?fields=parents"),
            );
            if let Some(a) = auth {
                req.headers.push(("Authorization".into(), a.to_owned()));
            }
            let parent = match self.inner.send(&req) {
                Ok(r) if r.status == 200 => r.json().and_then(|v| {
                    v.pointer("/parents/0")
                        .and_then(|p| p.as_str())
                        .map(str::to_owned)
                }),
                _ => None,
            };
            match parent {
                Some(p) if crate::drive::valid_id(&p) => cur = p,
                _ => break,
            }
        }
        let mut out = self.outside.lock().unwrap();
        for c in chain {
            out.insert(c);
        }
        false
    }

    fn check(&self, req: &HttpRequest, url: &url::Url) -> Result<Check, String> {
        let auth = req.header_value("Authorization");
        let path = url.path();
        let q: HashMap<String, String> = url.query_pairs().into_owned().collect();
        if req.method == Method::Delete {
            return Err("excluir é sempre recusado nos testes".into());
        }
        if path.contains("emptyTrash") {
            return Err("esvaziar a lixeira é sempre recusado".into());
        }
        // Partes de sessão são bytes de arquivo, não metadados. Todo outro corpo de
        // escrita precisa ser inspecionável antes de qualquer consulta ao transporte.
        let upload_content = path.starts_with(UPLOAD_PREFIX) && q.contains_key("upload_id");
        if matches!(req.method, Method::Post | Method::Patch | Method::Put) && !upload_content {
            if let Some(body) = &req.body {
                let metadata: serde_json::Value = serde_json::from_slice(body)
                    .map_err(|_| "metadados não inspecionáveis nos testes".to_owned())?;
                if metadata.get("trashed").and_then(|v| v.as_bool()) == Some(true) {
                    return Err("enviar à lixeira é sempre recusado nos testes".into());
                }
            }
        }
        // Pais pedidos em addParents/removeParents (origem e destino de movimento).
        for key in ["addParents", "removeParents"] {
            if let Some(v) = q.get(key) {
                for p in v.split(',').filter(|s| !s.is_empty()) {
                    if !self.is_inside(p, auth) {
                        return Err(format!("{key} fora da pasta de testes"));
                    }
                }
            }
        }
        let body_parents_inside = || -> bool {
            let Some(body) = &req.body else {
                return req.method != Method::Post;
            };
            let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
                return false;
            };
            match v.get("parents") {
                // Sem `parents`, criar cai na raiz do "Meu Drive": só aceito quando o pedido
                // não cria nada (atualização de metadados de item já conferido).
                None => req.method != Method::Post,
                Some(serde_json::Value::Array(ps)) => ps
                    .iter()
                    .all(|p| p.as_str().is_some_and(|p| self.is_inside(p, auth))),
                Some(_) => false,
            }
        };

        let rest = if let Some(r) = path.strip_prefix(DRIVE_PREFIX) {
            r
        } else if let Some(r) = path.strip_prefix(UPLOAD_PREFIX) {
            // Envio: criação com pais dentro, atualização de item dentro, ou parte de uma
            // sessão que a própria trava viu abrir.
            if let Some(sid) = q.get("upload_id") {
                // A sessão vale só no caminho em que foi aberta (`files` ou `files/{id}`).
                return if req.method == Method::Put
                    && self
                        .sessions
                        .lock()
                        .unwrap()
                        .contains(&(path.to_owned(), sid.clone()))
                {
                    Ok(Check::Pass)
                } else {
                    Err("sessão de envio desconhecida".into())
                };
            }
            return match (req.method, r.strip_prefix("files").unwrap_or("x")) {
                (Method::Post, "") if body_parents_inside() => Ok(Check::RegisterSession),
                (Method::Patch, id) if id.starts_with('/') && self.is_inside(&id[1..], auth) => {
                    Ok(Check::RegisterSession)
                }
                _ => Err("envio fora da pasta de testes".into()),
            };
        } else {
            return Err("rota fora da API do Drive".into());
        };

        match (req.method, rest) {
            (Method::Get, "about")
            | (Method::Get, "changes/startPageToken")
            | (Method::Get, "files/generateIds") => Ok(Check::Pass),
            (Method::Get, "changes") => Ok(Check::FilterChanges),
            (Method::Get, "files") => {
                let query = q.get("q").map(String::as_str).unwrap_or("");
                match parse_children_query(query) {
                    Some(folder) if self.is_inside(&folder, auth) => Ok(Check::MarkListed),
                    _ => Err("listagem fora da pasta de testes".into()),
                }
            }
            (Method::Post, "files") => {
                if body_parents_inside() && req.body.is_some() {
                    Ok(Check::MarkCreated)
                } else {
                    Err("criação fora da pasta de testes".into())
                }
            }
            (m, r) if r.starts_with("files/") => {
                let id = &r["files/".len()..];
                if id.contains('/') {
                    // ex.: files/{id}/copy, /permissions, /revisions — fora do escopo dos testes
                    return Err("operação de arquivo não permitida nos testes".into());
                }
                let inside = self.is_inside(id, auth);
                match m {
                    Method::Get if inside => Ok(Check::Pass),
                    Method::Patch | Method::Put if inside && body_parents_inside() => {
                        Ok(Check::Pass)
                    }
                    _ => Err("arquivo fora da pasta de testes".into()),
                }
            }
            _ => Err("rota não permitida nos testes".into()),
        }
    }

    fn filter_changes(&self, resp: HttpResponse, auth: Option<&str>) -> HttpResponse {
        let Some(mut v) = resp.json() else {
            return resp;
        };
        if let Some(changes) = v.get_mut("changes").and_then(|c| c.as_array_mut()) {
            changes.retain(|c| {
                let id = c.get("fileId").and_then(|i| i.as_str()).unwrap_or("");
                if self.inside.lock().unwrap().contains(id) {
                    return true;
                }
                let parent = c.pointer("/file/parents/0").and_then(|p| p.as_str());
                match parent {
                    Some(p) if self.is_inside(p, auth) => {
                        self.mark_inside(id);
                        true
                    }
                    _ => false,
                }
            });
        }
        HttpResponse {
            status: resp.status,
            headers: resp.headers,
            body: serde_json::to_vec(&v).unwrap_or_default(),
        }
    }
}

enum Check {
    Pass,
    RegisterSession,
    MarkListed,
    MarkCreated,
    FilterChanges,
}

/// Aceita só `'<id>' in parents and trashed = false` (com espaços opcionais).
fn parse_children_query(q: &str) -> Option<String> {
    let q = q.trim();
    let rest = q.strip_prefix('\'')?;
    let end = rest.find('\'')?;
    let id = &rest[..end];
    let tail: String = rest[end + 1..]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    (tail == "in parents and trashed = false" && crate::drive::valid_id(id)).then(|| id.to_owned())
}

impl Transport for GuardedTransport {
    fn send(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError> {
        let Ok(url) = url::Url::parse(&req.url) else {
            return Self::refuse("URL inválida");
        };
        if url.host_str() != Some("www.googleapis.com") {
            return Self::refuse("host não permitido");
        }
        let check = match self.check(req, &url) {
            Ok(c) => c,
            Err(why) => return Self::refuse(&why),
        };
        let resp = self.inner.send(req)?;
        if !(200..300).contains(&resp.status) {
            return Ok(resp);
        }
        Ok(match check {
            Check::Pass => resp,
            Check::FilterChanges => self.filter_changes(resp, req.header_value("Authorization")),
            Check::MarkListed => {
                if let Some(files) = resp.json().and_then(|v| v.get("files").cloned()) {
                    for f in files.as_array().into_iter().flatten() {
                        if let Some(id) = f.get("id").and_then(|i| i.as_str()) {
                            self.mark_inside(id);
                        }
                    }
                }
                resp
            }
            Check::RegisterSession => {
                let loc = resp
                    .headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("location"))
                    .and_then(|(_, v)| url::Url::parse(v).ok());
                if let Some(u) = loc {
                    if let Some((_, sid)) = u.query_pairs().find(|(k, _)| k == "upload_id") {
                        self.sessions
                            .lock()
                            .unwrap()
                            .insert((u.path().to_owned(), sid.into_owned()));
                    }
                }
                resp
            }
            Check::MarkCreated => {
                if let Some(id) = resp
                    .json()
                    .and_then(|v| v.get("id").and_then(|i| i.as_str()).map(str::to_owned))
                {
                    self.mark_inside(&id);
                }
                resp
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeDrive;

    fn guarded(d: &Arc<FakeDrive>) -> (GuardedTransport, String) {
        let root = d.add_folder("root-id", "Nuvra-Teste");
        (GuardedTransport::new(d.transport(), &root), root)
    }

    fn body(mut r: HttpRequest, b: &[u8]) -> HttpRequest {
        r.body = Some(b.to_vec());
        r
    }

    fn req(m: Method, path: &str) -> HttpRequest {
        HttpRequest::new(m, format!("https://www.googleapis.com{path}"))
            .header("Authorization", "Bearer t")
    }

    /// Conteúdo novo de arquivo existente: o Google devolve a sessão em `files/{id}`.
    /// Ela vale só nesse caminho; o mesmo `upload_id` em outro caminho é recusado.
    #[test]
    fn update_session_is_bound_to_the_path_google_returned() {
        let d = Arc::new(FakeDrive::new());
        let (g, root) = guarded(&d);
        let a = d.add_file(&root, "a.txt", b"1");
        let b = d.add_file(&root, "b.txt", b"2");
        let start = g
            .send(
                &req(
                    Method::Patch,
                    &format!("/upload/drive/v3/files/{a}?uploadType=resumable"),
                )
                .header("X-Upload-Content-Length", "1")
                .json(&serde_json::json!({})),
            )
            .unwrap();
        assert_eq!(start.status, 200);
        let loc = start
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("location"))
            .map(|(_, v)| url::Url::parse(v).unwrap())
            .unwrap();
        let sid = loc
            .query_pairs()
            .find(|(k, _)| k == "upload_id")
            .unwrap()
            .1
            .into_owned();
        assert_eq!(loc.path(), format!("/upload/drive/v3/files/{a}"));
        for other in [
            format!("/upload/drive/v3/files?uploadType=resumable&upload_id={sid}"),
            format!("/upload/drive/v3/files/{b}?uploadType=resumable&upload_id={sid}"),
        ] {
            let before = d.requests_to_server().len();
            let r = g.send(&body(req(Method::Put, &other), b"9")).unwrap();
            assert_eq!(r.status, REFUSED_STATUS, "{other}");
            assert_eq!(
                d.requests_to_server().len(),
                before,
                "{other} chegou ao inner"
            );
        }
        let ok = g
            .send(&body(
                req(
                    Method::Put,
                    &format!("/upload/drive/v3/files/{a}?uploadType=resumable&upload_id={sid}"),
                )
                .header("Content-Range", "bytes 0-0/1"),
                b"9",
            ))
            .unwrap();
        assert!(ok.status < 300, "envio na sessão certa: {}", ok.status);
        assert_eq!(d.content_of(&a).unwrap(), b"9");
        assert_eq!(d.content_of(&b).unwrap(), b"2");
    }

    #[test]
    fn refuses_everything_outside_and_never_deletes() {
        let d = Arc::new(FakeDrive::new());
        let (g, root) = guarded(&d);
        let inside = d.add_file(&root, "dentro.txt", b"ok");
        let sub = d.add_folder(&root, "sub");
        let deep = d.add_file(&sub, "fundo.txt", b"ok");
        let outside = d.add_file("root-id", "pessoal.txt", b"privado");
        let out_folder = d.add_folder("root-id", "Fotos");
        let before = d.requests_to_server();

        let refused = |r: HttpRequest| {
            let resp = g.send(&r).unwrap();
            assert_eq!(resp.status, REFUSED_STATUS, "{r:?} deveria ser recusado");
        };
        // Leitura e conteúdo fora da raiz.
        refused(req(Method::Get, &format!("/drive/v3/files/{outside}")));
        refused(req(
            Method::Get,
            &format!("/drive/v3/files/{outside}?alt=media"),
        ));
        refused(req(Method::Get, "/drive/v3/files/root"));
        refused(req(Method::Get, "/drive/v3/files?q=trashed%20%3D%20false"));
        refused(req(
            Method::Get,
            &format!(
                "/drive/v3/files?q='{out_folder}'%20in%20parents%20and%20trashed%20%3D%20false"
            ),
        ));
        // Exclusão e lixeira: sempre recusadas, mesmo dentro.
        refused(req(Method::Delete, &format!("/drive/v3/files/{inside}")));
        refused(req(Method::Delete, "/drive/v3/files/trash"));
        refused(req(Method::Delete, "/drive/v3/files/emptyTrash"));
        // Escrita fora, movimento com origem ou destino fora.
        refused(
            req(Method::Patch, &format!("/drive/v3/files/{outside}"))
                .json(&serde_json::json!({"name": "x"})),
        );
        refused(req(
            Method::Patch,
            &format!("/drive/v3/files/{inside}?addParents={out_folder}&removeParents={root}"),
        ));
        refused(req(
            Method::Patch,
            &format!("/drive/v3/files/{outside}?addParents={root}&removeParents=root-id"),
        ));
        refused(req(
            Method::Patch,
            &format!("/drive/v3/files/{inside}?addParents={sub}&removeParents=root-id"),
        ));
        refused(
            req(Method::Post, "/drive/v3/files")
                .json(&serde_json::json!({"name": "x", "parents": ["root"]})),
        );
        refused(req(Method::Post, "/drive/v3/files").json(&serde_json::json!({"name": "x"})));
        refused(req(Method::Post, &format!("/drive/v3/files/{inside}/copy")));
        refused(
            req(Method::Post, "/upload/drive/v3/files")
                .json(&serde_json::json!({"name": "x", "parents": [out_folder]})),
        );
        refused(HttpRequest::new(
            Method::Get,
            "https://evil.example/drive/v3/about",
        ));
        refused(
            req(Method::Post, "/upload/drive/v3/files")
                .json(&serde_json::json!({"name": "sem pais"})),
        );
        // Recusas não chegam ao servidor como escrita/leitura de conteúdo: só consultas de `parents`.
        assert!(
            d.requests_to_server()[before.len()..]
                .iter()
                .all(|r| r.method == Method::Get && r.url.ends_with("fields=parents"))
        );
        assert_eq!(d.content_requests(), 0);
        assert!(d.exists(&outside) && d.exists(&inside));

        // Dentro: permitido.
        let ok = |r: HttpRequest| {
            assert_eq!(g.send(&r).unwrap().status / 100, 2, "{r:?} deveria passar")
        };
        ok(req(Method::Get, &format!("/drive/v3/files/{deep}")));
        ok(req(
            Method::Get,
            &format!("/drive/v3/files/{deep}?alt=media"),
        ));
        ok(req(
            Method::Get,
            &format!("/drive/v3/files?q='{sub}'%20in%20parents%20and%20trashed%20%3D%20false"),
        ));
        ok(req(
            Method::Patch,
            &format!("/drive/v3/files/{deep}?addParents={root}&removeParents={sub}"),
        ));
        ok(req(Method::Post, "/drive/v3/files")
            .json(&serde_json::json!({"name": "nova", "parents": [sub]})));
    }

    #[test]
    fn refuses_trash_metadata_before_inner() {
        let d = Arc::new(FakeDrive::new());
        let (g, root) = guarded(&d);
        let inside = d.add_file(&root, "dentro.txt", b"ok");
        for id in [&root, &inside] {
            for method in [Method::Patch, Method::Put] {
                let request = req(method, &format!("/drive/v3/files/{id}"))
                    .json(&serde_json::json!({"trashed": true}));
                let before = d.requests_to_server().len();
                let response = g.send(&request).unwrap();
                assert_eq!(
                    d.requests_to_server().len(),
                    before,
                    "{request:?} chegou ao inner (status {})",
                    response.status
                );
                assert_eq!(response.status, REFUSED_STATUS, "{request:?}");
            }
        }
    }

    #[test]
    fn refuses_trash_in_creation_and_upload_metadata() {
        let d = Arc::new(FakeDrive::new());
        let (g, root) = guarded(&d);
        let inside = d.add_file(&root, "dentro.txt", b"ok");
        for (method, path) in [
            (Method::Post, "/drive/v3/files".to_owned()),
            (
                Method::Post,
                "/upload/drive/v3/files?uploadType=resumable".to_owned(),
            ),
            (
                Method::Patch,
                format!("/upload/drive/v3/files/{root}?uploadType=resumable"),
            ),
            (
                Method::Patch,
                format!("/upload/drive/v3/files/{inside}?uploadType=resumable"),
            ),
        ] {
            let request = req(method, &path).json(&serde_json::json!({
                "id": "new-id", "name": "x", "parents": [root], "trashed": true
            }));
            let before = d.requests_to_server().len();
            let response = g.send(&request).unwrap();
            assert_eq!(
                d.requests_to_server().len(),
                before,
                "{request:?} chegou ao inner (status {})",
                response.status
            );
            assert_eq!(response.status, REFUSED_STATUS, "{request:?}");
        }
    }

    #[test]
    fn refuses_uninspectable_upload_metadata() {
        let d = Arc::new(FakeDrive::new());
        let (g, root) = guarded(&d);
        for upload_type in ["multipart", "resumable"] {
            let mut request = req(
                Method::Patch,
                &format!("/upload/drive/v3/files/{root}?uploadType={upload_type}"),
            )
            .header("Content-Type", "multipart/related; boundary=test");
            request.body = Some(
                b"--test\r\nContent-Type: application/json\r\n\r\n{\"trashed\":true}\r\n--test--\r\n"
                    .to_vec(),
            );
            let response = g.send(&request).unwrap();
            assert!(
                d.requests_to_server().is_empty(),
                "{request:?} chegou ao inner"
            );
            assert_eq!(response.status, REFUSED_STATUS);
        }
    }

    #[test]
    fn destructive_routes_never_reach_inner() {
        let d = Arc::new(FakeDrive::new());
        let (g, root) = guarded(&d);
        let inside = d.add_file(&root, "dentro.txt", b"ok");
        for path in [
            format!("/drive/v3/files/{root}"),
            format!("/drive/v3/files/{inside}"),
            format!("/upload/drive/v3/files/{inside}"),
            "/drive/v3/files/trash".to_owned(),
        ] {
            assert_eq!(
                g.send(&req(Method::Delete, &path)).unwrap().status,
                REFUSED_STATUS
            );
        }
        for method in [
            Method::Get,
            Method::Post,
            Method::Patch,
            Method::Put,
            Method::Delete,
        ] {
            assert_eq!(
                g.send(&req(method, "/drive/v3/files/emptyTrash"))
                    .unwrap()
                    .status,
                REFUSED_STATUS
            );
        }
        assert!(d.requests_to_server().is_empty());
    }

    #[test]
    fn safe_metadata_and_json_file_content_still_pass() {
        let d = Arc::new(FakeDrive::new());
        let (g, root) = guarded(&d);
        let inside = d.add_file(&root, "dentro.txt", b"ok");
        for metadata in [
            serde_json::json!({"name": "renomeado.txt"}),
            serde_json::json!({"trashed": false}),
        ] {
            let request = req(Method::Patch, &format!("/drive/v3/files/{inside}")).json(&metadata);
            assert_eq!(g.send(&request).unwrap().status, 200);
            assert!(d.requests_to_server().contains(&request));
        }
        let create = req(Method::Post, "/drive/v3/files").json(&serde_json::json!({
            "name": "nova", "parents": [root], "trashed": false
        }));
        assert_eq!(g.send(&create).unwrap().status / 100, 2);
        assert!(d.requests_to_server().contains(&create));

        // Um arquivo JSON pode conter trashed=true: bytes de sessão não são metadados.
        let content = serde_json::json!({"trashed": true});
        let size = serde_json::to_vec(&content).unwrap().len();
        for (method, path, metadata) in [
            (
                Method::Post,
                "/upload/drive/v3/files?uploadType=resumable".to_owned(),
                serde_json::json!({
                    "id": "uploaded-id", "name": "dados.json", "parents": [root], "trashed": false
                }),
            ),
            (
                Method::Patch,
                format!("/upload/drive/v3/files/{inside}?uploadType=resumable"),
                serde_json::json!({}),
            ),
        ] {
            let open = req(method, &path)
                .header("X-Upload-Content-Length", size.to_string())
                .json(&metadata);
            let response = g.send(&open).unwrap();
            assert_eq!(response.status, 200);
            assert!(d.requests_to_server().contains(&open));
            let location = response
                .headers
                .iter()
                .find(|(k, _)| k == "Location")
                .unwrap();
            let chunk = HttpRequest::new(Method::Put, &location.1)
                .header("Authorization", "Bearer t")
                .header("Content-Range", format!("bytes 0-{}/{size}", size - 1))
                .json(&content);
            assert_eq!(g.send(&chunk).unwrap().status / 100, 2);
            assert!(d.requests_to_server().contains(&chunk));
        }
    }

    #[test]
    fn changes_outside_root_are_filtered() {
        let d = Arc::new(FakeDrive::new());
        let (g, root) = guarded(&d);
        let start = d.cursor();
        let a = d.add_file(&root, "a.txt", b"1");
        let p = d.add_file("root-id", "pessoal.txt", b"2");
        let resp = g
            .send(&req(
                Method::Get,
                &format!("/drive/v3/changes?pageToken={start}"),
            ))
            .unwrap();
        let v = resp.json().unwrap();
        let ids: Vec<&str> = v["changes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["fileId"].as_str().unwrap())
            .collect();
        assert!(ids.contains(&a.as_str()));
        assert!(!ids.contains(&p.as_str()));
        assert!(!String::from_utf8_lossy(&resp.body).contains("pessoal"));
    }

    #[test]
    fn query_parser_is_strict() {
        assert_eq!(
            parse_children_query("'abc' in parents and trashed = false").as_deref(),
            Some("abc")
        );
        assert_eq!(
            parse_children_query("'abc' in parents or trashed = false"),
            None
        );
        assert_eq!(
            parse_children_query("'abc' in parents and trashed = false or 'x' in parents"),
            None
        );
        assert_eq!(
            parse_children_query("'a b' in parents and trashed = false"),
            None
        );
    }
}
