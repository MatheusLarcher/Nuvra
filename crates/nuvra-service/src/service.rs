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
    /// Liberação de espaço e escolhas do usuário (existe quando há conta configurada).
    pub runtime: std::sync::OnceLock<Runtime>,
    /// Limites de velocidade e transferências em andamento (ajustáveis com o serviço rodando).
    pub io: Arc<nuvra_core::transfer::Io>,
    /// Preferências atuais, inclusive as mudadas pelo app depois de iniciar.
    pub live: std::sync::Mutex<Config>,
}

pub struct Runtime {
    pub releaser: Arc<nuvra_core::release::Releaser>,
}

impl Service {
    pub fn new(
        paths: Paths,
        config: Config,
        db: Arc<Db>,
        stop: Arc<AtomicBool>,
        account: Option<Arc<crate::account::Account>>,
    ) -> Self {
        Self {
            io: nuvra_core::transfer::Io::new(config.upload_kbps, config.download_kbps),
            live: std::sync::Mutex::new(config.clone()),
            paths,
            config,
            db,
            stop,
            account,
            mounted: AtomicBool::new(false),
            runtime: Default::default(),
        }
    }

    /// Dias sem uso para liberar sozinho (0 = desligado), com as mudanças do app.
    pub fn auto_release_days(&self) -> u32 {
        self.live
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .auto_release_days
    }

    fn prefs_json(c: &Config) -> serde_json::Value {
        json!({
            "upload_kbps": c.upload_kbps,
            "download_kbps": c.download_kbps,
            "auto_release_days": c.auto_release_days,
            "loose_files_limit": c.loose_files_limit,
            "excluded_folder_names": c.excluded_folder_names,
            "root": c.root_dir(),
            "mount_path": c.google_mount(),
        })
    }

    /// Espaço que os arquivos completos ocupam nesta máquina.
    fn local_bytes(&self) -> i64 {
        self.db
            .conn()
            .query_row(
                "SELECT coalesce(sum(i.size), 0) FROM items i JOIN local_state l ON l.item_id = i.id
                 WHERE i.kind = 'file' AND l.presence = 'local' AND l.delete_state = 'none'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0)
    }

    /// Caminho do item na pasta montada, subindo pelos pais até a raiz do Drive.
    fn item_path(&self, id: &str) -> Response {
        let root = self.db.meta_get("root_id").ok().flatten();
        let mut names = Vec::new();
        let mut cur = id.to_owned();
        for _ in 0..4096 {
            if Some(&cur) == root.as_ref() {
                let mut p = self.config.google_mount();
                for n in names.iter().rev() {
                    p.push(n);
                }
                return Response::ok(json!({ "path": p }));
            }
            match self.db.item(&cur) {
                Ok(Some(it)) => {
                    names.push(it.local_name);
                    match it.parent_id {
                        Some(p) => cur = p,
                        None => break,
                    }
                }
                Ok(None) => return Response::err(ErrorCode::NotFound, "item não encontrado"),
                Err(e) => return Response::err(ErrorCode::Internal, e.to_string()),
            }
        }
        Response::err(ErrorCode::NotFound, "item fora do Meu Drive")
    }

