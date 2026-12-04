//! Cache de conteúdo baixado sob demanda.
//!
//! - Fica em `data/cache/<id>` (fora da pasta montada), arquivo esparso do tamanho real.
//! - Download por partes de `CHUNK` bytes. Cada parte é gravada e sincronizada no disco
//!   (`fdatasync`) ANTES de entrar em `cache_chunks`: depois de queda de energia, parte
//!   marcada é parte íntegra. Downloads retomam do que já está marcado.
//! - Com todas as partes, o MD5 do arquivo é conferido com o da nuvem. Diferente = partes
//!   descartadas, nada é dado como "na máquina".
//! - A versão da nuvem (md5/tamanho) é gravada junto: se a nuvem mudar, as partes antigas
//!   não são servidas.

use crate::db::{self, Db, DbError};
use crate::model::{Item, ItemKind, LocalState, Presence};
use crate::provider::{CloudProvider, ProviderError};
use rusqlite::{OptionalExtension, params};
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

pub const CHUNK: u64 = 4 * 1024 * 1024;
/// Partes baixadas em paralelo por arquivo.
pub const PARALLEL: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error(transparent)]
    Provider(#[from] ProviderError),
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("disco: {0}")]
    Io(#[from] io::Error),
    #[error("o conteúdo baixado não confere com a nuvem")]
    Checksum,
    #[error("item sem conteúdo baixável")]
    NotAFile,
}

impl From<rusqlite::Error> for CacheError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Db(DbError::Sql(e))
    }
}

pub struct Cache {
    dir: PathBuf,
    db: Arc<Db>,
    provider: Arc<dyn CloudProvider>,
    /// Partes sendo baixadas agora (item, índice): evita baixar a mesma parte duas vezes.
    inflight: Mutex<HashSet<(String, u64)>>,
    cv: Condvar,
    /// Downloads completos em andamento.
    full: Mutex<HashSet<String>>,
    /// Limite de download e registro de progresso do serviço (ausente em testes).
    io: std::sync::OnceLock<Arc<crate::transfer::Io>>,
}

impl Cache {
    pub fn new(
        dir: PathBuf,
        db: Arc<Db>,
        provider: Arc<dyn CloudProvider>,
    ) -> io::Result<Arc<Self>> {
        crate::paths::ensure_private_dir(&dir)?;
        Ok(Arc::new(Self {
            dir,
            db,
            provider,
            inflight: Mutex::new(HashSet::new()),
            cv: Condvar::new(),
            full: Mutex::new(HashSet::new()),
            io: std::sync::OnceLock::new(),
        }))
    }

    fn chunks_done(&self, id: &str) -> Result<u64, CacheError> {
        let n: i64 = self.db.conn().query_row(
            "SELECT count(*) FROM cache_chunks WHERE item_id = ?1",
            [id],
            |r| r.get(0),
        )?;
        Ok(n as u64)
    }

    /// Passa a respeitar o limite de download e publicar progresso (uma vez, ao iniciar).
    pub fn attach_io(&self, io: Arc<crate::transfer::Io>) {
        let _ = self.io.set(io);
    }

    pub fn provider(&self) -> &Arc<dyn CloudProvider> {
        &self.provider
    }

    pub fn db(&self) -> &Arc<Db> {
        &self.db
    }

