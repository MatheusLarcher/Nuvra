//! Execução da fila de envio (`ops`).
//!
//! Garantias:
//! - **envio conferido**: depois de cada envio, tamanho e MD5 que a nuvem devolveu têm que
//!   ser iguais aos do que foi lido do disco; diferente = envia de novo e nada ganha o check;
//! - **sem duplicata**: arquivo novo é criado com ID reservado; repetir depois de uma queda
//!   cai no mesmo arquivo (`AlreadyExists` → confere o que está lá);
//! - **retomável**: a URL da sessão fica na fila; depois de queda de rede ou reinício o envio
//!   continua de onde o servidor parou;
//! - **conflito guarda as duas**: se a nuvem mudou desde a versão em que a edição local
//!   começou, a nuvem fica com o nome original e a cópia local sobe como
//!   `nome (conflito <PC> <dd-mm>).ext`;
//! - **nada se perde**: arquivo apagado na nuvem com alteração não enviada vai para a pasta
//!   de recuperação; cópia limpa vai para a lixeira do computador. Falha ao mover = fica onde
//!   está e tenta de novo;
//! - **lixeira em lote**: mais de `trash_confirm_threshold` exclusões juntas esperam
//!   confirmação (ou desfazer) antes de ir para a lixeira do Drive.

use crate::cache::{Cache, md5_file};
use crate::db::{self, Db, DbError, NewItem};
use crate::localtree::{LocalFiles, conflict_name};
use crate::model::{DeleteState, Item, ItemKind, LocalState, Presence};
use crate::ops::{self, Op, OpKind, OpState};
use crate::provider::{CloudProvider, ProviderError, UploadStatus, UploadTarget};
use crate::trash::Disposal;
use std::collections::HashSet;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Tamanho de cada parte do envio (múltiplo de 256 KiB, exigência do Drive).
pub const UPLOAD_CHUNK: u64 = 4 * 1024 * 1024;
/// Tentativas (sem contar falta de rede) antes de marcar a operação como falha.
pub const MAX_ATTEMPTS: u32 = 8;
/// Estoque mínimo de IDs reservados.
pub const POOL_MIN: u64 = 50;
pub const POOL_REFILL: u32 = 200;

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub parallel: usize,
    /// KiB/s (0 = sem limite).
    pub kbps: u64,
    pub settle_ms: u64,
    pub trash_threshold: usize,
    pub machine: String,
    pub mount: PathBuf,
    /// Pastas fora do backup (arquivos soltos demais, árvores de programação).
    pub loose: crate::loose::LoosePolicy,
}

impl EngineConfig {
    pub fn from_config(c: &crate::config::Config) -> Self {
        Self {
            parallel: c.upload_parallel.clamp(1, 16),
            kbps: c.upload_kbps,
            settle_ms: c.settle_ms,
            trash_threshold: c.trash_confirm_threshold,
            machine: c.machine(),
            mount: c.google_mount(),
            loose: crate::loose::LoosePolicy::from_config(c),
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RunReport {
    pub executed: usize,
    pub uploaded: usize,
    pub conflicts: usize,
    pub waiting_confirmation: usize,
    pub recovered: usize,
    /// Operações paradas por estarem em pasta fora do backup.
    pub excluded: usize,
}

/// Pasta fora do backup volta a ser conferida depois deste tempo (ou na hora, com a escolha
/// "enviar mesmo assim").
pub const EXCLUDED_RECHECK_MS: i64 = 10 * 60 * 1000;

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error(transparent)]
    Provider(#[from] ProviderError),
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("disco: {0}")]
    Io(#[from] std::io::Error),
    #[error("o arquivo enviado não confere com a cópia local")]
    Checksum,
    #[error("arquivo mudou durante o envio")]
    Changed,
    #[error("esperando: {0}")]
    Wait(&'static str),
}

impl From<rusqlite::Error> for SyncError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Db(DbError::Sql(e))
    }
}

impl From<crate::cache::CacheError> for SyncError {
    fn from(e: crate::cache::CacheError) -> Self {
        match e {
            crate::cache::CacheError::Provider(p) => Self::Provider(p),
            crate::cache::CacheError::Db(d) => Self::Db(d),
            crate::cache::CacheError::Io(i) => Self::Io(i),
            other => Self::Io(std::io::Error::other(other.to_string())),
        }
    }
}

pub struct Engine {
    pub db: Arc<Db>,
    pub provider: Arc<dyn CloudProvider>,
    pub cache: Arc<Cache>,
    pub files: Arc<LocalFiles>,
    pub disposal: Disposal,
    pub cfg: EngineConfig,
    limiter: Arc<crate::transfer::RateLimiter>,
    transfers: Option<Arc<crate::transfer::Transfers>>,
    inflight: Mutex<HashSet<i64>>,
}

impl Engine {
    pub fn new(
        db: Arc<Db>,
        provider: Arc<dyn CloudProvider>,
        cache: Arc<Cache>,
        files: Arc<LocalFiles>,
        disposal: Disposal,
        cfg: EngineConfig,
    ) -> Self {
        Self {
            limiter: crate::transfer::RateLimiter::new(cfg.kbps),
            transfers: None,
            db,
            provider,
            cache,
            files,
            disposal,
            cfg,
            inflight: Mutex::new(HashSet::new()),
        }
    }

