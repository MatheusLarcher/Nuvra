//! Login Google para app de computador: navegador + retorno por endereço local
//! (`http://127.0.0.1:<porta>`), com PKCE (S256) e `state` aleatório.
//!
//! - A credencial fica em `token.json` (600) dentro do diretório de dados (700).
//! - `invalid_grant` na renovação = conta desconectada: tudo para, nada é apagado
//!   (nem a credencial; um novo login a substitui).
//! - Falha de rede ou 5xx é transitória: não apaga nem marca desconectado.
//! - Nenhum token, código ou URL com credencial vai para log, erro ou `Debug`.

use crate::transport::{HttpRequest, Method, Transport};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use nuvra_core::paths::write_private_atomic;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Drive completo: necessário para enxergar o que já está na nuvem (`drive.file` não enxerga).
pub const DRIVE_SCOPE: &str = "https://www.googleapis.com/auth/drive";

#[derive(Clone)]
pub struct OAuthConfig {
    pub client_id: String,
    /// Cliente "app para computador" do Google: valor público, não é segredo.
    pub client_secret: Option<String>,
    pub auth_url: String,
    pub token_url: String,
    pub revoke_url: String,
    pub scope: String,
}

impl std::fmt::Debug for OAuthConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthConfig")
            .field("client_id", &self.client_id)
            .finish_non_exhaustive()
    }
}

impl OAuthConfig {
    pub fn google(client_id: String, client_secret: Option<String>) -> Self {
        Self {
            client_id,
            client_secret,
            auth_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token_url: "https://oauth2.googleapis.com/token".into(),
            revoke_url: "https://oauth2.googleapis.com/revoke".into(),
            scope: DRIVE_SCOPE.into(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Tokens {
    pub refresh_token: String,
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub expires_at_ms: i64,
    #[serde(default)]
    pub scope: String,
}

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tokens(***)")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    /// O Google recusou a credencial (revogada, senha trocada, 6 meses sem uso).
    #[error("o Google recusou o acesso; conecte a conta de novo")]
    Revoked,
    /// Sem rede ou servidor do Google indisponível. Nada foi alterado.
    #[error("falha temporária ao falar com o Google")]
    Transient,
    /// Configuração recusada (cliente OAuth inválido etc.). Mensagem sem dados sensíveis.
    #[error("o Google recusou o pedido: {0}")]
    Rejected(String),
    #[error("nenhuma conta conectada")]
    NotLoggedIn,
    #[error("login cancelado ou negado no navegador")]
    Denied,
    #[error("tempo do login esgotado")]
    Timeout,
    #[error("erro local: {0}")]
    Local(String),
}

// ---------------------------------------------------------------- aleatório / PKCE

pub fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
    let mut b = [0u8; N];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b)
}

pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

// ---------------------------------------------------------------- armazenamento

pub struct TokenStore {
    path: PathBuf,
}

impl TokenStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn load(&self) -> Result<Option<Tokens>, AuthError> {
        match std::fs::read(&self.path) {
            Ok(b) => serde_json::from_slice(&b)
                .map(Some)
                .map_err(|_| AuthError::Local("arquivo de credencial ilegível".into())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(AuthError::Local(e.kind().to_string())),
        }
    }

    pub fn save(&self, t: &Tokens) -> Result<(), AuthError> {
        let bytes = serde_json::to_vec(t).map_err(|e| AuthError::Local(e.to_string()))?;
        write_private_atomic(&self.path, &bytes).map_err(|e| AuthError::Local(e.kind().to_string()))
    }

    pub fn delete(&self) -> Result<(), AuthError> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(AuthError::Local(e.kind().to_string())),
        }
    }
}

// ---------------------------------------------------------------- login no navegador

/// Login em andamento: escuta no endereço local até o navegador voltar.
pub struct PendingLogin {
    listener: TcpListener,
    pub redirect_uri: String,
    pub auth_url: String,
    state: String,
    verifier: String,
}

