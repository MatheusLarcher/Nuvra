//! Alterações feitas na pasta (criar, gravar, renomear, mover, apagar).
//!
//! A pasta montada só repassa para cá; toda regra mora aqui, testável sem FUSE:
//! - arquivo novo recebe um ID reservado do Drive: identidade definitiva desde a criação;
//! - gravar marca `dirty` ANTES do primeiro byte; o envio só começa com o arquivo fechado e
//!   sem gravações há `settle_ms` (arquivo estável);
//! - renomear/mover vira operação de metadados (sem reenviar conteúdo);
//! - apagar esconde o item e agenda a lixeira do Drive; nada é apagado de vez aqui;
//! - salvar "por cima" (programa grava num temporário e renomeia sobre o original) mantém o
//!   ID do original: vira nova versão, não arquivo novo;
//! - temporários de programas (`.part`, `.crdownload`, `~$…`, `.~lock…`) ficam só na máquina.

use crate::cache::{Cache, CacheError};
use crate::db::{self, Db, DbError, NewItem};
use crate::model::{DeleteState, Item, ItemKind, LocalState, Presence};
use crate::ops::{self, OpKind};
use crate::trash::Disposal;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

/// Espera antes de mandar uma exclusão para a lixeira do Drive (agrupa lotes).
pub const TRASH_GRACE_MS: i64 = 3_000;

#[derive(Debug, thiserror::Error)]
pub enum TreeError {
    #[error("não encontrado")]
    NotFound,
    #[error("já existe")]
    Exists,
    #[error("pasta não está vazia")]
    NotEmpty,
    #[error("não é pasta")]
    NotDir,
    #[error("é pasta")]
    IsDir,
    #[error("operação não permitida: {0}")]
    NotPermitted(&'static str),
    #[error("nome inválido")]
    InvalidName,
    #[error("arquivo em uso")]
    Busy,
    #[error("sem IDs reservados (conecte-se à internet para criar itens novos)")]
    NoIds,
    #[error(transparent)]
    Cache(#[from] CacheError),
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("disco: {0}")]
    Io(#[from] io::Error),
}

impl From<rusqlite::Error> for TreeError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Db(DbError::Sql(e))
    }
}

pub type Result<T> = std::result::Result<T, TreeError>;

// ------------------------------------------------------------ coordenação de uso

#[derive(Debug, Default, Clone)]
pub struct FileUse {
    /// Aberturas para escrita em andamento.
    pub writers: u32,
    /// Sobe a cada gravação/truncamento (só em memória; ao reiniciar, `dirty` no banco vale).
    pub rev: u64,
    pub last_write: Option<Instant>,
}

/// Quem está gravando o quê. Compartilhado entre a pasta montada, o envio e a liberação de
/// espaço. Ordem de travas: SEMPRE `LocalFiles` antes do banco.
#[derive(Default)]
pub struct LocalFiles {
    inner: Mutex<HashMap<String, FileUse>>,
}

impl LocalFiles {
    pub fn lock(&self) -> MutexGuard<'_, HashMap<String, FileUse>> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
    pub fn get(&self, id: &str) -> FileUse {
        self.lock().get(id).cloned().unwrap_or_default()
    }
    fn begin_write(&self, id: &str) {
        let mut g = self.lock();
        let u = g.entry(id.to_owned()).or_default();
        u.writers += 1;
        u.rev += 1;
        u.last_write = Some(Instant::now());
    }
    pub fn wrote(&self, id: &str) {
        let mut g = self.lock();
        let u = g.entry(id.to_owned()).or_default();
        u.rev += 1;
        u.last_write = Some(Instant::now());
    }
    fn end_write(&self, id: &str) {
        let mut g = self.lock();
        if let Some(u) = g.get_mut(id) {
            u.writers = u.writers.saturating_sub(1);
            u.last_write = Some(Instant::now());
        }
    }
    /// Fechado e sem gravação há `settle_ms`.
    pub fn is_stable(&self, id: &str, settle_ms: u64) -> bool {
        let u = self.get(id);
        u.writers == 0
            && u.last_write
                .is_none_or(|t| t.elapsed().as_millis() as u64 >= settle_ms)
    }
    fn rename_key(&self, from: &str, to: &str) {
        let mut g = self.lock();
        let old = g.remove(from).unwrap_or_default();
        let e = g.entry(to.to_owned()).or_default();
        e.rev = e.rev.max(old.rev) + 1;
        e.last_write = Some(Instant::now());
    }
}

