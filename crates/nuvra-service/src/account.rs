//! Conta Google do serviço: login pelo navegador, estado conectado/desconectado e desconexão.

use nuvra_core::config::Config;
use nuvra_core::db::Db;
use nuvra_core::ipc::{ErrorCode, Response};
use nuvra_core::log;
use nuvra_core::model::AccountState;
use nuvra_core::paths::Paths;
use nuvra_drive::oauth::{Auth, AuthError, AuthListener, OAuthConfig, PendingLogin, TokenStore};
use nuvra_drive::transport::{Transport, UreqTransport};
use serde_json::json;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LOGIN_TIMEOUT: Duration = Duration::from_secs(600);

pub struct Account {
    pub auth: Arc<Auth>,
    pub transport: Arc<dyn Transport>,
    db: Arc<Db>,
    /// Endereço do login em andamento (um por vez).
    pending_url: Arc<Mutex<Option<String>>>,
}

struct DbListener(Arc<Db>);

impl AuthListener for DbListener {
    fn disconnected(&self) {
        set_state(&self.0, AccountState::Disconnected, "account_disconnected");
        log::warn(
            "o Google recusou a renovação do acesso: conta desconectada, operações suspensas",
        );
    }
    fn connected(&self) {
        set_state(&self.0, AccountState::Connected, "account_connected");
    }
}

fn set_state(db: &Db, s: AccountState, event: &str) {
    let _ = db.tx(|tx| {
        nuvra_core::db::meta_set(tx, "account_state", s.as_str())?;
        nuvra_core::db::push_event(tx, event, None, None)?;
        Ok(())
    });
}

impl Account {
    pub fn from_config(paths: &Paths, config: &Config, db: Arc<Db>) -> Option<Arc<Self>> {
        let Some(client_id) = config.client_id() else {
            log::warn("identificador OAuth do Google não configurado: login indisponível");
            return None;
        };
        let transport: Arc<dyn Transport> = Arc::new(UreqTransport::default());
        Some(Self::new(
            transport,
            OAuthConfig::google(client_id, config.client_secret()),
            TokenStore::new(paths.token()),
            db,
        ))
    }

    pub fn new(
        transport: Arc<dyn Transport>,
        cfg: OAuthConfig,
        store: TokenStore,
        db: Arc<Db>,
    ) -> Arc<Self> {
        let auth = Arc::new(Auth::new(
            transport.clone(),
            cfg,
            store,
            Box::new(DbListener(db.clone())),
        ));
        // Credencial apagada por fora: o estado gravado não pode dizer "conectada".
        let state = db
            .meta_get("account_state")
            .ok()
            .flatten()
            .map(|s| AccountState::parse(&s));
        if !auth.has_credential() && state != Some(AccountState::None) && state.is_some() {
            set_state(&db, AccountState::None, "account_missing_credential");
        }
        Arc::new(Self {
            auth,
            transport,
            db,
            pending_url: Arc::new(Mutex::new(None)),
        })
    }

    pub fn state(&self) -> AccountState {
        self.db
            .meta_get("account_state")
            .ok()
            .flatten()
            .map(|s| AccountState::parse(&s))
            .unwrap_or(AccountState::None)
    }

    pub fn login_start(&self) -> Response {
        let mut pending = self.pending_url.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(url) = pending.as_ref() {
            return Response::ok(json!({ "url": url, "already_pending": true }));
        }
        let login = match PendingLogin::start(self.auth.config()) {
            Ok(l) => l,
            Err(e) => return Response::err(ErrorCode::Internal, e.to_string()),
        };
        let url = login.auth_url.clone();
        *pending = Some(url.clone());
        let (auth, db, slot) = (self.auth.clone(), self.db.clone(), self.pending_url.clone());
        std::thread::Builder::new()
            .name("login".into())
            .spawn(move || {
                let result = login
                    .wait_code(LOGIN_TIMEOUT)
                    .and_then(|code| auth.finish_login(&login, &code));
                match result {
                    Ok(()) => log::info("conta Google conectada"),
                    Err(e) => {
                        log::warn(&format!("login não concluído: {e}"));
                        let _ = db.push_event("login_failed", None, Some(&e.to_string()));
                    }
                }
                *slot.lock().unwrap_or_else(|p| p.into_inner()) = None;
            })
            .ok();
        Response::ok(json!({ "url": url }))
    }

    pub fn logout(&self) -> Response {
        match self.auth.logout() {
            Ok(()) => {
                set_state(&self.db, AccountState::None, "account_logged_out");
                Response::ok(json!({}))
            }
            Err(e) => Response::err(ErrorCode::Internal, e.to_string()),
        }
    }

    /// Token para chamadas à API. `Revoked` já marcou a conta como desconectada.
    pub fn token(&self) -> Result<String, AuthError> {
        if self.state() == AccountState::Disconnected {
            return Err(AuthError::Revoked);
        }
        self.auth.access_token()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nuvra_drive::oauth::Tokens;
    use nuvra_drive::testing::FakeTransport;
    use nuvra_drive::transport::HttpResponse;

    #[test]
    fn refusal_marks_disconnected_and_keeps_credential() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::under(t.path());
        paths.ensure().unwrap();
        let db = Arc::new(Db::open(&paths.db()).unwrap());
        let store = TokenStore::new(paths.token());
        store
            .save(&Tokens {
                refresh_token: "RT".into(),
                access_token: None,
                expires_at_ms: 0,
                scope: String::new(),
            })
            .unwrap();
        db.meta_set("account_state", "connected").unwrap();
        let fake = Arc::new(FakeTransport::new(|_| {
            HttpResponse::new(400, r#"{"error":"invalid_grant"}"#)
        }));
        let acc = Account::new(
            fake.clone(),
            OAuthConfig::google("c".into(), None),
            TokenStore::new(paths.token()),
            db.clone(),
        );
        assert_eq!(acc.token(), Err(AuthError::Revoked));
        assert_eq!(acc.state(), AccountState::Disconnected);
        // Desconectada: não insiste no Google a cada chamada.
        assert_eq!(acc.token(), Err(AuthError::Revoked));
        assert_eq!(fake.count(), 1);
        assert!(paths.token().exists());
        let kinds: Vec<String> = db
            .events_since(0, 10)
            .unwrap()
            .into_iter()
            .map(|e| e.kind)
            .collect();
        assert_eq!(kinds, vec!["account_disconnected"]);
        // Nenhum token nos eventos/log.
        assert!(
            db.events_since(0, 10)
                .unwrap()
                .iter()
                .all(|e| !format!("{e:?}").contains("RT"))
        );
    }

    #[test]
    fn missing_credential_resets_state() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::under(t.path());
        paths.ensure().unwrap();
        let db = Arc::new(Db::open(&paths.db()).unwrap());
        db.meta_set("account_state", "connected").unwrap();
        let fake = Arc::new(FakeTransport::new(|_| HttpResponse::new(500, "")));
        let acc = Account::new(
            fake,
            OAuthConfig::google("c".into(), None),
            TokenStore::new(paths.token()),
            db,
        );
        assert_eq!(acc.state(), AccountState::None);
    }
}