impl PendingLogin {
    pub fn start(cfg: &OAuthConfig) -> Result<Self, AuthError> {
        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|e| AuthError::Local(e.to_string()))?;
        let port = listener
            .local_addr()
            .map_err(|e| AuthError::Local(e.to_string()))?
            .port();
        let redirect_uri = format!("http://127.0.0.1:{port}");
        let rnd = |_: ()| -> Result<String, AuthError> {
            Ok(URL_SAFE_NO_PAD
                .encode(random_bytes::<32>().map_err(|e| AuthError::Local(e.to_string()))?))
        };
        let state = rnd(())?;
        let verifier = rnd(())?;
        let mut url =
            url::Url::parse(&cfg.auth_url).map_err(|e| AuthError::Local(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("client_id", &cfg.client_id)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("response_type", "code")
            .append_pair("scope", &cfg.scope)
            .append_pair("state", &state)
            .append_pair("code_challenge", &pkce_challenge(&verifier))
            .append_pair("code_challenge_method", "S256")
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent");
        Ok(Self {
            listener,
            redirect_uri,
            auth_url: url.into(),
            state,
            verifier,
        })
    }

    /// Espera o retorno do navegador. Retornos com `state` errado são recusados e o login
    /// continua esperando (outro programa local não consegue injetar um código).
    pub fn wait_code(&self, timeout: Duration) -> Result<String, AuthError> {
        self.listener
            .set_nonblocking(true)
            .map_err(|e| AuthError::Local(e.to_string()))?;
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(result) = self.handle(stream) {
                        return result;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                Err(e) => return Err(AuthError::Local(e.to_string())),
            }
        }
        Err(AuthError::Timeout)
    }

    fn handle(&self, mut stream: TcpStream) -> Option<Result<String, AuthError>> {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let mut buf = [0u8; 8192];
        let mut len = 0;
        while len < buf.len() {
            match stream.read(&mut buf[len..]) {
                Ok(0) => break,
                Ok(n) => {
                    len += n;
                    if buf[..len].windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                Err(_) => return None,
            }
        }
        let head = String::from_utf8_lossy(&buf[..len]);
        let target = head
            .lines()
            .next()
            .and_then(|l| l.strip_prefix("GET "))
            .and_then(|l| l.split(' ').next())
            .unwrap_or("");
        let Ok(url) = url::Url::parse(&format!("http://127.0.0.1{target}")) else {
            respond(&mut stream, 400, PAGE_BAD);
            return None;
        };
        if url.path() != "/" {
            respond(&mut stream, 404, PAGE_BAD);
            return None;
        }
        let q: std::collections::HashMap<String, String> = url.query_pairs().into_owned().collect();
        if q.get("state").map(String::as_str) != Some(self.state.as_str()) {
            respond(&mut stream, 400, PAGE_BAD);
            return None;
        }
        if q.contains_key("error") {
            respond(&mut stream, 200, PAGE_DENIED);
            return Some(Err(AuthError::Denied));
        }
        match q.get("code") {
            Some(code) if !code.is_empty() => {
                respond(&mut stream, 200, PAGE_OK);
                Some(Ok(code.clone()))
            }
            _ => {
                respond(&mut stream, 400, PAGE_BAD);
                None
            }
        }
    }

    pub fn verifier(&self) -> &str {
        &self.verifier
    }
}

const PAGE_OK: &str = "Conta conectada ao Nuvra. Você já pode fechar esta aba.";
const PAGE_DENIED: &str =
    "O acesso não foi autorizado. Nada foi alterado; tente de novo pelo Nuvra.";
const PAGE_BAD: &str = "Pedido inválido.";

fn respond(stream: &mut TcpStream, status: u16, text: &str) {
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Bad Request",
    };
    let body = format!(
        "<!doctype html><html lang=\"pt-BR\"><meta charset=\"utf-8\"><title>Nuvra</title>\
         <body style=\"font-family:sans-serif;margin:3rem\"><p>{text}</p></body></html>"
    );
    let _ = write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

// ---------------------------------------------------------------- trocas com o Google

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    scope: Option<String>,
}

fn token_request(cfg: &OAuthConfig, extra: &[(&str, &str)]) -> HttpRequest {
    let mut pairs: Vec<(&str, &str)> = vec![("client_id", cfg.client_id.as_str())];
    if let Some(s) = &cfg.client_secret {
        pairs.push(("client_secret", s.as_str()));
    }
    pairs.extend_from_slice(extra);
    HttpRequest::new(Method::Post, cfg.token_url.clone()).form(&pairs)
}

