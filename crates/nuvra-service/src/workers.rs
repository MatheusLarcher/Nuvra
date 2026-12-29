//! Trabalhos em segundo plano do serviço: consulta de mudanças (e, na etapa pasta, montagem).

use crate::account::Account;
use crate::service::Service;
use nuvra_core::cache::Cache;
use nuvra_core::index::{IndexError, sync_once};
use nuvra_core::localtree::{LocalFiles, LocalTree};
use nuvra_core::log;
use nuvra_core::model::AccountState;
use nuvra_core::provider::CloudProvider;
use nuvra_core::provider::ProviderError;
use nuvra_core::release::{Gate, Releaser};
use nuvra_core::sync::{Engine, EngineConfig};
use nuvra_core::trash::Disposal;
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
    let mut tree = None;
    if let Some(c) = client.clone() {
        let provider: Arc<dyn CloudProvider> = c.clone();
        match Cache::new(svc.paths.cache_dir(), svc.db.clone(), provider.clone()) {
            Ok(cache) => {
                cache.attach_io(svc.io.clone());
                let files = Arc::new(LocalFiles::default());
                let disposal = Disposal {
                    trash_root: Disposal::home_trash(),
                    recovery_dir: svc.config.recovery_dir(),
                };
                let t = LocalTree::new(
                    svc.db.clone(),
                    cache.clone(),
                    files.clone(),
                    disposal.clone(),
                    svc.config.google_mount(),
                    svc.config.settle_ms,
                );
                let releaser = Arc::new(Releaser::new(
                    svc.db.clone(),
                    provider.clone(),
                    cache.clone(),
                    files.clone(),
                    release_gate(svc.db.clone()),
                    {
                        let policy = nuvra_core::loose::LoosePolicy::from_config(&svc.config);
                        Arc::new(move |c, it| policy.is_excluded(c, it))
                    },
                ));
                let n = releaser.recover();
                if n > 0 {
                    log::info(&format!("liberação interrompida concluída: {n} arquivos"));
                }
                let engine = Arc::new(
                    Engine::new(
                        svc.db.clone(),
                        provider,
                        cache,
                        files,
                        disposal,
                        EngineConfig::from_config(&svc.config),
                    )
                    .with_io(&svc.io),
                );
                let _ = svc.runtime.set(crate::service::Runtime {
                    releaser: releaser.clone(),
                });
                let s3 = svc.clone();
                handles.push(
                    std::thread::Builder::new()
                        .name("liberacao".into())
                        .spawn(move || release_loop(&s3, &releaser))
                        .expect("thread de liberação"),
                );
                tree = Some(t);
                let s2 = svc.clone();
                handles.push(
                    std::thread::Builder::new()
                        .name("envio".into())
                        .spawn(move || queue_loop(&s2, &engine))
                        .expect("thread de envio"),
                );
            }
            Err(e) => log::error(&format!("cache indisponível: {e}")),
        }
        let s4 = svc.clone();
        handles.push(
            std::thread::Builder::new()
                .name("aviso".into())
                .spawn(move || crate::alert::run(&s4))
                .expect("thread de aviso"),
        );
        let svc = svc.clone();
        handles.push(
            std::thread::Builder::new()
                .name("mudancas".into())
                .spawn(move || poll_loop(&svc, &c))
                .expect("thread de consulta"),
        );
    }
    let mount = crate::mount::start(svc, tree);
    Workers { handles, mount }
}

/// Liberação só com sincronização ativa e conta conectada (conferido de novo antes de cada
/// remoção).
pub fn release_gate(db: Arc<nuvra_core::db::Db>) -> Gate {
    Arc::new(move || {
        if crate::service::paused_until(&db).is_some_and(|t| t > nuvra_core::now_ms()) {
            return Err("sincronização pausada".into());
        }
        let state = db
            .meta_get("account_state")
            .ok()
            .flatten()
            .map(|s| AccountState::parse(&s))
            .unwrap_or(AccountState::None);
        if state != AccountState::Connected {
            return Err("conta desconectada".into());
        }
        Ok(())
    })
}

/// A cada 10 minutos: liberação automática por tempo sem uso, "só na nuvem" depois do uso, e
/// download do que está marcado "manter na máquina" e ainda não chegou.
fn release_loop(svc: &Service, releaser: &Releaser) {
    let mut next = Instant::now() + Duration::from_secs(60);
    while !svc.stop.load(Ordering::Relaxed) {
        if Instant::now() < next {
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        next = Instant::now() + Duration::from_secs(600);
        if svc.paused() || svc.account_state() != AccountState::Connected {
            continue;
        }
        let rep = releaser.auto_pass(svc.auto_release_days());
        if rep.released > 0 {
            log::info(&format!("liberação automática: {} arquivos", rep.released));
        }
        for it in releaser.pinned_missing() {
            if svc.stop.load(Ordering::Relaxed) || svc.paused() {
                break;
            }
            if let Err(e) = releaser.cache().download_all(&it) {
                let _ = svc
                    .db
                    .push_event("download_failed", Some(&it.id), Some(&e.to_string()));
            }
        }
    }
}

/// Executa a fila (envio, pastas, movimentos, lixeira). Pausado ou desconectado: nada sai.
fn queue_loop(svc: &Service, engine: &Engine) {
    let mut last_error: Option<String> = None;
    while !svc.stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(1_000));
        if svc.paused() || svc.account_state() != AccountState::Connected {
            continue;
        }
        match engine.run_once() {
            Ok(_) => {
                last_error = None;
            }
            Err(e) => {
                let msg = e.to_string();
                if last_error.as_deref() != Some(msg.as_str()) {
                    log::warn(&format!("fila de envio: {msg}"));
                    let _ = svc.db.push_event("queue_error", None, Some(&msg));
                    last_error = Some(msg);
                }
            }
        }
    }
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
