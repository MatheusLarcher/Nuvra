//! Estado do serviço e atendimento dos pedidos locais.

use nuvra_core::config::Config;
use nuvra_core::db::Db;
use nuvra_core::ipc::{ErrorCode, Handler, Request, Response, relative_to_root};
use nuvra_core::model::AccountState;
use nuvra_core::paths::Paths;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Durações de pausa aceitas (horas).
pub const PAUSE_HOURS: [u32; 3] = [2, 8, 24];

pub struct Service {
    pub paths: Paths,
    pub config: Config,
    pub db: Arc<Db>,
    pub stop: Arc<AtomicBool>,
    /// Conta Google (login, renovação, desconexão). `None` sem identificador OAuth configurado.
    pub account: Option<Arc<crate::account::Account>>,
    pub mounted: AtomicBool,
}

impl Service {
    pub fn account_state(&self) -> AccountState {
        self.db
            .meta_get("account_state")
            .ok()
            .flatten()
            .map(|s| AccountState::parse(&s))
            .unwrap_or(AccountState::None)
    }

    /// Pausado agora? (sem upload, download automático, consulta nem liberação)
    pub fn paused(&self) -> bool {
        paused_until(&self.db).is_some_and(|t| t > nuvra_core::now_ms())
    }

    fn status(&self) -> Response {
        let until = paused_until(&self.db).filter(|t| *t > nuvra_core::now_ms());
        Response::ok(json!({
            "protocol": nuvra_core::ipc::PROTOCOL_VERSION,
            "version": env!("CARGO_PKG_VERSION"),
            "account": self.account_state(),
            "oauth_configured": self.account.is_some(),
            "paused_until_ms": until,
            "index_state": self.db.meta_get("index_state").ok().flatten().unwrap_or_else(|| "empty".into()),
            "last_sync_ms": self.db.meta_get("last_sync_ms").ok().flatten().and_then(|v| v.parse::<i64>().ok()),
            "items": self.db.item_count().unwrap_or(0),
            "mount_path": self.config.google_mount(),
            "mounted": self.mounted.load(Ordering::Relaxed),
        }))
    }

    fn item_state(&self, path: &std::path::Path) -> Response {
        let parts = match relative_to_root(&self.config.google_mount(), path) {
            Ok(p) => p,
            Err(code) => return Response::err(code, "caminho fora da pasta do Nuvra"),
        };
        let Ok(Some(root)) = self.db.meta_get("root_id") else {
            return Response::err(ErrorCode::NotFound, "índice ainda vazio");
        };
        let mut cur = match self.db.item(&root) {
            Ok(Some(i)) => i,
            _ => return Response::err(ErrorCode::NotFound, "índice ainda vazio"),
        };
        for p in &parts {
            cur = match self.db.lookup(&cur.id, p) {
                Ok(Some(i)) => i,
                Ok(None) => return Response::err(ErrorCode::NotFound, "item não encontrado"),
                Err(e) => return Response::err(ErrorCode::Internal, e.to_string()),
            };
        }
        let local = self.db.local_state(&cur.id).ok().flatten();
        Response::ok(json!({
            "id": cur.id,
            "kind": cur.kind,
            "size": cur.size,
            "presence": local.as_ref().map(|l| l.presence).unwrap_or(nuvra_core::model::Presence::Cloud),
            "pin": local.as_ref().map(|l| l.pin).unwrap_or(nuvra_core::model::Pin::None),
            "dirty": local.as_ref().is_some_and(|l| l.dirty),
            "error": local.and_then(|l| l.error),
        }))
    }
}

pub fn paused_until(db: &Db) -> Option<i64> {
    db.meta_get("paused_until_ms")
        .ok()
        .flatten()
        .and_then(|v| v.parse().ok())
}

impl Handler for Service {
    fn handle(&self, req: Request) -> Response {
        match req {
            Request::Ping => Response::ok("pong"),
            Request::Status => self.status(),
            Request::Events { since, limit } => {
                match self.db.events_since(since, limit.unwrap_or(200).min(1000)) {
                    Ok(ev) => Response::ok(ev),
                    Err(e) => Response::err(ErrorCode::Internal, e.to_string()),
                }
            }
            Request::Pause { hours } => {
                if !PAUSE_HOURS.contains(&hours) {
                    return Response::err(ErrorCode::BadRequest, "pausa aceita 2, 8 ou 24 horas");
                }
                let until = nuvra_core::now_ms() + hours as i64 * 3_600_000;
                match self.db.meta_set("paused_until_ms", &until.to_string()) {
                    Ok(()) => {
                        let _ = self.db.push_event("paused", None, Some(&until.to_string()));
                        Response::ok(json!({ "paused_until_ms": until }))
                    }
                    Err(e) => Response::err(ErrorCode::Internal, e.to_string()),
                }
            }
            Request::Resume => {
                let r = self.db.tx(|tx| {
                    nuvra_core::db::meta_del(tx, "paused_until_ms")?;
                    nuvra_core::db::push_event(tx, "resumed", None, None)?;
                    Ok(())
                });
                match r {
                    Ok(()) => Response::ok(json!({})),
                    Err(e) => Response::err(ErrorCode::Internal, e.to_string()),
                }
            }
            Request::ItemState { path } => self.item_state(&path),
            Request::LoginStart => match &self.account {
                None => Response::err(
                    ErrorCode::NotConnected,
                    "identificador OAuth do Google não configurado (google_client_id em config.json)",
                ),
                Some(a) => a.login_start(),
            },
            Request::Logout => match &self.account {
                None => Response::err(ErrorCode::NotConnected, "nenhuma conta configurada"),
                Some(a) => a.logout(),
            },
        }
    }
}
