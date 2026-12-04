//! Trabalhos em segundo plano do serviço: consulta de mudanças (e, na etapa pasta, montagem).

use crate::account::Account;
use crate::service::Service;
use nuvra_core::index::{IndexError, sync_once};
use nuvra_core::log;
use nuvra_core::model::AccountState;
use nuvra_core::provider::ProviderError;
use nuvra_drive::drive::{DriveClient, TokenSource};
use nuvra_drive::oauth::AuthError;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub struct Workers {
    handles: Vec<JoinHandle<()>>,
    pub mount: Option<crate::mount::MountHandle>,
}

/// A conta do serviço como fonte de token para o cliente do Drive.
pub struct AccountTokens(pub Arc<Account>);

impl TokenSource for AccountTokens {
    fn token(&self) -> Result<String, ProviderError> {
        self.0.token().map_err(|e| match e {
            AuthError::Revoked | AuthError::NotLoggedIn => ProviderError::Disconnected,
            AuthError::Transient => ProviderError::Offline,
            AuthError::Rejected(r) => ProviderError::Forbidden(r),
            other => ProviderError::Protocol(other.to_string()),
        })
    }
    fn invalidate(&self) {
        self.0.auth.invalidate();
    }
}

pub fn drive_client(acc: &Arc<Account>) -> Arc<DriveClient> {
    Arc::new(DriveClient::my_drive(
        acc.transport.clone(),
        Arc::new(AccountTokens(acc.clone())),
    ))
}

pub fn start(svc: &Arc<Service>) -> Workers {
    let mut handles = Vec::new();
    let client = svc.account.as_ref().map(drive_client);
    if let Some(c) = client.clone() {
        let svc = svc.clone();
        handles.push(
            std::thread::Builder::new()
                .name("mudancas".into())
                .spawn(move || poll_loop(&svc, &c))
                .expect("thread de consulta"),
        );
    }
    let mount = crate::mount::start(svc, client);
    Workers { handles, mount }
}

/// Consulta a cada `poll_seconds`. Pausado ou desconectado: não consulta nada.
fn poll_loop(svc: &Service, client: &DriveClient) {
    let interval = Duration::from_secs(svc.config.poll_seconds.max(5));
    let mut last_error: Option<String> = None;
    let mut next = Instant::now();
    let mut last_quota: Option<Instant> = None;
    while !svc.stop.load(Ordering::Relaxed) {
        if Instant::now() < next {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }
        next = Instant::now() + interval;
        if svc.paused() || svc.account_state() != AccountState::Connected {
            continue;
        }
        match sync_once(&svc.db, client) {
            Ok(r) => {
                refresh_quota(svc, client, &mut last_quota);
                if last_error.take().is_some() {
                    let _ = svc.db.push_event("sync_recovered", None, None);
                }
                if r.full_listing {
                    log::info(&format!("índice completo: {} itens", r.listed));
                }
            }
            Err(e) => {
                let msg = match &e {
                    IndexError::Provider(ProviderError::Offline) => "offline".to_owned(),
                    IndexError::Provider(ProviderError::Disconnected) => "disconnected".to_owned(),
                    other => other.to_string(),
                };
                // Evento só quando o tipo de erro muda (sem inundar o app).
                if last_error.as_deref() != Some(msg.as_str()) {
                    log::warn(&format!("consulta de mudanças falhou: {msg}"));
                    let _ = svc.db.push_event("sync_error", None, Some(&msg));
                    last_error = Some(msg);
                }
            }
        }
    }
}

/// Cota do Drive para o `statfs` da pasta (a cada 10 minutos).
fn refresh_quota(svc: &Service, client: &DriveClient, last: &mut Option<Instant>) {
    use nuvra_core::provider::CloudProvider;
    if last.is_some_and(|t| t.elapsed() < Duration::from_secs(600)) {
        return;
    }
    if let Ok(q) = client.quota() {
        let limit = q.limit.unwrap_or(1 << 50);
        let _ = svc.db.meta_set("quota", &format!("{limit}:{}", q.usage));
        *last = Some(Instant::now());
    }
}

impl Workers {
    /// Desmonta a pasta e espera as threads terminarem (o sinal de parada já foi dado).
    pub fn shutdown(mut self) {
        if let Some(m) = self.mount.take() {
            m.unmount();
        }
        for h in self.handles {
            let _ = h.join();
        }
    }
}