    fn set_prefs(&self, patch: &nuvra_core::config::PrefsPatch) -> Response {
        let mut live = self.live.lock().unwrap_or_else(|p| p.into_inner());
        let mut next = live.clone();
        let applied = match patch.apply(&mut next) {
            Ok(a) => a,
            Err(m) => return Response::err(ErrorCode::BadRequest, m),
        };
        // Grava sobre o arquivo atual (preserva campos que o app não mexe).
        let mut on_disk = match Config::load(&self.paths.config()) {
            Ok(c) => c,
            Err(e) => return Response::err(ErrorCode::Internal, e.to_string()),
        };
        if let Err(m) = patch.apply(&mut on_disk) {
            return Response::err(ErrorCode::BadRequest, m);
        }
        if let Err(e) = on_disk.save(&self.paths.config()) {
            return Response::err(ErrorCode::Internal, format!("não deu para gravar: {e}"));
        }
        self.io.upload.set_kbps(next.upload_kbps);
        self.io.download.set_kbps(next.download_kbps);
        *live = next;
        let _ = self.db.push_event("prefs_changed", None, None);
        let mut v = Self::prefs_json(&live);
        v["restart_needed"] = json!(applied.restart_needed);
        Response::ok(v)
    }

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
            "recovery_path": self.config.recovery_dir(),
            "mounted": self.mounted.load(Ordering::Relaxed),
            "local_bytes": self.local_bytes(),
        }))
    }

    /// Caminho dentro da pasta montada → item do índice.
    fn resolve(&self, path: &std::path::Path) -> Result<nuvra_core::model::Item, Response> {
        let parts = relative_to_root(&self.config.google_mount(), path)
            .map_err(|code| Response::err(code, "caminho fora da pasta do Nuvra"))?;
        let Ok(Some(root)) = self.db.meta_get("root_id") else {
            return Err(Response::err(ErrorCode::NotFound, "índice ainda vazio"));
        };
        let mut cur = match self.db.item(&root) {
            Ok(Some(i)) => i,
            _ => return Err(Response::err(ErrorCode::NotFound, "índice ainda vazio")),
        };
        for p in &parts {
            cur = match self.db.lookup(&cur.id, p) {
                Ok(Some(i)) => i,
                Ok(None) => return Err(Response::err(ErrorCode::NotFound, "item não encontrado")),
                Err(e) => return Err(Response::err(ErrorCode::Internal, e.to_string())),
            };
        }
        Ok(cur)
    }

    fn item_state(&self, path: &std::path::Path) -> Response {
        let cur = match self.resolve(path) {
            Ok(i) => i,
            Err(r) => return r,
        };
        let local = self.db.local_state(&cur.id).ok().flatten();
        let c = self.db.conn();
        let pin =
            nuvra_core::release::effective_pin(&c, &cur).unwrap_or(nuvra_core::model::Pin::None);
        let policy = nuvra_core::loose::LoosePolicy::from_config(&self.config);
        let badge = match nuvra_core::badge::badge(&c, &policy, pin, &cur) {
            Ok(b) => b,
            Err(e) => return Response::err(ErrorCode::Internal, e.to_string()),
        };
        // Escolha pendente/feita para pasta fora do backup (só a própria pasta).
        let folder_decision: Option<String> = c
            .query_row(
                "SELECT decision FROM folder_policy WHERE item_id = ?1",
                [&cur.id],
                |r| r.get(0),
            )
            .ok();
        Response::ok(json!({
            "id": cur.id,
            "kind": cur.kind,
            "size": cur.size,
            "presence": local.as_ref().map(|l| l.presence).unwrap_or(nuvra_core::model::Presence::Cloud),
            "pin": pin,
            "own_pin": local.as_ref().map(|l| l.pin).unwrap_or(nuvra_core::model::Pin::None),
            "dirty": local.as_ref().is_some_and(|l| l.dirty),
            "error": local.and_then(|l| l.error),
            "badge": badge,
            "badge_label": badge.label(),
            "remote": cur.remote,
            "folder_decision": folder_decision,
            "web_url": cur.remote.then(|| format!("https://drive.google.com/open?id={}", cur.id)),
        }))
    }
}

impl Service {
    /// Fila para o app: resumo e itens que pedem atenção (falha, aguardando confirmação).
    fn queue(&self) -> Response {
        use nuvra_core::ops::{self, OpState};
        let summary = match ops::summary(&self.db) {
            Ok(s) => s,
            Err(e) => return Response::err(ErrorCode::Internal, e.to_string()),
        };
        let c = self.db.conn();
        let mut attention = Vec::new();
        for st in [OpState::Failed, OpState::AwaitingConfirmation] {
            for op in ops::list(&c, Some(st), 500).unwrap_or_default() {
                let name = nuvra_core::db::item(&c, &op.item_id)
                    .ok()
                    .flatten()
                    .map(|i| i.local_name);
                attention.push(json!({
                    "seq": op.seq,
                    "kind": op.kind,
                    "state": op.state,
                    "item_id": op.item_id,
                    "name": op.payload.get("name").cloned().unwrap_or(json!(name)),
                    "attempts": op.attempts,
                    "error": op.last_error,
                }));
            }
        }
        Response::ok(json!({ "summary": summary, "attention": attention }))
    }
}

impl Service {
    fn runtime(&self) -> Result<&Runtime, Response> {
        self.runtime
            .get()
            .ok_or_else(|| Response::err(ErrorCode::NotConnected, "nenhuma conta configurada"))
    }

    fn pin(&self, path: &std::path::Path, pin: nuvra_core::model::Pin) -> Response {
        use nuvra_core::model::Pin;
        let (rt, item) = match self.runtime().and_then(|rt| Ok((rt, self.resolve(path)?))) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if let Err(e) = rt.releaser.set_pin(&item.id, pin) {
            return Response::err(ErrorCode::Internal, e.to_string());
        }
        match pin {
            Pin::Keep => self.background(rt, &item, Job::Download),
            Pin::CloudOnly => self.background(rt, &item, Job::Release),
            Pin::None => {}
        }
        Response::ok(json!({ "id": item.id, "pin": pin }))
    }

    fn download_now(&self, path: &std::path::Path) -> Response {
        let (rt, item) = match self.runtime().and_then(|rt| Ok((rt, self.resolve(path)?))) {
            Ok(v) => v,
            Err(r) => return r,
        };
        self.background(rt, &item, Job::Download);
        Response::ok(json!({ "id": item.id, "started": true }))
    }