/// Classifica a resposta do endpoint de token sem expor o corpo.
fn classify(status: u16, body: &[u8]) -> AuthError {
    let err = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_owned))
        .unwrap_or_default();
    match (status, err.as_str()) {
        (400 | 401, "invalid_grant") => AuthError::Revoked,
        (s, _) if s == 429 || s >= 500 => AuthError::Transient,
        (_, "") => AuthError::Rejected(format!("HTTP {status}")),
        // `error` é um código curto do OAuth (ex.: invalid_client), sem dado sensível.
        (_, e) => AuthError::Rejected(
            e.chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                .take(40)
                .collect(),
        ),
    }
}

pub fn exchange_code(
    t: &dyn Transport,
    cfg: &OAuthConfig,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<Tokens, AuthError> {
    let req = token_request(
        cfg,
        &[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("code_verifier", verifier),
            ("redirect_uri", redirect_uri),
        ],
    );
    let resp = t.send(&req).map_err(|_| AuthError::Transient)?;
    if resp.status != 200 {
        return Err(match classify(resp.status, &resp.body) {
            AuthError::Revoked => AuthError::Rejected("código de autorização recusado".into()),
            e => e,
        });
    }
    let tr: TokenResponse = serde_json::from_slice(&resp.body)
        .map_err(|_| AuthError::Rejected("resposta inválida".into()))?;
    let refresh = tr
        .refresh_token
        .ok_or_else(|| AuthError::Rejected("o Google não enviou acesso permanente".into()))?;
    Ok(Tokens {
        refresh_token: refresh,
        access_token: Some(tr.access_token),
        expires_at_ms: nuvra_core::now_ms() + tr.expires_in * 1000,
        scope: tr.scope.unwrap_or_default(),
    })
}

fn refresh(
    t: &dyn Transport,
    cfg: &OAuthConfig,
    refresh_token: &str,
) -> Result<(String, i64), AuthError> {
    let req = token_request(
        cfg,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
        ],
    );
    let resp = t.send(&req).map_err(|_| AuthError::Transient)?;
    if resp.status != 200 {
        return Err(classify(resp.status, &resp.body));
    }
    let tr: TokenResponse = serde_json::from_slice(&resp.body).map_err(|_| AuthError::Transient)?;
    Ok((tr.access_token, nuvra_core::now_ms() + tr.expires_in * 1000))
}

// ---------------------------------------------------------------- sessão autenticada

/// Recebe mudanças de estado da conta (para gravar no banco e avisar o app).
pub trait AuthListener: Send + Sync {
    fn disconnected(&self);
    fn connected(&self);
}

pub struct Auth {
    transport: std::sync::Arc<dyn Transport>,
    cfg: OAuthConfig,
    store: TokenStore,
    cache: Mutex<Option<Tokens>>,
    listener: Box<dyn AuthListener>,
}

impl Auth {
    pub fn new(
        transport: std::sync::Arc<dyn Transport>,
        cfg: OAuthConfig,
        store: TokenStore,
        listener: Box<dyn AuthListener>,
    ) -> Self {
        Self {
            transport,
            cfg,
            store,
            cache: Mutex::new(None),
            listener,
        }
    }

    pub fn config(&self) -> &OAuthConfig {
        &self.cfg
    }

    pub fn has_credential(&self) -> bool {
        matches!(self.store.load(), Ok(Some(_)))
    }

    /// Token de acesso válido por pelo menos 60 s, renovando se preciso.
    pub fn access_token(&self) -> Result<String, AuthError> {
        let mut guard = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        if guard.is_none() {
            *guard = self.store.load()?;
        }
        let Some(tokens) = guard.as_mut() else {
            return Err(AuthError::NotLoggedIn);
        };
        if let Some(at) = &tokens.access_token {
            if tokens.expires_at_ms - 60_000 > nuvra_core::now_ms() {
                return Ok(at.clone());
            }
        }
        match refresh(&*self.transport, &self.cfg, &tokens.refresh_token) {
            Ok((at, exp)) => {
                tokens.access_token = Some(at.clone());
                tokens.expires_at_ms = exp;
                // Persistir o token de acesso é só otimização; falha aqui não impede o uso.
                let _ = self.store.save(tokens);
                Ok(at)
            }
            Err(AuthError::Revoked) => {
                tokens.access_token = None;
                drop(guard);
                self.listener.disconnected();
                Err(AuthError::Revoked)
            }
            Err(e) => Err(e),
        }
    }