// ------------------------------------------------------------ nomes

/// Temporários de programas: ficam só na máquina, nunca são enviados.
pub fn is_temp_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.ends_with(".part")
        || lower.ends_with(".crdownload")
        || lower.ends_with(".partial")
        || lower.ends_with(".kate-swp")
        || lower.ends_with(".swp")
        || name.starts_with("~$")
        || name.starts_with(".~lock.")
        || name.starts_with(".goutputstream-")
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\0')
        && name.len() <= 255
        && !name.starts_with(".nuvra-apagado-")
}

/// Nome remoto a partir do nome local (atalhos perdem o `.desktop` que só existe aqui).
fn remote_name_for(kind: ItemKind, local: &str) -> String {
    match kind {
        ItemKind::Link => local
            .strip_suffix(crate::names::LINK_EXT)
            .unwrap_or(local)
            .to_owned(),
        _ => local.to_owned(),
    }
}

/// `relatorio.pdf` → `relatorio (conflito Matheus-PC 04-12).pdf`.
pub fn conflict_name(name: &str, machine: &str, day_month: &str, n: u32) -> String {
    let tag = if n <= 1 {
        format!("conflito {machine} {day_month}")
    } else {
        format!("conflito {machine} {day_month} {n}")
    };
    match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 10 => {
            format!("{} ({tag}){}", &name[..i], &name[i..])
        }
        _ => format!("{name} ({tag})"),
    }
}

// ------------------------------------------------------------ árvore local

pub struct LocalTree {
    pub db: Arc<Db>,
    pub cache: Arc<Cache>,
    pub files: Arc<LocalFiles>,
    pub disposal: Disposal,
    /// Pasta montada (para o caminho original na lixeira do computador).
    pub mount: PathBuf,
    pub settle_ms: u64,
    id_refill: Mutex<()>,
}

/// IDs reservados de uma vez quando uma cópia grande esgota o estoque (máximo do Drive).
const ID_BURST: u32 = 1000;

impl LocalTree {
    pub fn new(
        db: Arc<Db>,
        cache: Arc<Cache>,
        files: Arc<LocalFiles>,
        disposal: Disposal,
        mount: PathBuf,
        settle_ms: u64,
    ) -> Arc<Self> {
        Arc::new(Self {
            db,
            cache,
            files,
            disposal,
            mount,
            settle_ms,
            id_refill: Mutex::new(()),
        })
    }

    fn visible(&self, parent_id: &str, name: &str) -> Result<Option<Item>> {
        Ok(self.db.lookup(parent_id, name)?)
    }

    fn folder(&self, id: &str) -> Result<Item> {
        let it = self.db.item(id)?.ok_or(TreeError::NotFound)?;
        if it.kind != ItemKind::Folder {
            return Err(TreeError::NotDir);
        }
        if self
            .db
            .local_state(id)?
            .is_some_and(|s| s.delete_state != DeleteState::None)
        {
            return Err(TreeError::NotFound);
        }
        Ok(it)
    }

    /// Libera o nome numa pasta ocupado por item oculto (apagado ou sumido da nuvem).
    fn free_name(c: &rusqlite::Connection, parent: &str, name: &str) -> Result<()> {
        if let Some(o) = db::occupant(c, parent, name)? {
            let hidden =
                db::local_state(c, &o.id)?.is_some_and(|s| s.delete_state != DeleteState::None);
            if !hidden {
                return Err(TreeError::Exists);
            }
            tombstone(c, &o)?;
        }
        Ok(())
    }

    /// Reserva mais IDs no Drive agora (sem rede: `false`, e a criação falha com
    /// `ENETUNREACH`).
    fn refill_ids_now(&self) -> bool {
        let _g = self.id_refill.lock().unwrap_or_else(|p| p.into_inner());
        if db::pool_size(&self.db.conn()).unwrap_or(0) > 0 {
            return true;
        }
        match self.cache.provider().generate_ids(ID_BURST) {
            Ok(ids) => db::add_pool_ids(&self.db.conn(), &ids).is_ok(),
            Err(e) => {
                crate::log::warn(&format!("reserva de IDs falhou: {e}"));
                false
            }
        }
    }