    /// Usa o limite de envio e o registro de transferências do serviço (ajustáveis na hora).
    pub fn with_io(mut self, io: &crate::transfer::Io) -> Self {
        self.limiter = io.upload.clone();
        self.transfers = Some(io.transfers.clone());
        self
    }

    /// Mantém o estoque de IDs reservados (precisa de rede).
    pub fn refill_ids(&self) -> Result<(), SyncError> {
        if db::pool_size(&self.db.conn())? >= POOL_MIN {
            return Ok(());
        }
        let ids = self.provider.generate_ids(POOL_REFILL)?;
        db::add_pool_ids(&self.db.conn(), &ids)?;
        Ok(())
    }

    /// Admissão na fila: item em pasta fora do backup (ou indecidível) não sai da máquina.
    fn admitted(&self, op: &Op) -> Result<bool, SyncError> {
        let c = self.db.conn();
        let Some(item) = db::item(&c, &op.item_id)? else {
            return Ok(true);
        };
        if self.cfg.loose.admit(&c, &item).allowed() {
            return Ok(true);
        }
        ops::postpone(&c, op.seq, EXCLUDED_RECHECK_MS)?;
        Ok(false)
    }

    /// Uma rodada: reconcilia o que sumiu da nuvem e executa a fila pronta.
    /// `Disconnected` interrompe a rodada (nada é tentado sem conta).
    pub fn run_once(&self) -> Result<RunReport, SyncError> {
        let mut rep = RunReport::default();
        match self.refill_ids() {
            Err(SyncError::Provider(ProviderError::Disconnected)) => {
                return Err(ProviderError::Disconnected.into());
            }
            Err(e) => crate::log::warn(&format!("estoque de IDs não renovado: {e}")),
            Ok(()) => {}
        }
        rep.recovered += self.reconcile_gone()?;
        rep.waiting_confirmation = self.gate_trash_batch()?;
        let ready = ops::ready(&self.db.conn(), crate::now_ms(), 10_000)?;
        let mut uploads = Vec::new();
        for op in ready {
            if matches!(op.kind, OpKind::Upload | OpKind::CreateFolder) && !self.admitted(&op)? {
                rep.excluded += 1;
                continue;
            }
            match op.kind {
                OpKind::Upload => uploads.push(op),
                _ => {
                    // Metadados em ordem: pasta criada antes do que vai dentro dela.
                    match self.exec_meta(&op) {
                        Ok(()) => rep.executed += 1,
                        Err(SyncError::Provider(ProviderError::Disconnected)) => {
                            return Err(ProviderError::Disconnected.into());
                        }
                        Err(e) => self.handle_error(&op, &e)?,
                    }
                }
            }
        }
        let results: Mutex<Vec<(Op, Result<Outcome, SyncError>)>> = Mutex::new(Vec::new());
        let queue = Mutex::new(uploads.into_iter());
        let disconnected = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            for _ in 0..self.cfg.parallel {
                s.spawn(|| {
                    loop {
                        if disconnected.load(std::sync::atomic::Ordering::Relaxed) {
                            return;
                        }
                        let Some(op) = queue.lock().unwrap().next() else {
                            return;
                        };
                        if !self.inflight.lock().unwrap().insert(op.seq) {
                            continue;
                        }
                        let r = self.upload(&op);
                        self.inflight.lock().unwrap().remove(&op.seq);
                        if matches!(r, Err(SyncError::Provider(ProviderError::Disconnected))) {
                            disconnected.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                        results.lock().unwrap().push((op, r));
                    }
                });
            }
        });
        for (op, r) in results.into_inner().unwrap() {
            match r {
                Ok(Outcome::Uploaded) => {
                    rep.executed += 1;
                    rep.uploaded += 1
                }
                Ok(Outcome::Conflict) => {
                    rep.executed += 1;
                    rep.conflicts += 1
                }
                Ok(Outcome::Recovered) => rep.recovered += 1,
                Ok(Outcome::Nothing) => rep.executed += 1,
                Err(SyncError::Provider(ProviderError::Disconnected)) => {}
                Err(e) => self.handle_error(&op, &e)?,
            }
        }
        if disconnected.into_inner() {
            return Err(ProviderError::Disconnected.into());
        }
        Ok(rep)
    }