    /// O Google respondeu 401 a um token "válido": força renovação na próxima chamada.
    pub fn invalidate(&self) {
        if let Some(t) = self
            .cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_mut()
        {
            t.access_token = None;
        }
    }

    /// Conclui o login: troca o código e grava a credencial.
    pub fn finish_login(&self, pending: &PendingLogin, code: &str) -> Result<(), AuthError> {
        let tokens = exchange_code(
            &*self.transport,
            &self.cfg,
            code,
            pending.verifier(),
            &pending.redirect_uri,
        )?;
        self.store.save(&tokens)?;
        *self.cache.lock().unwrap_or_else(|p| p.into_inner()) = Some(tokens);
        self.listener.connected();
        Ok(())
    }

    /// Desconexão pedida pelo usuário: revoga no Google (melhor esforço) e apaga a credencial local.
    /// Não toca em arquivos nem no cache de conteúdo.
    pub fn logout(&self) -> Result<(), AuthError> {
        let tokens = {
            let mut g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            match g.take() {
                Some(t) => Some(t),
                None => self.store.load()?,
            }
        };
        if let Some(t) = tokens {
            let req = HttpRequest::new(Method::Post, self.cfg.revoke_url.clone())
                .form(&[("token", &t.refresh_token)]);
            let _ = self.transport.send(&req);
        }
        self.store.delete()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeTransport;
    use crate::transport::HttpResponse;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn cfg() -> OAuthConfig {
        OAuthConfig::google(
            "cliente-teste.apps.googleusercontent.com".into(),
            Some("publico".into()),
        )
    }

    #[derive(Default)]
    struct Counter {
        disc: AtomicUsize,
        conn: AtomicUsize,
    }
    impl AuthListener for Arc<Counter> {
        fn disconnected(&self) {
            self.disc.fetch_add(1, Ordering::SeqCst);
        }
        fn connected(&self) {
            self.conn.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn pkce_matches_rfc7636_vector() {
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    fn get(port: u16, path: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn loopback_rejects_wrong_state_and_accepts_right_one() {
        let p = PendingLogin::start(&cfg()).unwrap();
        let url = url::Url::parse(&p.auth_url).unwrap();
        let q: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["code_challenge"], pkce_challenge(p.verifier()));
        assert_eq!(q["scope"], DRIVE_SCOPE);
        assert_eq!(q["redirect_uri"], p.redirect_uri);
        let state = q["state"].clone();
        assert!(state.len() >= 43);
        let port: u16 = p.redirect_uri.rsplit(':').next().unwrap().parse().unwrap();

        let th = std::thread::spawn(move || {
            let bad = get(port, "/?code=injetado&state=errado");
            assert!(bad.starts_with("HTTP/1.1 400"));
            let other = get(port, "/outro?code=x");
            assert!(other.starts_with("HTTP/1.1 404"));
            let ok = get(port, &format!("/?code=bom&state={state}"));
            assert!(ok.starts_with("HTTP/1.1 200"));
        });
        assert_eq!(p.wait_code(Duration::from_secs(10)).unwrap(), "bom");
        th.join().unwrap();
    }

    #[test]
    fn denied_and_timeout() {
        let p = PendingLogin::start(&cfg()).unwrap();
        let state = url::Url::parse(&p.auth_url)
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == "state")
            .unwrap()
            .1
            .into_owned();
        let port: u16 = p.redirect_uri.rsplit(':').next().unwrap().parse().unwrap();
        let th =
            std::thread::spawn(move || get(port, &format!("/?error=access_denied&state={state}")));
        assert_eq!(p.wait_code(Duration::from_secs(10)), Err(AuthError::Denied));
        th.join().unwrap();
        let p2 = PendingLogin::start(&cfg()).unwrap();
        assert_eq!(
            p2.wait_code(Duration::from_millis(200)),
            Err(AuthError::Timeout)
        );
    }

    fn setup(fake: Arc<FakeTransport>) -> (tempfile::TempDir, Auth, Arc<Counter>) {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("data");
        let store = TokenStore::new(dir.join("token.json"));
        let c = Arc::new(Counter::default());
        let auth = Auth::new(fake, cfg(), store, Box::new(c.clone()));
        (t, auth, c)
    }

    #[test]
    fn login_persists_private_file_and_refreshes() {
        let fake = Arc::new(FakeTransport::new(|req| {
            let body = String::from_utf8(req.body.clone().unwrap()).unwrap();
            if body.contains("grant_type=authorization_code") {
                assert!(body.contains("code_verifier="));
                assert!(body.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A"));
                HttpResponse::new(
                    200,
                    r#"{"access_token":"AT1","expires_in":1,"refresh_token":"RT","scope":"s"}"#,
                )
            } else {
                assert!(
                    body.contains("grant_type=refresh_token") && body.contains("refresh_token=RT")
                );
                HttpResponse::new(200, r#"{"access_token":"AT2","expires_in":3600}"#)
            }
        }));
        let (t, auth, c) = setup(fake.clone());
        let p = PendingLogin::start(auth.config()).unwrap();
        auth.finish_login(&p, "CODIGO").unwrap();
        assert_eq!(c.conn.load(Ordering::SeqCst), 1);

        use std::os::unix::fs::PermissionsExt;
        let tok = t.path().join("data/token.json");
        assert_eq!(
            std::fs::metadata(&tok).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(t.path().join("data"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        // Expira em 1 s (< margem de 60 s): renova.
        assert_eq!(auth.access_token().unwrap(), "AT2");
        assert_eq!(auth.access_token().unwrap(), "AT2");
        assert_eq!(fake.count(), 2);
        assert_eq!(
            format!("{:?}", TokenStore::new(tok).load().unwrap().unwrap()),
            "Tokens(***)"
        );
    }

    #[test]
    fn revoked_disconnects_without_deleting_and_transient_changes_nothing() {
        let mode = Arc::new(AtomicUsize::new(0));
        let m = mode.clone();
        let fake = Arc::new(FakeTransport::new(move |_| {
            match m.load(Ordering::SeqCst) {
                0 => HttpResponse::new(503, "indisponível"),
                1 => HttpResponse::new(
                    400,
                    r#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#,
                ),
                _ => HttpResponse::new(400, r#"{"error":"invalid_client"}"#),
            }
        }));
        let (t, auth, c) = setup(fake.clone());
        let store = TokenStore::new(t.path().join("data/token.json"));
        store
            .save(&Tokens {
                refresh_token: "RT".into(),
                access_token: None,
                expires_at_ms: 0,
                scope: String::new(),
            })
            .unwrap();

        assert_eq!(auth.access_token(), Err(AuthError::Transient));
        fake.set_offline(true);
        assert_eq!(auth.access_token(), Err(AuthError::Transient));
        fake.set_offline(false);
        assert_eq!(c.disc.load(Ordering::SeqCst), 0);

        mode.store(1, Ordering::SeqCst);
        assert_eq!(auth.access_token(), Err(AuthError::Revoked));
        assert_eq!(c.disc.load(Ordering::SeqCst), 1);
        assert!(
            store.load().unwrap().is_some(),
            "credencial não é apagada por recusa"
        );

        mode.store(2, Ordering::SeqCst);
        let e = auth.access_token().unwrap_err();
        assert_eq!(e, AuthError::Rejected("invalid_client".into()));
        assert!(!format!("{e}").contains("RT"));
    }

    #[test]
    fn logout_revokes_and_deletes_credential() {
        let fake = Arc::new(FakeTransport::new(|req| {
            assert!(req.url.ends_with("/revoke"));
            HttpResponse::new(200, "{}")
        }));
        let (t, auth, _) = setup(fake.clone());
        let store = TokenStore::new(t.path().join("data/token.json"));
        store
            .save(&Tokens {
                refresh_token: "RT".into(),
                access_token: None,
                expires_at_ms: 0,
                scope: String::new(),
            })
            .unwrap();
        auth.logout().unwrap();
        assert_eq!(fake.count(), 1);
        assert!(store.load().unwrap().is_none());
        assert_eq!(auth.access_token(), Err(AuthError::NotLoggedIn));
    }
}