    fn new_item(&self, parent: &Item, name: &str, kind: ItemKind) -> Result<Item> {
        if !valid_name(name) {
            return Err(TreeError::InvalidName);
        }
        if self.visible(&parent.id, name)?.is_some() {
            return Err(TreeError::Exists);
        }
        let local_only = kind == ItemKind::File && is_temp_name(name);
        let path_for = |id: &str| self.cache.path(id);
        let attempt = || {
            self.db.tx(|tx| {
                let Some(id) = db::take_pool_id(tx)? else {
                    return Err(DbError::Corrupt("NO_IDS".into()));
                };
                Self::free_name(tx, &parent.id, name).map_err(|e| match e {
                    TreeError::Db(d) => d,
                    _ => DbError::Corrupt("EXISTS".into()),
                })?;
                if kind == ItemKind::File {
                    // O arquivo de trabalho existe antes do registro: depois de uma queda, item
                    // registrado sempre tem conteúdo (vazio) para enviar.
                    let p = path_for(&id)?;
                    OpenOptions::new()
                        .write(true)
                        .create(true)
                        .truncate(true)
                        .mode(0o600)
                        .open(&p)?
                        .sync_all()?;
                }
                let ni = NewItem {
                    id: id.clone(),
                    parent_id: Some(parent.id.clone()),
                    remote_name: name.to_owned(),
                    kind,
                    mime: if kind == ItemKind::Folder {
                        "application/vnd.google-apps.folder".into()
                    } else {
                        "application/octet-stream".into()
                    },
                    size: 0,
                    mtime_ms: crate::now_ms(),
                    md5: None,
                    version: None,
                    link_target: None,
                };
                let item = db::insert_local_item(tx, &ni, name)?;
                let mut s = LocalState::new(&id);
                s.presence = Presence::Local;
                s.created_locally = true;
                s.dirty = kind == ItemKind::File;
                s.local_only = local_only;
                db::put_local_state(tx, &s)?;
                match kind {
                    ItemKind::Folder => ops::enqueue(tx, OpKind::CreateFolder, &id, None, 0)?,
                    _ if !local_only => {
                        ops::enqueue(tx, OpKind::Upload, &id, None, self.settle_ms as i64)?
                    }
                    _ => {}
                }
                db::push_event(tx, "local_created", Some(&id), Some(name))?;
                Ok(item)
            })
        };
        let mut it = attempt();
        if matches!(&it, Err(DbError::Corrupt(m)) if m == "NO_IDS") && self.refill_ids_now() {
            // Cópia grande esgotou o estoque entre duas rodadas da fila: busca mais na hora.
            it = attempt();
        }
        match it {
            Ok(i) => Ok(i),
            Err(DbError::Corrupt(m)) if m == "NO_IDS" => {
                let _ = self.db.push_event("id_pool_empty", None, None);
                Err(TreeError::NoIds)
            }
            Err(DbError::Corrupt(m)) if m == "EXISTS" => Err(TreeError::Exists),
            Err(e) => Err(e.into()),
        }
    }

    /// Cria arquivo vazio já aberto para escrita (chamar `release_write` ao fechar).
    pub fn create_file(&self, parent_id: &str, name: &str) -> Result<Item> {
        let parent = self.folder(parent_id)?;
        let it = self.new_item(&parent, name, ItemKind::File)?;
        self.files.begin_write(&it.id);
        Ok(it)
    }

    pub fn mkdir(&self, parent_id: &str, name: &str) -> Result<Item> {
        let parent = self.folder(parent_id)?;
        self.new_item(&parent, name, ItemKind::Folder)
    }

    /// Abre para escrita. Arquivo só na nuvem é baixado inteiro antes (salvo se `truncate`).
    pub fn open_write(&self, id: &str, truncate: bool) -> Result<Item> {
        let it = self.db.item(id)?.ok_or(TreeError::NotFound)?;
        match it.kind {
            ItemKind::Folder => return Err(TreeError::IsDir),
            ItemKind::Link => return Err(TreeError::NotPermitted("atalho do Google")),
            ItemKind::File => {}
        }
        if !truncate && !self.cache.is_local(&it) {
            self.cache.download_all(&it)?;
        }
        // Escritor registrado antes de marcar `dirty`: o envio nunca dá como "limpo" um
        // arquivo com gravação começando (ver `sync::commit_upload`).
        self.files.begin_write(id);
        let r = self.mark_dirty(&it, truncate);
        if r.is_err() {
            self.files.end_write(id);
        }
        r?;
        Ok(it)
    }