    fn handle_error(&self, op: &Op, e: &SyncError) -> Result<(), SyncError> {
        let c = self.db.conn();
        match e {
            SyncError::Wait(_) => ops::postpone(&c, op.seq, 1_000.max(self.cfg.settle_ms as i64))?,
            // Sem rede não conta tentativa: o arquivo espera a conexão voltar.
            SyncError::Provider(ProviderError::Offline) => ops::postpone(&c, op.seq, 15_000)?,
            SyncError::Changed => ops::postpone(&c, op.seq, self.cfg.settle_ms as i64)?,
            other => {
                let msg = other.to_string();
                let failed = ops::retry_later(&c, op.seq, &msg, MAX_ATTEMPTS)?;
                if let Some(mut s) = db::local_state(&c, &op.item_id)? {
                    s.error = Some(msg.clone());
                    db::put_local_state(&c, &s)?;
                }
                let kind = if failed {
                    format!("{}_failed", op.kind.as_str())
                } else {
                    format!("{}_retry", op.kind.as_str())
                };
                let name = db::item(&c, &op.item_id)?.map(|i| i.local_name);
                let detail = serde_json::json!({ "name": name, "reason": msg }).to_string();
                db::push_event(&c, &kind, Some(&op.item_id), Some(&detail))?;
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------ lixeira em lote

    /// Exclusões esperam `TRASH_GRACE_MS` sem novas exclusões; um lote acima do limite vai
    /// para "aguardando confirmação" (nada é enviado à lixeira até o usuário decidir).
    fn gate_trash_batch(&self) -> Result<usize, SyncError> {
        let c = self.db.conn();
        let queued: Vec<Op> = ops::list(&c, Some(OpState::Queued), 100_000)?
            .into_iter()
            .filter(|o| o.kind == OpKind::Trash && o.payload.get("confirmed").is_none())
            .collect();
        let waiting = ops::count(&c, Some(OpKind::Trash), Some(OpState::AwaitingConfirmation))?;
        if queued.is_empty() {
            return Ok(waiting as usize);
        }
        let newest = queued.iter().map(|o| o.created_ms).max().unwrap_or(0);
        let now = crate::now_ms();
        if now - newest < crate::localtree::TRASH_GRACE_MS || waiting > 0 {
            // Lote ainda chegando (ou já há lote esperando: junta tudo na mesma decisão).
            let hold = if waiting > 0 {
                "awaiting_confirmation"
            } else {
                "queued"
            };
            for o in &queued {
                c.execute(
                    "UPDATE ops SET state = ?2, next_try_ms = max(next_try_ms, ?3) WHERE seq = ?1",
                    rusqlite::params![o.seq, hold, newest + crate::localtree::TRASH_GRACE_MS],
                )?;
            }
            return Ok(if waiting > 0 {
                (waiting as usize) + queued.len()
            } else {
                0
            });
        }
        if queued.len() > self.cfg.trash_threshold {
            for o in &queued {
                c.execute(
                    "UPDATE ops SET state = 'awaiting_confirmation' WHERE seq = ?1",
                    [o.seq],
                )?;
            }
            db::push_event(
                &c,
                "trash_confirmation_needed",
                None,
                Some(&queued.len().to_string()),
            )?;
            return Ok(queued.len());
        }
        Ok(0)
    }

    /// O usuário confirmou: o lote vai para a lixeira do Drive.
    pub fn confirm_trash(db: &Db) -> Result<usize, DbError> {
        db.tx(|tx| {
            let n = tx.execute(
                "UPDATE ops SET state = 'queued', next_try_ms = 0,
                     payload = json_set(payload, '$.confirmed', json('true'))
                 WHERE kind = 'trash' AND state = 'awaiting_confirmation'",
                [],
            )?;
            db::push_event(tx, "trash_confirmed", None, Some(&n.to_string()))?;
            Ok(n)
        })
    }

    /// Desfaz exclusões ainda não executadas: os itens voltam para a pasta.
    pub fn undo_trash(db: &Db, only_awaiting: bool) -> Result<usize, DbError> {
        db.tx(|tx| {
            let pending: Vec<Op> = ops::list(tx, None, 100_000)?
                .into_iter()
                .filter(|o| {
                    o.kind == OpKind::Trash
                        && (!only_awaiting || o.state == OpState::AwaitingConfirmation)
                        && o.payload.get("remote_done").is_none()
                })
                .collect();
            for op in &pending {
                let Some(it) = db::item(tx, &op.item_id)? else {
                    ops::done(tx, op.seq)?;
                    continue;
                };
                let want = op
                    .payload
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&it.remote_name)
                    .to_owned();
                // Nome pode ter sido ocupado depois: desempata sem sobrescrever.
                let mut name = want.clone();
                let mut n = 2;
                while let Some(o) = db::occupant(tx, it.parent_id.as_deref().unwrap_or(""), &name)?
                {
                    if o.id == it.id {
                        break;
                    }
                    name = crate::names::with_suffix(&want, n);
                    n += 1;
                }
                tx.execute(
                    "UPDATE items SET local_name = ?2 WHERE id = ?1",
                    rusqlite::params![it.id, name],
                )?;
                if let Some(mut s) = db::local_state(tx, &it.id)? {
                    s.delete_state = DeleteState::None;
                    db::put_local_state(tx, &s)?;
                }
                ops::done(tx, op.seq)?;
                if db::local_state(tx, &it.id)?.is_some_and(|s| s.dirty && !s.local_only) {
                    ops::enqueue(tx, OpKind::Upload, &it.id, None, 0)?;
                }
            }
            db::push_event(tx, "trash_undone", None, Some(&pending.len().to_string()))?;
            Ok(pending.len())
        })
    }

    // ------------------------------------------------------------ metadados

    fn exec_meta(&self, op: &Op) -> Result<(), SyncError> {
        let Some(it) = self.db.item(&op.item_id)? else {
            ops::done(&self.db.conn(), op.seq)?;
            return Ok(());
        };
        match op.kind {
            OpKind::CreateFolder => self.create_folder(op, &it),
            OpKind::Move => self.move_remote(op, &it),
            OpKind::Trash => self.trash(op, &it),
            OpKind::Upload => unreachable!(),
        }
    }

    fn parent_ready(&self, it: &Item) -> Result<String, SyncError> {
        let pid = it.parent_id.clone().ok_or(SyncError::Wait("raiz"))?;
        let p = self.db.item(&pid)?.ok_or(SyncError::Wait("pasta"))?;
        if !p.remote {
            return Err(SyncError::Wait("pasta ainda não criada na nuvem"));
        }
        Ok(pid)
    }

    fn create_folder(&self, op: &Op, it: &Item) -> Result<(), SyncError> {
        if it.remote {
            ops::done(&self.db.conn(), op.seq)?;
            return Ok(());
        }
        let parent = self.parent_ready(it)?;
        let created = match self
            .provider
            .create_folder(&it.id, &parent, &it.remote_name)
        {
            Ok(n) => n,
            Err(ProviderError::AlreadyExists) => self.provider.get(&it.id)?.item,
            Err(e) => return Err(e.into()),
        };
        self.db.tx(|tx| {
            mark_remote(tx, &it.id, &created)?;
            ops::done(tx, op.seq)?;
            db::push_event(tx, "folder_created", Some(&it.id), Some(&it.local_name))?;
            Ok(())
        })?;
        Ok(())
    }

    fn move_remote(&self, op: &Op, it: &Item) -> Result<(), SyncError> {
        if !it.remote {
            ops::done(&self.db.conn(), op.seq)?;
            return Ok(());
        }
        let parent = self.parent_ready(it)?;
        let cur = match self.provider.get(&it.id) {
            Ok(r) => r,
            Err(ProviderError::NotFound) => {
                // Sumiu da nuvem: o índice trata (recuperação/lixeira do computador).
                ops::done(&self.db.conn(), op.seq)?;
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };
        let cur_parent = cur.item.parent_id.clone();
        let same_parent = cur_parent.as_deref() == Some(parent.as_str());
        if same_parent && cur.item.remote_name == it.remote_name {
            ops::done(&self.db.conn(), op.seq)?;
            return Ok(());
        }
        let (add, remove) = if same_parent {
            (None, None)
        } else {
            (Some(parent.as_str()), cur_parent.as_deref())
        };
        self.provider
            .move_item(&it.id, &it.remote_name, add, remove)?;
        self.db.tx(|tx| {
            // Só remove a operação se ninguém renomeou de novo enquanto ela rodava.
            let still = db::item(tx, &it.id)?;
            if still
                .as_ref()
                .is_some_and(|s| s.parent_id == it.parent_id && s.remote_name == it.remote_name)
            {
                ops::done(tx, op.seq)?;
            }
            db::push_event(tx, "moved", Some(&it.id), Some(&it.remote_name))?;
            Ok(())
        })?;
        Ok(())
    }

    fn trash(&self, op: &Op, it: &Item) -> Result<(), SyncError> {
        if op.payload.get("remote_done").is_none() {
            if self.files.get(&it.id).writers > 0 {
                return Err(SyncError::Wait("arquivo aberto"));
            }
            if it.remote {
                match self.provider.trash(&it.id) {
                    Ok(()) | Err(ProviderError::NotFound) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            let mut p = op.payload.clone();
            p["remote_done"] = serde_json::json!(true);
            ops::set_payload(&self.db.conn(), op.seq, &p)?;
        }
        // Já está na lixeira do Drive. As cópias locais do item (e de dentro da pasta) vão
        // para a lixeira do computador; falhar aqui mantém o item oculto e tenta de novo.
        let base_path = op
            .payload
            .get("path")
            .and_then(|v| v.as_str())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.cfg.mount.join(&it.local_name));
        let subtree = self.subtree(&it.id)?;
        for (id, rel) in &subtree {
            let original = if rel.as_os_str().is_empty() {
                base_path.clone()
            } else {
                base_path.join(rel)
            };
            self.dispose_local_copy(id, &original, false)?;
        }
        self.db.tx(|tx| {
            for (id, _) in subtree.iter().rev() {
                db::delete_item_rows(tx, id)?;
            }
            db::push_event(
                tx,
                "trashed",
                Some(&it.id),
                op.payload.get("name").and_then(|v| v.as_str()),
            )?;
            Ok(())
        })?;
        Ok(())
    }

    /// Item e descendentes, com caminho relativo ao item (pais antes dos filhos).
    fn subtree(&self, id: &str) -> Result<Vec<(String, PathBuf)>, SyncError> {
        let c = self.db.conn();
        let mut out = vec![(id.to_owned(), PathBuf::new())];
        let mut i = 0;
        while i < out.len() {
            let (pid, rel) = out[i].clone();
            for ch in db::all_children(&c, &pid)? {
                let name = if ch.local_name.starts_with(".nuvra-apagado-") {
                    ch.remote_name.clone()
                } else {
                    ch.local_name.clone()
                };
                out.push((ch.id.clone(), rel.join(name)));
            }
            i += 1;
        }
        Ok(out)
    }

    /// Cópia local de um item que está saindo da pasta: alteração não enviada →
    /// recuperação (`recover = true`) ou lixeira do computador; parte de download → descarta.
    /// Devolve `Some(destino)` se algo foi guardado.
    fn dispose_local_copy(
        &self,
        id: &str,
        original: &std::path::Path,
        recover: bool,
    ) -> Result<Option<PathBuf>, SyncError> {
        let Ok(path) = self.cache.path(id) else {
            return Ok(None);
        };
        if !path.exists() {
            return Ok(None);
        }
        let ls = self
            .db
            .local_state(id)?
            .unwrap_or_else(|| LocalState::new(id));
        if ls.presence == Presence::Partial || (ls.presence == Presence::Cloud && !ls.dirty) {
            // Só partes de download (cópia da nuvem incompleta): não é dado do usuário.
            std::fs::remove_file(&path)?;
            return Ok(None);
        }
        if ls.local_only && !recover {
            std::fs::remove_file(&path)?;
            return Ok(None);
        }
        let dest = if recover && ls.dirty {
            let name = original
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| id.to_owned());
            let d = self.disposal.to_recovery(&path, &name)?;
            db::push_event(
                &self.db.conn(),
                "recovered",
                Some(id),
                Some(&d.to_string_lossy()),
            )?;
            d
        } else {
            self.disposal.to_trash(&path, original)?
        };
        Ok(Some(dest))
    }

    // ------------------------------------------------------------ sumiu da nuvem

    /// Itens que sumiram da nuvem (lixeira/remoção por outro cliente) e tinham estado local:
    /// alteração não enviada → recuperação (com aviso); cópia limpa → lixeira do computador.
    pub fn reconcile_gone(&self) -> Result<usize, SyncError> {
        let gone: Vec<String> = {
            let c = self.db.conn();
            let mut st = c.prepare(
                "SELECT s.item_id FROM local_state s JOIN items i ON i.id = s.item_id
                 WHERE s.delete_state = 'remote_gone' ORDER BY i.ino DESC",
            )?;
            st.query_map([], |r| r.get::<_, String>(0))?
                .filter_map(|r| r.ok())
                .collect()
        };
        let mut recovered = 0;
        for id in gone {
            let Some(it) = self.db.item(&id)? else {
                continue;
            };
            if self.files.get(&id).writers > 0 {
                continue;
            }
            if it.kind == ItemKind::Folder {
                if db::all_children(&self.db.conn(), &id)?.is_empty() {
                    self.db.tx(|tx| db::delete_item_rows(tx, &id))?;
                }
                continue;
            }
            let original = self.mount_path(&it);
            match self.dispose_local_copy(&id, &original, true) {
                Ok(Some(_)) => {
                    recovered += 1;
                    self.db.tx(|tx| db::delete_item_rows(tx, &id))?;
                }
                Ok(None) => self.db.tx(|tx| db::delete_item_rows(tx, &id))?,
                Err(e) => {
                    let msg = e.to_string();
                    let c = self.db.conn();
                    if let Some(mut s) = db::local_state(&c, &id)? {
                        if s.error.as_deref() != Some(msg.as_str()) {
                            db::push_event(&c, "preserve_failed", Some(&id), Some(&msg))?;
                        }
                        s.error = Some(msg);
                        db::put_local_state(&c, &s)?;
                    }
                }
            }
        }
        Ok(recovered)
    }

    fn mount_path(&self, it: &Item) -> PathBuf {
        let mut p = self.cfg.mount.clone();
        match crate::index::local_path(&self.db, &it.id) {
            Ok(Some(parts)) => {
                for x in parts {
                    p.push(x);
                }
            }
            _ => p.push(&it.local_name),
        }
        p
    }

    // ------------------------------------------------------------ envio

    fn upload(&self, op: &Op) -> Result<Outcome, SyncError> {
        let c_done = |seq| -> Result<Outcome, SyncError> {
            ops::done(&self.db.conn(), seq)?;
            Ok(Outcome::Nothing)
        };
        let Some(it) = self.db.item(&op.item_id)? else {
            return c_done(op.seq);
        };
        let Some(ls) = self.db.local_state(&it.id)? else {
            return c_done(op.seq);
        };
        if !ls.dirty || ls.local_only || ls.delete_state != DeleteState::None {
            return c_done(op.seq);
        }
        if it.kind != ItemKind::File {
            return c_done(op.seq);
        }
        if !self.files.is_stable(&it.id, self.cfg.settle_ms) {
            return Err(SyncError::Wait("arquivo em uso"));
        }
        let path = self.cache.path(&it.id)?;
        let rev0 = self.files.get(&it.id).rev;
        let md = std::fs::metadata(&path)?;
        let size = md.len();
        let md5 = md5_file(&path)?;
        if self.files.get(&it.id).rev != rev0 || std::fs::metadata(&path)?.len() != size {
            return Err(SyncError::Changed);
        }
        let mtime_ms = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64);

        // Destino e conflito, conferidos na nuvem agora.
        let mut target = if it.remote {
            match self.provider.get(&it.id) {
                Err(ProviderError::NotFound) => return self.remote_gone_dirty(op, &it),
                Err(e) => return Err(e.into()),
                Ok(rf) if rf.trashed => return self.remote_gone_dirty(op, &it),
                Ok(rf) => {
                    if rf.item.md5.as_deref() == Some(md5.as_str()) && rf.item.size == size {
                        // A nuvem já tem exatamente isto (envio anterior concluído).
                        return self.commit_upload(op, &it, &rf.item, &md5, size, mtime_ms, rev0);
                    }
                    if rf.item.md5 != ls.confirmed_md5 {
                        return self.conflict(op, &it);
                    }
                    UploadTarget::Existing { id: it.id.clone() }
                }
            }
        } else {
            let parent = self.parent_ready(&it)?;
            UploadTarget::New {
                id: it.id.clone(),
                parent,
                name: it.remote_name.clone(),
            }
        };

        // Sessão retomável (só vale para este mesmo conteúdo).
        let mut payload = op.payload.clone();
        let same = payload.get("md5").and_then(|v| v.as_str()) == Some(md5.as_str())
            && payload.get("size").and_then(|v| v.as_u64()) == Some(size);
        let mut session = payload
            .get("session")
            .and_then(|v| v.as_str())
            .filter(|_| same)
            .map(str::to_owned);
        let mut restarted = false;
        loop {
            let s = match &session {
                Some(s) => s.clone(),
                None => {
                    let s = match self.provider.start_upload(&target, size) {
                        Ok(s) => s,
                        Err(ProviderError::AlreadyExists) => {
                            // Criação repetida depois de uma queda: confere o que já está lá.
                            let rf = self.provider.get(&it.id)?;
                            if rf.item.md5.as_deref() == Some(md5.as_str()) && rf.item.size == size
                            {
                                return self
                                    .commit_upload(op, &it, &rf.item, &md5, size, mtime_ms, rev0);
                            }
                            target = UploadTarget::Existing { id: it.id.clone() };
                            continue;
                        }
                        Err(e) => return Err(e.into()),
                    };
                    payload = serde_json::json!({ "session": s, "md5": md5, "size": size });
                    // Gravada antes de mandar bytes: reiniciar retoma a mesma sessão.
                    ops::set_payload(&self.db.conn(), op.seq, &payload)?;
                    s
                }
            };
            match self.send_session(&s, &path, size, &it.id, rev0) {
                Ok(file) => {
                    if file.md5.as_deref() != Some(md5.as_str()) || file.size != size {
                        // Conferência falhou: a sessão é descartada e o envio recomeça.
                        ops::set_payload(&self.db.conn(), op.seq, &serde_json::json!({}))?;
                        db::push_event(
                            &self.db.conn(),
                            "upload_checksum_mismatch",
                            Some(&it.id),
                            Some(&it.local_name),
                        )?;
                        return Err(SyncError::Checksum);
                    }
                    return self.commit_upload(op, &it, &file, &md5, size, mtime_ms, rev0);
                }
                Err(SyncError::Provider(ProviderError::SessionExpired)) if !restarted => {
                    restarted = true;
                    session = None;
                    ops::set_payload(&self.db.conn(), op.seq, &serde_json::json!({}))?;
                }
                Err(SyncError::Changed) => {
                    ops::set_payload(&self.db.conn(), op.seq, &serde_json::json!({}))?;
                    return Err(SyncError::Changed);
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn send_session(
        &self,
        session: &str,
        path: &std::path::Path,
        size: u64,
        id: &str,
        rev0: u64,
    ) -> Result<NewItem, SyncError> {
        let mut offset = match self.provider.upload_status(session, size)? {
            UploadStatus::Done(f) => return Ok(f),
            UploadStatus::Incomplete(n) => n,
        };
        let f = File::open(path)?;
        let mut buf = vec![0u8; UPLOAD_CHUNK as usize];
        let name = db::item(&self.db.conn(), id)?
            .map(|i| i.local_name)
            .unwrap_or_else(|| {
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
        let progress = self
            .transfers
            .as_ref()
            .map(|t| t.start(id, &name, crate::transfer::Direction::Upload, size, offset));
        loop {
            if self.files.get(id).rev != rev0 {
                return Err(SyncError::Changed);
            }
            let n = (size - offset).min(UPLOAD_CHUNK) as usize;
            f.read_exact_at(&mut buf[..n], offset)?;
            self.limiter.take(n as u64);
            match self
                .provider
                .upload_chunk(session, offset, &buf[..n], size)?
            {
                UploadStatus::Done(file) => return Ok(file),
                UploadStatus::Incomplete(next) => {
                    if next <= offset && n > 0 {
                        return Err(ProviderError::Protocol("envio não avançou".into()).into());
                    }
                    offset = next;
                    if let Some(p) = &progress {
                        p.set_done(offset);
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_upload(
        &self,
        op: &Op,
        it: &Item,
        file: &NewItem,
        md5: &str,
        size: u64,
        mtime_ms: Option<i64>,
        rev0: u64,
    ) -> Result<Outcome, SyncError> {
        // Trava de uso ANTES do banco: ninguém começa a gravar entre a conferência e o "limpo".
        let files = self.files.lock();
        let use_now = files.get(&it.id).cloned().unwrap_or_default();
        let changed_since = use_now.rev != rev0 || use_now.writers > 0;
        self.db.tx(|tx| {
            mark_remote(tx, &it.id, file)?;
            let mut s = db::local_state(tx, &it.id)?.unwrap_or_else(|| LocalState::new(&it.id));
            s.confirmed_md5 = Some(md5.to_owned());
            s.confirmed_size = Some(size);
            s.confirmed_mtime_ms = mtime_ms;
            s.confirmed_at_ms = Some(crate::now_ms());
            s.presence = Presence::Local;
            s.error = None;
            s.dirty = changed_since;
            db::put_local_state(tx, &s)?;
            tx.execute(
                "UPDATE local_state SET cache_md5 = ?2, cache_size = ?3 WHERE item_id = ?1",
                rusqlite::params![it.id, md5, size as i64],
            )?;
            if changed_since {
                // A nuvem tem a versão conferida; a mais nova sobe na próxima rodada.
                ops::set_payload(tx, op.seq, &serde_json::json!({}))?;
                ops::postpone(tx, op.seq, self.cfg.settle_ms as i64)?;
            } else {
                ops::done(tx, op.seq)?;
            }
            db::push_event(tx, "uploaded", Some(&it.id), Some(&it.local_name))?;
            Ok(())
        })?;
        drop(files);
        Ok(Outcome::Uploaded)
    }

    /// A nuvem mudou desde a versão em que a edição local começou: a nuvem fica com o nome
    /// original; a cópia local vira um item novo `nome (conflito …)` e sobe.
    fn conflict(&self, op: &Op, it: &Item) -> Result<Outcome, SyncError> {
        let files = self.files.lock();
        if files.get(&it.id).is_some_and(|u| u.writers > 0) {
            return Err(SyncError::Wait("arquivo aberto"));
        }
        let day = &crate::trash::local_timestamp()[5..10];
        let day_month = format!("{}-{}", &day[3..5], &day[0..2]);
        let parent = it.parent_id.clone().unwrap_or_default();
        // Se a transação falhar depois de mover o arquivo de trabalho, ele volta ao lugar.
        let moved: std::cell::RefCell<Option<(PathBuf, PathBuf)>> = Default::default();
        let res = self.db.tx(|tx| {
            let new_id = db::take_pool_id(tx)?
                .ok_or_else(|| DbError::Corrupt("NO_IDS".into()))?;
            let mut n = 1;
            let name = loop {
                let cand = conflict_name(&it.remote_name, &self.cfg.machine, &day_month, n);
                let taken: i64 = tx.query_row(
                    "SELECT count(*) FROM items WHERE parent_id = ?1 AND (local_name = ?2 OR remote_name = ?2)",
                    rusqlite::params![parent, cand],
                    |r| r.get(0),
                )?;
                if taken == 0 {
                    break cand;
                }
                n += 1;
            };
            let from = self.cache.path(&it.id)?;
            let to = self.cache.path(&new_id)?;
            std::fs::rename(&from, &to)?;
            *moved.borrow_mut() = Some((from.clone(), to.clone()));
            let ni = NewItem {
                id: new_id.clone(),
                parent_id: Some(parent.clone()),
                remote_name: name.clone(),
                kind: ItemKind::File,
                mime: it.mime.clone(),
                size: std::fs::metadata(&to).map(|m| m.len()).unwrap_or(0),
                mtime_ms: crate::now_ms(),
                md5: None,
                version: None,
                link_target: None,
            };
            db::insert_local_item(tx, &ni, &name)?;
            let mut s = LocalState::new(&new_id);
            s.presence = Presence::Local;
            s.created_locally = true;
            s.dirty = true;
            db::put_local_state(tx, &s)?;
            ops::enqueue(tx, OpKind::Upload, &new_id, None, 0)?;
            // O original volta a ser só a versão da nuvem (baixada de novo ao abrir).
            let mut o = db::local_state(tx, &it.id)?.unwrap_or_else(|| LocalState::new(&it.id));
            o.presence = Presence::Cloud;
            o.dirty = false;
            o.confirmed_md5 = None;
            o.confirmed_size = None;
            o.error = None;
            db::put_local_state(tx, &o)?;
            tx.execute(
                "UPDATE local_state SET cache_md5 = NULL, cache_size = NULL WHERE item_id = ?1",
                [&it.id],
            )?;
            tx.execute("DELETE FROM cache_chunks WHERE item_id = ?1", [&it.id])?;
            ops::done(tx, op.seq)?;
            let detail = serde_json::json!({ "original": it.local_name, "copy": name }).to_string();
            db::push_event(tx, "conflict", Some(&new_id), Some(&detail))?;
            Ok(())
        });
        if res.is_err() {
            if let Some((from, to)) = moved.into_inner() {
                let _ = std::fs::rename(&to, &from);
            }
        }
        drop(files);
        match res {
            Ok(()) => Ok(Outcome::Conflict),
            Err(DbError::Corrupt(m)) if m == "NO_IDS" => Err(SyncError::Wait("sem IDs reservados")),
            Err(e) => Err(e.into()),
        }
    }

    /// Arquivo com alteração não enviada sumiu da nuvem: vai para a recuperação.
    fn remote_gone_dirty(&self, op: &Op, it: &Item) -> Result<Outcome, SyncError> {
        let _files = self.files.lock();
        let original = self.mount_path(it);
        self.dispose_local_copy(&it.id, &original, true)?;
        self.db.tx(|tx| {
            db::delete_item_rows(tx, &it.id)?;
            ops::done(tx, op.seq)?;
            Ok(())
        })?;
        Ok(Outcome::Recovered)
    }
}

enum Outcome {
    Uploaded,
    Conflict,
    Recovered,
    Nothing,
}

/// Grava os metadados que a nuvem devolveu sem mexer no nome/pasta locais (que podem ter
/// mudado durante o envio e têm a própria operação).
fn mark_remote(tx: &rusqlite::Connection, id: &str, f: &NewItem) -> Result<(), DbError> {
    tx.execute(
        "UPDATE items SET remote = 1, md5 = ?2, size = CASE WHEN kind = 'file' THEN ?3 ELSE size END,
             version = ?4, mtime_ms = CASE WHEN ?5 > 0 THEN ?5 ELSE mtime_ms END, mime = ?6
         WHERE id = ?1",
        rusqlite::params![id, f.md5, f.size as i64, f.version, f.mtime_ms, f.mime],
    )?;
    Ok(())
}
