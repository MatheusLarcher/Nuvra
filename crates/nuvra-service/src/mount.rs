//! Montagem da pasta do Google Drive pelo serviço.

use crate::service::Service;
use nuvra_core::cache::Cache;
use nuvra_core::log;
use nuvra_core::provider::CloudProvider;
use nuvra_drive::drive::DriveClient;
use nuvra_fs::{MountError, NuvraFs};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub struct MountHandle {
    session: fuser::BackgroundSession,
    svc: Arc<Service>,
}

impl MountHandle {
    /// Desmonta. As cópias baixadas ficam no cache, fora da pasta.
    pub fn unmount(self) {
        drop(self.session);
        self.svc.mounted.store(false, Ordering::Relaxed);
        let _ = self.svc.db.push_event("unmounted", None, None);
    }
}

pub fn start(svc: &Arc<Service>, client: Option<Arc<DriveClient>>) -> Option<MountHandle> {
    if !svc.config.mount {
        return None;
    }
    let client = client?;
    let provider: Arc<dyn CloudProvider> = client;
    let cache = match Cache::new(svc.paths.cache_dir(), svc.db.clone(), provider) {
        Ok(c) => c,
        Err(e) => {
            log::error(&format!("cache indisponível: {e}"));
            return None;
        }
    };
    let path = svc.config.google_mount();
    exclude_from_baloo(&path);
    match nuvra_fs::mount(NuvraFs::new(svc.db.clone(), cache), &path) {
        Ok(session) => {
            svc.mounted.store(true, Ordering::Relaxed);
            let _ = svc
                .db
                .push_event("mounted", None, Some(&path.to_string_lossy()));
            log::info(&format!("pasta montada em {}", path.display()));
            Some(MountHandle {
                session,
                svc: svc.clone(),
            })
        }
        Err(e) => {
            let kind = if matches!(e, MountError::NotEmpty(_)) {
                "mount_refused_not_empty"
            } else {
                "mount_failed"
            };
            log::error(&format!("pasta não montada: {e}"));
            let _ = svc.db.push_event(kind, None, Some(&e.to_string()));
            None
        }
    }
}

/// Tira só a pasta do Nuvra do indexador do KDE (Baloo), se ele existir. Não mexe em
/// nenhuma outra configuração. O indexador também é recusado na leitura (`NuvraFs`).
fn exclude_from_baloo(path: &Path) {
    let Ok(out) = std::process::Command::new("balooctl6")
        .args(["config", "list", "excludeFolders"])
        .output()
    else {
        return;
    };
    let listed = String::from_utf8_lossy(&out.stdout);
    let p = path.to_string_lossy();
    if listed
        .lines()
        .any(|l| l.trim().trim_end_matches('/') == p.trim_end_matches('/') || l.contains(&*p))
    {
        return;
    }
    match std::process::Command::new("balooctl6")
        .args(["config", "add", "excludeFolders"])
        .arg(path)
        .status()
    {
        Ok(s) if s.success() => log::info("pasta do Nuvra excluída da indexação do Baloo"),
        _ => log::warn(
            "não foi possível excluir a pasta do Baloo (a leitura pelo indexador segue recusada)",
        ),
    }
}