    fn mark_dirty(&self, it: &Item, truncate: bool) -> Result<()> {
        let path = self.cache.path(&it.id)?;
        let f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)?;
        if truncate {
            f.set_len(0)?;
            f.sync_all()?;
        }
        self.db.tx(|tx| {
            let mut s = db::local_state(tx, &it.id)?.unwrap_or_else(|| LocalState::new(&it.id));
            if !s.dirty {
                // Base para detectar conflito: a versão da nuvem que esta edição partiu.
                s.confirmed_md5 = it.md5.clone();
                s.dirty = true;
            }
            s.presence = Presence::Local;
            s.error = None;
            db::put_local_state(tx, &s)?;
            tx.execute("DELETE FROM cache_chunks WHERE item_id = ?1", [&it.id])?;
            if !s.local_only {
                ops::enqueue(tx, OpKind::Upload, &it.id, None, self.settle_ms as i64)?;
            }
            Ok(())
        })?;
        Ok(())
    }

    /// Grava no arquivo de trabalho (fora da pasta montada).
    pub fn write(&self, id: &str, offset: u64, data: &[u8]) -> Result<usize> {
        let f = OpenOptions::new().write(true).open(self.cache.path(id)?)?;
        f.write_all_at(data, offset)?;
        self.files.wrote(id);
        Ok(data.len())
    }

    /// Muda o tamanho (setattr). Sem abertura: abre, ajusta e fecha.
    pub fn truncate(&self, id: &str, size: u64) -> Result<()> {
        self.open_write(id, size == 0)?;
        let r = OpenOptions::new()
            .write(true)
            .open(self.cache.path(id)?)
            .and_then(|f| f.set_len(size));
        self.files.wrote(id);
        self.release_write(id)?;
        r?;
        Ok(())
    }

    pub fn fsync(&self, id: &str) -> Result<()> {
        let f = OpenOptions::new().write(true).open(self.cache.path(id)?)?;
        f.sync_all()?;
        Ok(())
    }

    /// Fechou a escrita: sincroniza no disco e reagenda o envio para quando estabilizar.
    pub fn release_write(&self, id: &str) -> Result<()> {
        let path = self.cache.path(id)?;
        let res = OpenOptions::new().write(true).open(&path).and_then(|f| {
            f.sync_all()?;
            f.metadata()
        });
        self.files.end_write(id);
        let md = res?;
        let mtime = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or_else(crate::now_ms);
        self.db.tx(|tx| {
            tx.execute(
                "UPDATE items SET size = ?2, mtime_ms = ?3 WHERE id = ?1",
                rusqlite::params![id, md.len() as i64, mtime],
            )?;
            let local_only = db::local_state(tx, id)?.is_some_and(|s| s.local_only);
            if !local_only && db::item(tx, id)?.is_some() {
                ops::enqueue(tx, OpKind::Upload, id, None, self.settle_ms as i64)?;
            }
            Ok(())
        })?;
        Ok(())
    }

    /// Caminho que o item teria na pasta montada.
    pub fn mount_path(&self, id: &str) -> PathBuf {
        let mut p = self.mount.clone();
        if let Ok(Some(parts)) = crate::index::local_path(&self.db, id) {
            for x in parts {
                p.push(x);
            }
        }
        p
    }

    /// Apaga um arquivo (`folder = false`) ou pasta vazia (`folder = true`).
    pub fn remove(&self, parent_id: &str, name: &str, folder: bool) -> Result<()> {
        let it = self.visible(parent_id, name)?.ok_or(TreeError::NotFound)?;
        match (folder, it.kind == ItemKind::Folder) {
            (true, false) => return Err(TreeError::NotDir),
            (false, true) => return Err(TreeError::IsDir),
            _ => {}
        }
        if folder && db::visible_children_count(&self.db.conn(), &it.id)? > 0 {
            return Err(TreeError::NotEmpty);
        }
        self.remove_item(&it)
    }

    fn remove_item(&self, it: &Item) -> Result<()> {
        let files = self.files.lock();
        if files.get(&it.id).is_some_and(|u| u.writers > 0) {
            return Err(TreeError::Busy);
        }
        let ls = self.db.local_state(&it.id)?;
        if !it.remote {
            // Nunca chegou à nuvem: não há lixeira do Drive. A cópia vai para a lixeira do
            // computador (temporários de programas são descartados direto).
            if it.kind == ItemKind::File {
                let path = self.cache.path(&it.id)?;
                if path.exists() {
                    if ls.as_ref().is_some_and(|s| s.local_only) {
                        std::fs::remove_file(&path)?;
                    } else {
                        let original = self.mount_path(&it.id);
                        self.disposal.to_trash(&path, &original)?;
                    }
                }
            }
            self.db.tx(|tx| {
                db::delete_item_rows(tx, &it.id)?;
                db::push_event(tx, "local_removed", Some(&it.id), Some(&it.local_name))?;
                Ok(())
            })?;
            drop(files);
            return Ok(());
        }
        let original_path = self.mount_path(&it.id);
        self.db.tx(|tx| {
            let payload = serde_json::json!({
                "name": it.local_name,
                "parent": it.parent_id,
                "path": original_path,
            });
            tombstone(tx, it)?;
            let mut s = db::local_state(tx, &it.id)?.unwrap_or_else(|| LocalState::new(&it.id));
            s.delete_state = DeleteState::LocalPending;
            db::put_local_state(tx, &s)?;
            ops::cancel(tx, OpKind::Upload, &it.id)?;
            ops::cancel(tx, OpKind::Move, &it.id)?;
            ops::enqueue(tx, OpKind::Trash, &it.id, Some(&payload), TRASH_GRACE_MS)?;
            db::push_event(tx, "trash_queued", Some(&it.id), Some(&it.local_name))?;
            Ok(())
        })?;
        drop(files);
        Ok(())
    }

    /// `rename(2)` dentro da pasta. `noreplace` = `RENAME_NOREPLACE`.
    pub fn rename(
        &self,
        parent_id: &str,
        name: &str,
        new_parent_id: &str,
        new_name: &str,
        noreplace: bool,
    ) -> Result<()> {
        let src = self.visible(parent_id, name)?.ok_or(TreeError::NotFound)?;
        let dest_parent = self.folder(new_parent_id)?;
        if !valid_name(new_name) {
            return Err(TreeError::InvalidName);
        }
        if src.kind == ItemKind::Folder && self.is_ancestor(&src.id, &dest_parent.id)? {
            return Err(TreeError::NotPermitted("pasta para dentro dela mesma"));
        }
        if let Some(dst) = self.visible(&dest_parent.id, new_name)? {
            if dst.id == src.id {
                return Ok(());
            }
            if noreplace {
                return Err(TreeError::Exists);
            }
            match (src.kind == ItemKind::Folder, dst.kind == ItemKind::Folder) {
                (true, false) => return Err(TreeError::NotDir),
                (false, true) => return Err(TreeError::IsDir),
                (true, true) => {
                    if db::visible_children_count(&self.db.conn(), &dst.id)? > 0 {
                        return Err(TreeError::NotEmpty);
                    }
                    self.remove_item(&dst)?;
                }
                (false, false) => {
                    if !src.remote && src.kind == ItemKind::File && dst.kind == ItemKind::File {
                        // Salvar por cima: o original continua sendo o mesmo arquivo na nuvem.
                        return self.replace_content(&src, &dst);
                    }
                    self.remove_item(&dst)?;
                }
            }
        }
        self.move_item(&src, &dest_parent.id, new_name)
    }

    fn is_ancestor(&self, folder: &str, of: &str) -> Result<bool> {
        let mut cur = Some(of.to_owned());
        for _ in 0..4096 {
            let Some(c) = cur else { return Ok(false) };
            if c == folder {
                return Ok(true);
            }
            cur = self.db.item(&c)?.and_then(|i| i.parent_id);
        }
        Ok(false)
    }

    fn move_item(&self, it: &Item, new_parent: &str, new_name: &str) -> Result<()> {
        let _files = self.files.lock();
        self.db.tx(|tx| {
            Self::free_name(tx, new_parent, new_name).map_err(|e| match e {
                TreeError::Db(d) => d,
                _ => DbError::Corrupt("EXISTS".into()),
            })?;
            let remote_name = remote_name_for(it.kind, new_name);
            tx.execute(
                "UPDATE items SET parent_id = ?2, local_name = ?3, remote_name = ?4 WHERE id = ?1",
                rusqlite::params![it.id, new_parent, new_name, remote_name],
            )?;
            let mut s = db::local_state(tx, &it.id)?;
            if it.remote {
                ops::enqueue(tx, OpKind::Move, &it.id, None, 0)?;
            } else if let Some(s) = s.as_mut() {
                // Temporário renomeado para nome normal (download do navegador terminou):
                // passa a ser enviado.
                if s.local_only && !is_temp_name(new_name) {
                    s.local_only = false;
                    db::put_local_state(tx, s)?;
                    ops::enqueue(tx, OpKind::Upload, &it.id, None, self.settle_ms as i64)?;
                }
            }
            db::push_event(tx, "local_moved", Some(&it.id), Some(new_name))?;
            Ok(())
        })?;
        Ok(())
    }

    /// `src` (novo, só local) substitui o conteúdo de `dst`, que mantém o ID.
    fn replace_content(&self, src: &Item, dst: &Item) -> Result<()> {
        let files = self.files.lock();
        if files.get(&src.id).is_some_and(|u| u.writers > 0)
            || files.get(&dst.id).is_some_and(|u| u.writers > 0)
        {
            return Err(TreeError::Busy);
        }
        let from = self.cache.path(&src.id)?;
        let to = self.cache.path(&dst.id)?;
        // Cópia limpa anterior do destino vai para a lixeira do computador? Não: a versão
        // anterior continua na nuvem (histórico de versões do Drive) e o cache é só cópia.
        std::fs::rename(&from, &to)?;
        if let Some(d) = to.parent() {
            if let Ok(f) = std::fs::File::open(d) {
                let _ = f.sync_all();
            }
        }
        let md = std::fs::metadata(&to)?;
        let dst_local_only = is_temp_name(&dst.local_name) && !dst.remote;
        let r = self.db.tx(|tx| {
            let mut s = db::local_state(tx, &dst.id)?.unwrap_or_else(|| LocalState::new(&dst.id));
            if !s.dirty {
                s.confirmed_md5 = dst.md5.clone();
                s.dirty = true;
            }
            s.presence = Presence::Local;
            s.local_only = dst_local_only;
            s.error = None;
            db::put_local_state(tx, &s)?;
            tx.execute("DELETE FROM cache_chunks WHERE item_id = ?1", [&dst.id])?;
            tx.execute(
                "UPDATE items SET size = ?2, mtime_ms = ?3 WHERE id = ?1",
                rusqlite::params![dst.id, md.len() as i64, crate::now_ms()],
            )?;
            db::delete_item_rows(tx, &src.id)?;
            if !dst_local_only {
                ops::enqueue(tx, OpKind::Upload, &dst.id, None, self.settle_ms as i64)?;
            }
            db::push_event(tx, "local_replaced", Some(&dst.id), Some(&dst.local_name))?;
            Ok(())
        });
        drop(files);
        self.files.rename_key(&src.id, &dst.id);
        Ok(r?)
    }
}

/// Esconde o item da pasta liberando o nome (`.nuvra-apagado-<inode>`).
fn tombstone(c: &rusqlite::Connection, it: &Item) -> std::result::Result<(), DbError> {
    let name = format!(".nuvra-apagado-{}", it.ino);
    if it.local_name != name {
        c.execute(
            "UPDATE items SET local_name = ?2 WHERE id = ?1",
            rusqlite::params![it.id, name],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_and_conflict_names() {
        for n in [
            "a.part",
            "x.crdownload",
            "~$relatorio.docx",
            ".~lock.planilha.ods#",
        ] {
            assert!(is_temp_name(n), "{n}");
        }
        assert!(!is_temp_name("parte.pdf"));
        assert_eq!(
            conflict_name("rel.pdf", "Matheus-PC", "04-12", 1),
            "rel (conflito Matheus-PC 04-12).pdf"
        );
        assert_eq!(
            conflict_name("Notas", "PC", "04-12", 2),
            "Notas (conflito PC 04-12 2)"
        );
        assert!(!valid_name(".nuvra-apagado-12"));
    }
}