    /// Caminho do cache. O ID já foi validado na entrada do índice; validado de novo aqui.
    pub fn path(&self, id: &str) -> io::Result<PathBuf> {
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "ID inválido"));
        }
        Ok(self.dir.join(id))
    }

    fn chunk_count(size: u64) -> u64 {
        size.div_ceil(CHUNK)
    }

    /// Garante que o registro de cache corresponde à versão atual da nuvem; senão zera as partes.
    fn ensure_version(&self, item: &Item) -> Result<(), CacheError> {
        let c = self.db.conn();
        let row: Option<(Option<String>, Option<i64>)> = c
            .query_row(
                "SELECT cache_md5, cache_size FROM local_state WHERE item_id = ?1",
                [&item.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let current = (item.md5.clone(), Some(item.size as i64));
        if row.as_ref().map(|(m, s)| (m.clone(), *s)) == Some(current.clone()) {
            return Ok(());
        }
        if db::local_state(&c, &item.id)?.is_none() {
            db::put_local_state(&c, &LocalState::new(&item.id))?;
        }
        c.execute("DELETE FROM cache_chunks WHERE item_id = ?1", [&item.id])?;
        c.execute(
            "UPDATE local_state SET cache_md5 = ?2, cache_size = ?3, presence = 'cloud' WHERE item_id = ?1",
            params![item.id, item.md5, item.size as i64],
        )?;
        Ok(())
    }

    fn have_chunk(&self, id: &str, idx: u64) -> Result<bool, CacheError> {
        let n: i64 = self.db.conn().query_row(
            "SELECT count(*) FROM cache_chunks WHERE item_id = ?1 AND idx = ?2",
            params![id, idx as i64],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    fn open_file(&self, item: &Item) -> Result<File, CacheError> {
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.path(&item.id)?)?;
        if f.metadata()?.len() != item.size {
            f.set_len(item.size)?;
        }
        Ok(f)
    }

    /// Garante a parte `idx` no disco. Se outra thread já está baixando, espera por ela.
    fn ensure_chunk(&self, item: &Item, idx: u64) -> Result<(), CacheError> {
        let key = (item.id.clone(), idx);
        {
            let mut inf = self.inflight.lock().unwrap_or_else(|p| p.into_inner());
            loop {
                if self.have_chunk(&item.id, idx)? {
                    return Ok(());
                }
                if !inf.contains(&key) {
                    inf.insert(key.clone());
                    break;
                }
                inf = self.cv.wait(inf).unwrap_or_else(|p| p.into_inner());
            }
        }
        let result = self.download_chunk(item, idx);
        let mut inf = self.inflight.lock().unwrap_or_else(|p| p.into_inner());
        inf.remove(&key);
        self.cv.notify_all();
        result
    }

    fn download_chunk(&self, item: &Item, idx: u64) -> Result<(), CacheError> {
        let start = idx * CHUNK;
        let end = (start + CHUNK).min(item.size);
        if let Some(io) = self.io.get() {
            io.download.take(end - start);
        }
        let bytes = self.provider.download(&item.id, start, end)?;
        let f = self.open_file(item)?;
        f.write_all_at(&bytes, start)?;
        f.sync_data()?;
        let c = self.db.conn();
        // Só marca se a versão da nuvem ainda é a mesma de quando começou.
        let still: Option<String> = c
            .query_row(
                "SELECT cache_md5 FROM local_state WHERE item_id = ?1",
                [&item.id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        if still == item.md5 {
            c.execute(
                "INSERT OR IGNORE INTO cache_chunks (item_id, idx) VALUES (?1, ?2)",
                params![item.id, idx as i64],
            )?;
            c.execute(
                "UPDATE local_state SET presence = 'partial' WHERE item_id = ?1 AND presence = 'cloud'",
                [&item.id],
            )?;
        }
        Ok(())
    }

    /// Conteúdo completo na máquina? (conferido com a nuvem, ou alteração local que é a
    /// versão mais nova e ainda vai subir)
    pub fn is_local(&self, item: &Item) -> bool {
        match self.db.local_state(&item.id) {
            Ok(Some(s)) if s.presence == Presence::Local => s.dirty || self.cache_matches(item),
            _ => false,
        }
    }

    /// A cópia local é a versão de trabalho (alterada ou criada aqui, ainda não enviada).
    pub fn is_working_copy(&self, item: &Item) -> bool {
        matches!(self.db.local_state(&item.id), Ok(Some(s)) if s.dirty)
    }

    fn cache_matches(&self, item: &Item) -> bool {
        let c = self.db.conn();
        let row: Option<(Option<String>, Option<i64>)> = c
            .query_row(
                "SELECT cache_md5, cache_size FROM local_state WHERE item_id = ?1",
                [&item.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten();
        row == Some((item.md5.clone(), Some(item.size as i64)))
    }

    /// Lê `[offset, offset+len)`, baixando só as partes que faltam (as pedidas primeiro).
    pub fn read(&self, item: &Item, offset: u64, len: u32) -> Result<Vec<u8>, CacheError> {
        if item.kind != ItemKind::File {
            return Err(CacheError::NotAFile);
        }
        if self.is_working_copy(item) {
            // Tamanho real do arquivo de trabalho (pode estar crescendo agora).
            let f = File::open(self.path(&item.id)?)?;
            let size = f.metadata()?.len();
            if offset >= size || len == 0 {
                return Ok(Vec::new());
            }
            let end = (offset + len as u64).min(size);
            let mut buf = vec![0u8; (end - offset) as usize];
            f.read_exact_at(&mut buf, offset)?;
            return Ok(buf);
        }
        if offset >= item.size || len == 0 {
            return Ok(Vec::new());
        }
        let end = (offset + len as u64).min(item.size);
        if !self.is_local(item) {
            self.ensure_version(item)?;
            for idx in offset / CHUNK..=(end - 1) / CHUNK {
                self.ensure_chunk(item, idx)?;
            }
        }
        let f = File::open(self.path(&item.id)?)?;
        let mut buf = vec![0u8; (end - offset) as usize];
        f.read_exact_at(&mut buf, offset)?;
        Ok(buf)
    }

    /// Baixa o arquivo inteiro (partes em paralelo), confere o MD5 e marca como local.
    /// Retomável: partes já marcadas não são baixadas de novo.
    pub fn download_all(&self, item: &Item) -> Result<(), CacheError> {
        if item.kind != ItemKind::File {
            return Err(CacheError::NotAFile);
        }
        if self.is_local(item) {
            return Ok(());
        }
        self.ensure_version(item)?;
        let n = Self::chunk_count(item.size);
        let next = Mutex::new(0u64);
        let errors: Mutex<Option<CacheError>> = Mutex::new(None);
        let have = self.chunks_done(&item.id).unwrap_or(0);
        let done = AtomicU64::new((have * CHUNK).min(item.size));
        let progress = self.io.get().map(|io| {
            io.transfers.start(
                &item.id,
                &item.local_name,
                crate::transfer::Direction::Download,
                item.size,
                done.load(Ordering::Relaxed),
            )
        });
        std::thread::scope(|s| {
            for _ in 0..PARALLEL.min(n.max(1) as usize) {
                s.spawn(|| {
                    loop {
                        if errors.lock().unwrap().is_some() {
                            return;
                        }
                        let idx = {
                            let mut g = next.lock().unwrap();
                            let v = *g;
                            *g += 1;
                            v
                        };
                        if idx >= n {
                            return;
                        }
                        let fresh = !self.have_chunk(&item.id, idx).unwrap_or(false);
                        if let Err(e) = self.ensure_chunk(item, idx) {
                            errors.lock().unwrap().get_or_insert(e);
                            return;
                        }
                        if fresh {
                            let len = (item.size - idx * CHUNK).min(CHUNK);
                            let d = done.fetch_add(len, Ordering::Relaxed) + len;
                            if let Some(p) = &progress {
                                p.set_done(d);
                            }
                        }
                    }
                });
            }
        });
        if let Some(e) = errors.into_inner().unwrap() {
            return Err(e);
        }
        if item.size == 0 {
            self.open_file(item)?;
        }
        self.verify_and_finish(item)
    }

    fn verify_and_finish(&self, item: &Item) -> Result<(), CacheError> {
        let path = self.path(&item.id)?;
        if let Some(expected) = &item.md5 {
            let got = md5_file(&path)?;
            if &got != expected {
                let c = self.db.conn();
                c.execute("DELETE FROM cache_chunks WHERE item_id = ?1", [&item.id])?;
                c.execute(
                    "UPDATE local_state SET presence = 'cloud' WHERE item_id = ?1",
                    [&item.id],
                )?;
                db::push_event(&c, "download_checksum_mismatch", Some(&item.id), None)?;
                return Err(CacheError::Checksum);
            }
        }
        let c = self.db.conn();
        let mut s = db::local_state(&c, &item.id)?.unwrap_or_else(|| LocalState::new(&item.id));
        s.presence = Presence::Local;
        s.confirmed_md5 = item.md5.clone();
        s.confirmed_size = Some(item.size);
        s.confirmed_at_ms = Some(crate::now_ms());
        s.error = None;
        db::put_local_state(&c, &s)?;
        db::push_event(&c, "downloaded", Some(&item.id), None)?;
        Ok(())
    }

    /// Dispara o download completo em segundo plano (uma vez por item).
    pub fn spawn_full_download(self: &Arc<Self>, item: Item) {
        {
            let mut f = self.full.lock().unwrap_or_else(|p| p.into_inner());
            if !f.insert(item.id.clone()) {
                return;
            }
        }
        let me = self.clone();
        let _ = std::thread::Builder::new()
            .name("download".into())
            .spawn(move || {
                if let Err(e) = me.download_all(&item) {
                    crate::log::warn(&format!("download interrompido ({}): {e}", item.id));
                    let _ =
                        me.db
                            .push_event("download_failed", Some(&item.id), Some(&e.to_string()));
                }
                me.full
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&item.id);
            });
    }

    /// Registra uso local (base da liberação automática por tempo sem uso).
    pub fn touch(&self, id: &str) {
        let c = self.db.conn();
        if let Ok(None) = db::local_state(&c, id) {
            let _ = db::put_local_state(&c, &LocalState::new(id));
        }
        let _ = c.execute(
            "UPDATE local_state SET last_access_ms = ?2 WHERE item_id = ?1",
            params![id, crate::now_ms()],
        );
    }
}

pub fn md5_file(path: &std::path::Path) -> io::Result<String> {
    use md5::{Digest, Md5};
    use std::io::Read;
    let mut f = File::open(path)?;
    let mut h = Md5::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}