    fn free_space(&self, path: &std::path::Path, confirm: bool) -> Response {
        let (rt, item) = match self.runtime().and_then(|rt| Ok((rt, self.resolve(path)?))) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let (files, bytes) = rt.releaser.preview(&item.id);
        if confirm {
            self.background(rt, &item, Job::Release);
        }
        Response::ok(json!({ "id": item.id, "files": files, "bytes": bytes, "started": confirm }))
    }

    /// Download ou liberação pedidos pelo usuário rodam fora do atendimento do socket; o
    /// resultado item a item sai como evento (`download_report` / `release_report`).
    fn background(&self, rt: &Runtime, item: &nuvra_core::model::Item, job: Job) {
        let releaser = rt.releaser.clone();
        let db = self.db.clone();
        let id = item.id.clone();
        let _ = std::thread::Builder::new()
            .name("liberacao-pedido".into())
            .spawn(move || {
                let (kind, rep) = match job {
                    Job::Download => ("download_report", releaser.download(&id)),
                    Job::Release => (
                        "release_report",
                        releaser.release(&id, nuvra_core::release::Mode::Manual),
                    ),
                };
                let _ = db.push_event(kind, Some(&id), Some(&report_json(&rep)));
            });
    }
}

#[derive(Clone, Copy)]
enum Job {
    Download,
    Release,
}

/// Resumo do relatório para o evento: totais e até 200 itens não atendidos, com motivo.
pub fn report_json(rep: &nuvra_core::release::Report) -> String {
    let skipped: Vec<_> = rep
        .items
        .iter()
        .filter(|i| !i.released)
        .take(200)
        .map(|i| json!({ "id": i.id, "name": i.name, "reason": i.reason }))
        .collect();
    json!({
        "done": rep.released,
        "bytes": rep.bytes,
        "not_done": rep.items.iter().filter(|i| !i.released).count(),
        "items": skipped,
    })
    .to_string()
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
            Request::Queue => self.queue(),
            Request::TrashConfirm => match nuvra_core::sync::Engine::confirm_trash(&self.db) {
                Ok(n) => Response::ok(json!({ "confirmed": n })),
                Err(e) => Response::err(ErrorCode::Internal, e.to_string()),
            },
            Request::TrashUndo => match nuvra_core::sync::Engine::undo_trash(&self.db, false) {
                Ok(n) => Response::ok(json!({ "restored": n })),
                Err(e) => Response::err(ErrorCode::Internal, e.to_string()),
            },
            Request::RetryFailed => {
                let r = self.db.tx(|tx| {
                    let n = nuvra_core::ops::retry_failed(tx)?;
                    nuvra_core::db::push_event(tx, "retry_failed", None, Some(&n.to_string()))?;
                    Ok(n)
                });
                match r {
                    Ok(n) => Response::ok(json!({ "requeued": n })),
                    Err(e) => Response::err(ErrorCode::Internal, e.to_string()),
                }
            }
            Request::Pin { path, pin } => self.pin(&path, pin),
            Request::FolderPolicy { path, decision } => {
                let item = match self.resolve(&path) {
                    Ok(i) => i,
                    Err(r) => return r,
                };
                match nuvra_core::loose::decide(&self.db.conn(), &item.id, decision) {
                    Ok(()) => Response::ok(json!({ "id": item.id, "decision": decision })),
                    Err(e) => Response::err(ErrorCode::BadRequest, e.to_string()),
                }
            }
            Request::ExcludedFolders => match nuvra_core::loose::list(&self.db.conn()) {
                Ok(l) => Response::ok(l),
                Err(e) => Response::err(ErrorCode::Internal, e.to_string()),
            },
            Request::FolderDecision { id, decision } => {
                match nuvra_core::loose::decide(&self.db.conn(), &id, decision) {
                    Ok(()) => Response::ok(json!({ "id": id, "decision": decision })),
                    Err(e) => Response::err(ErrorCode::BadRequest, e.to_string()),
                }
            }
            Request::ItemPath { id } => self.item_path(&id),
            Request::Transfers => Response::ok(self.io.transfers.snapshot()),
            Request::History { limit } => {
                match nuvra_core::history::recent(
                    &self.db.conn(),
                    nuvra_core::now_ms(),
                    limit.unwrap_or(300).min(2000),
                ) {
                    Ok(h) => Response::ok(h),
                    Err(e) => Response::err(ErrorCode::Internal, e.to_string()),
                }
            }
            Request::Prefs => {
                let live = self.live.lock().unwrap_or_else(|p| p.into_inner());
                Response::ok(Self::prefs_json(&live))
            }
            Request::SetPrefs { prefs } => self.set_prefs(&prefs),
            Request::DownloadNow { path } => self.download_now(&path),
            Request::FreeSpace { path, confirm } => self.free_space(&path, confirm),
            Request::Logout => match &self.account {
                None => Response::err(ErrorCode::NotConnected, "nenhuma conta configurada"),
                Some(a) => a.logout(),
            },
        }
    }
}
