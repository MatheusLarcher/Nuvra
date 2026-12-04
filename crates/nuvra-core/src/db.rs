//! Estado durável em SQLite (WAL, `synchronous=FULL`).
//!
//! Migrações sobem `user_version`. Antes de migrar um banco que já tem dados, é feita uma
//! cópia de segurança com `VACUUM INTO` ao lado do arquivo. Banco de versão mais nova que
//! este binário é recusado (nunca rebaixar esquema).

use crate::model::*;
use crate::names;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

pub type Result<T> = std::result::Result<T, DbError>;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("banco de dados: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error(
        "banco criado por uma versão mais nova do Nuvra (esquema {found}, este binário conhece até {known})"
    )]
    TooNew { found: i64, known: i64 },
    #[error("valor inválido no banco: {0}")]
    Corrupt(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

/// Migrações em ordem. A posição + 1 é a versão.
pub const MIGRATIONS: &[&str] = &[MIGRATION_1, MIGRATION_2, MIGRATION_3];

const MIGRATION_1: &str = r#"
CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- Índice da nuvem. id = ID do Drive (identidade); nomes nunca são identidade.
CREATE TABLE items (
    id          TEXT PRIMARY KEY,
    parent_id   TEXT,
    remote_name TEXT NOT NULL,
    local_name  TEXT NOT NULL,
    kind        TEXT NOT NULL CHECK (kind IN ('folder','file','link')),
    mime        TEXT NOT NULL,
    size        INTEGER NOT NULL DEFAULT 0,
    mtime_ms    INTEGER NOT NULL DEFAULT 0,
    md5         TEXT,
    version     INTEGER,
    link_target TEXT,
    ino         INTEGER NOT NULL UNIQUE,
    UNIQUE (parent_id, local_name)
);
CREATE INDEX items_parent ON items(parent_id);

-- Estado local por item. Sem linha = só na nuvem, sem escolha, sem alteração.
CREATE TABLE local_state (
    item_id          TEXT PRIMARY KEY,
    presence         TEXT NOT NULL DEFAULT 'cloud' CHECK (presence IN ('cloud','partial','local')),
    pin              TEXT NOT NULL DEFAULT 'none'  CHECK (pin IN ('none','keep','cloud_only')),
    created_locally  INTEGER NOT NULL DEFAULT 0,
    dirty            INTEGER NOT NULL DEFAULT 0,
    confirmed_md5    TEXT,
    confirmed_at_ms  INTEGER,
    delete_state     TEXT NOT NULL DEFAULT 'none' CHECK (delete_state IN ('none','local_pending','remote_gone')),
    last_access_ms   INTEGER,
    error            TEXT,
    -- versão da nuvem a que as partes em cache pertencem
    cache_md5        TEXT,
    cache_version    INTEGER,
    cache_size       INTEGER
);

-- Partes do conteúdo já gravadas e sincronizadas em disco.
CREATE TABLE cache_chunks (
    item_id TEXT NOT NULL,
    idx     INTEGER NOT NULL,
    PRIMARY KEY (item_id, idx)
) WITHOUT ROWID;

-- Fonte de eventos para app e plugin.
CREATE TABLE events (
    seq     INTEGER PRIMARY KEY AUTOINCREMENT,
    ts_ms   INTEGER NOT NULL,
    kind    TEXT NOT NULL,
    item_id TEXT,
    detail  TEXT
);

-- Carga inicial em andamento: só substitui o índice quando a listagem termina inteira.
CREATE TABLE listing_staging (
    id   TEXT PRIMARY KEY,
    json TEXT NOT NULL
);
"#;

/// Envio: fila durável, itens que ainda só existem na máquina, estoque de IDs do Drive.
const MIGRATION_2: &str = r#"
-- 0 = criado nesta máquina e ainda não existe na nuvem (nunca tratado como "sumiu da nuvem").
ALTER TABLE items ADD COLUMN remote INTEGER NOT NULL DEFAULT 1;
-- Nome de arquivo temporário de programa: fica só na máquina, nunca é enviado.
ALTER TABLE local_state ADD COLUMN local_only INTEGER NOT NULL DEFAULT 0;
-- Tamanho e data da cópia local no momento do envio conferido.
ALTER TABLE local_state ADD COLUMN confirmed_size INTEGER;
ALTER TABLE local_state ADD COLUMN confirmed_mtime_ms INTEGER;

-- Fila de operações remotas. Gravada ANTES de qualquer efeito na nuvem.
CREATE TABLE ops (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    kind        TEXT NOT NULL CHECK (kind IN ('create_folder','upload','move','trash')),
    item_id     TEXT NOT NULL,
    state       TEXT NOT NULL DEFAULT 'queued'
                CHECK (state IN ('queued','awaiting_confirmation','failed')),
    attempts    INTEGER NOT NULL DEFAULT 0,
    next_try_ms INTEGER NOT NULL DEFAULT 0,
    created_ms  INTEGER NOT NULL,
    last_error  TEXT,
    payload     TEXT NOT NULL DEFAULT '{}',
    UNIQUE (kind, item_id)
);
CREATE INDEX ops_item ON ops(item_id);

-- IDs gerados pelo Drive para itens criados aqui: identidade definitiva desde a criação,
-- e repetir a criação depois de uma queda não duplica o arquivo.
CREATE TABLE id_pool (
    id         TEXT PRIMARY KEY,
    created_ms INTEGER NOT NULL
);
"#;

/// Pastas fora do backup: aviso e escolha do usuário por pasta (identidade = ID do item).
const MIGRATION_3: &str = r#"
CREATE TABLE folder_policy (
    item_id    TEXT PRIMARY KEY,
    -- pending = fora do backup, esperando a escolha; keep_out / send = escolha do usuário.
    decision   TEXT NOT NULL CHECK (decision IN ('pending','keep_out','send')),
    reason     TEXT NOT NULL CHECK (reason IN ('count','name')),
    files      INTEGER NOT NULL DEFAULT 0,
    updated_ms INTEGER NOT NULL
);
"#;

pub struct Db {
    conn: Mutex<Connection>,
    path: PathBuf,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with(path, MIGRATIONS)
    }

    pub fn open_with(path: &Path, migrations: &[&str]) -> Result<Self> {
        let existed = path.exists();
        let mut conn = Connection::open(path)?;
        if !existed {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        migrate(&mut conn, path, migrations)?;
        Ok(Self {
            conn: Mutex::new(conn),
            path: path.to_owned(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Executa `f` numa transação; desfaz tudo se `f` falhar.
    pub fn tx<T>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let mut c = self.conn();
        let tx = c.transaction()?;
        let v = f(&tx)?;
        tx.commit()?;
        Ok(v)
    }

    /// Força o checkpoint do WAL (encerramento limpo).
    pub fn checkpoint(&self) -> Result<()> {
        self.conn()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    // ---- meta ----

    pub fn meta_get(&self, key: &str) -> Result<Option<String>> {
        meta_get(&self.conn(), key)
    }
    pub fn meta_set(&self, key: &str, value: &str) -> Result<()> {
        meta_set(&self.conn(), key, value)
    }

    // ---- itens ----

    pub fn item(&self, id: &str) -> Result<Option<Item>> {
        item(&self.conn(), id)
    }

    pub fn item_by_ino(&self, ino: u64) -> Result<Option<Item>> {
        let c = self.conn();
        let mut st = c.prepare_cached(&format!("SELECT {ITEM_COLS} FROM items WHERE ino = ?1"))?;
        Ok(st.query_row([ino as i64], row_item).optional()?)
    }

    /// Filho visível pelo nome local.
    pub fn lookup(&self, parent_id: &str, local_name: &str) -> Result<Option<Item>> {
        let c = self.conn();
        let mut st = c.prepare_cached(&format!(
            "SELECT {ITEM_COLS} FROM items i WHERE parent_id = ?1 AND local_name = ?2 AND {VISIBLE}"
        ))?;
        Ok(st
            .query_row(params![parent_id, local_name], row_item)
            .optional()?)
    }

    /// Filhos visíveis, em ordem estável (inode).
    pub fn children(&self, parent_id: &str) -> Result<Vec<Item>> {
        let c = self.conn();
        let mut st = c.prepare_cached(&format!(
            "SELECT {ITEM_COLS} FROM items i WHERE parent_id = ?1 AND {VISIBLE} ORDER BY ino"
        ))?;
        let rows = st.query_map([parent_id], row_item)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn item_count(&self) -> Result<u64> {
        let n: i64 = self
            .conn()
            .query_row("SELECT count(*) FROM items", [], |r| r.get(0))?;
        Ok(n as u64)
    }

    // ---- estado local ----

    pub fn local_state(&self, id: &str) -> Result<Option<LocalState>> {
        local_state(&self.conn(), id)
    }

    pub fn put_local_state(&self, s: &LocalState) -> Result<()> {
        put_local_state(&self.conn(), s)
    }

    // ---- eventos ----

    pub fn push_event(
        &self,
        kind: &str,
        item_id: Option<&str>,
        detail: Option<&str>,
    ) -> Result<i64> {
        push_event(&self.conn(), kind, item_id, detail)
    }

    pub fn events_since(&self, seq: i64, limit: u32) -> Result<Vec<Event>> {
        let c = self.conn();
        let mut st = c.prepare_cached(
            "SELECT seq, ts_ms, kind, item_id, detail FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        )?;
        let rows = st.query_map(params![seq, limit], |r| {
            Ok(Event {
                seq: r.get(0)?,
                ts_ms: r.get(1)?,
                kind: r.get(2)?,
                item_id: r.get(3)?,
                detail: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct Event {
    pub seq: i64,
    pub ts_ms: i64,
    pub kind: String,
    pub item_id: Option<String>,
    pub detail: Option<String>,
}

/// Item oculto da pasta quando sumiu da nuvem ou foi apagado aqui e espera a lixeira do
/// Drive (o estado local fica guardado).
const VISIBLE: &str =
    "NOT EXISTS (SELECT 1 FROM local_state s WHERE s.item_id = i.id AND s.delete_state <> 'none')";

pub const ITEM_COLS: &str = "id, parent_id, remote_name, local_name, kind, mime, size, mtime_ms, md5, version, link_target, ino, remote";

pub fn row_item(r: &rusqlite::Row<'_>) -> rusqlite::Result<Item> {
    let kind: String = r.get(4)?;
    Ok(Item {
        id: r.get(0)?,
        parent_id: r.get(1)?,
        remote_name: r.get(2)?,
        local_name: r.get(3)?,
        kind: ItemKind::parse(&kind).ok_or_else(|| bad_value(4, &kind))?,
        mime: r.get(5)?,
        size: r.get::<_, i64>(6)?.max(0) as u64,
        mtime_ms: r.get(7)?,
        md5: r.get(8)?,
        version: r.get(9)?,
        link_target: r.get(10)?,
        ino: r.get::<_, i64>(11)? as u64,
        remote: r.get(12)?,
    })
}

fn bad_value(col: usize, v: &str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        col,
        rusqlite::types::Type::Text,
        format!("valor desconhecido: {v}").into(),
    )
}

pub fn item(c: &Connection, id: &str) -> Result<Option<Item>> {
    let mut st = c.prepare_cached(&format!("SELECT {ITEM_COLS} FROM items WHERE id = ?1"))?;
    Ok(st.query_row([id], row_item).optional()?)
}

pub fn meta_get(c: &Connection, key: &str) -> Result<Option<String>> {
    Ok(
        c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?,
    )
}

pub fn meta_set(c: &Connection, key: &str, value: &str) -> Result<()> {
    c.execute(
        "INSERT INTO meta(key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn meta_del(c: &Connection, key: &str) -> Result<()> {
    c.execute("DELETE FROM meta WHERE key = ?1", [key])?;
    Ok(())
}

/// Próximo inode livre (nunca reutilizado). O 1 é a raiz da montagem.
pub fn next_ino(c: &Connection) -> Result<u64> {
    let cur: u64 = meta_get(c, "next_ino")?
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    meta_set(c, "next_ino", &(cur + 1).to_string())?;
    Ok(cur)
}

pub fn local_state(c: &Connection, id: &str) -> Result<Option<LocalState>> {
    let mut st = c.prepare_cached(
        "SELECT item_id, presence, pin, created_locally, dirty, confirmed_md5, confirmed_at_ms,
                delete_state, last_access_ms, error, local_only, confirmed_size, confirmed_mtime_ms
         FROM local_state WHERE item_id = ?1",
    )?;
    let row = st
        .query_row([id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, bool>(3)?,
                r.get::<_, bool>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<i64>>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, Option<i64>>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, bool>(10)?,
                r.get::<_, Option<i64>>(11)?,
                r.get::<_, Option<i64>>(12)?,
            ))
        })
        .optional()?;
    let Some((item_id, pres, pin, cl, dirty, cmd5, cat, del, la, err, lo, csz, cmt)) = row else {
        return Ok(None);
    };
    Ok(Some(LocalState {
        item_id,
        presence: Presence::parse(&pres).ok_or_else(|| DbError::Corrupt(pres.clone()))?,
        pin: Pin::parse(&pin).ok_or_else(|| DbError::Corrupt(pin.clone()))?,
        created_locally: cl,
        dirty,
        confirmed_md5: cmd5,
        confirmed_at_ms: cat,
        delete_state: DeleteState::parse(&del).ok_or_else(|| DbError::Corrupt(del.clone()))?,
        last_access_ms: la,
        error: err,
        local_only: lo,
        confirmed_size: csz.map(|v| v.max(0) as u64),
        confirmed_mtime_ms: cmt,
    }))
}

pub fn put_local_state(c: &Connection, s: &LocalState) -> Result<()> {
    c.execute(
        "INSERT INTO local_state (item_id, presence, pin, created_locally, dirty, confirmed_md5,
             confirmed_at_ms, delete_state, last_access_ms, error, local_only, confirmed_size,
             confirmed_mtime_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(item_id) DO UPDATE SET presence = excluded.presence, pin = excluded.pin,
             created_locally = excluded.created_locally, dirty = excluded.dirty,
             confirmed_md5 = excluded.confirmed_md5, confirmed_at_ms = excluded.confirmed_at_ms,
             delete_state = excluded.delete_state, last_access_ms = excluded.last_access_ms,
             error = excluded.error, local_only = excluded.local_only,
             confirmed_size = excluded.confirmed_size, confirmed_mtime_ms = excluded.confirmed_mtime_ms",
        params![
            s.item_id,
            s.presence.as_str(),
            s.pin.as_str(),
            s.created_locally,
            s.dirty,
            s.confirmed_md5,
            s.confirmed_at_ms,
            s.delete_state.as_str(),
            s.last_access_ms,
            s.error,
            s.local_only,
            s.confirmed_size.map(|v| v as i64),
            s.confirmed_mtime_ms,
        ],
    )?;
    Ok(())
}

pub fn push_event(
    c: &Connection,
    kind: &str,
    item_id: Option<&str>,
    detail: Option<&str>,
) -> Result<i64> {
    c.execute(
        "INSERT INTO events (ts_ms, kind, item_id, detail) VALUES (?1, ?2, ?3, ?4)",
        params![crate::now_ms(), kind, item_id, detail],
    )?;
    let seq = c.last_insert_rowid();
    // Histórico do app: pelo menos 30 dias, com teto de linhas para não crescer sem fim.
    if seq % 500 == 0 {
        crate::history::prune(c, crate::now_ms(), 200_000)?;
    }
    Ok(seq)
}

/// Grava (insere ou atualiza) um item resolvendo o nome local único na pasta.
/// O nome local de um item existente só muda se o nome remoto ou a pasta mudarem.
pub fn upsert_item(c: &Connection, it: &NewItem) -> Result<Item> {
    let existing = item(c, &it.id)?;
    let desired = names::local_base(&it.remote_name, it.kind);
    let local_name = match &existing {
        Some(e) if e.parent_id == it.parent_id && e.remote_name == it.remote_name => {
            e.local_name.clone()
        }
        _ => unique_name(c, it.parent_id.as_deref(), &it.id, &desired)?,
    };
    let ino = match &existing {
        Some(e) => e.ino,
        None if it.parent_id.is_none() => 1,
        None => next_ino(c)?,
    };
    c.execute(
        "INSERT INTO items (id, parent_id, remote_name, local_name, kind, mime, size, mtime_ms, md5,
             version, link_target, ino)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(id) DO UPDATE SET parent_id = excluded.parent_id, remote_name = excluded.remote_name,
             local_name = excluded.local_name, kind = excluded.kind, mime = excluded.mime,
             size = excluded.size, mtime_ms = excluded.mtime_ms, md5 = excluded.md5,
             version = excluded.version, link_target = excluded.link_target, remote = 1",
        params![
            it.id,
            it.parent_id,
            it.remote_name,
            local_name,
            it.kind.as_str(),
            it.mime,
            it.size as i64,
            it.mtime_ms,
            it.md5,
            it.version,
            it.link_target,
            ino as i64,
        ],
    )?;
    Ok(item(c, &it.id)?.expect("item recém-gravado"))
}

/// Grava um item criado nesta máquina (`remote = 0`) com o nome local exato pedido.
/// O chamador já conferiu que o nome está livre na pasta.
pub fn insert_local_item(c: &Connection, it: &NewItem, local_name: &str) -> Result<Item> {
    let ino = next_ino(c)?;
    c.execute(
        "INSERT INTO items (id, parent_id, remote_name, local_name, kind, mime, size, mtime_ms, md5,
             version, link_target, ino, remote)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, NULL, NULL, ?9, 0)",
        params![
            it.id,
            it.parent_id,
            it.remote_name,
            local_name,
            it.kind.as_str(),
            it.mime,
            it.size as i64,
            it.mtime_ms,
            ino as i64,
        ],
    )?;
    Ok(item(c, &it.id)?.expect("item recém-gravado"))
}

/// Item (visível ou não) que ocupa `local_name` na pasta.
pub fn occupant(c: &Connection, parent: &str, local_name: &str) -> Result<Option<Item>> {
    let mut st = c.prepare_cached(&format!(
        "SELECT {ITEM_COLS} FROM items WHERE parent_id = ?1 AND local_name = ?2"
    ))?;
    Ok(st
        .query_row(params![parent, local_name], row_item)
        .optional()?)
}

/// Todos os filhos (inclusive ocultos).
pub fn all_children(c: &Connection, parent: &str) -> Result<Vec<Item>> {
    let mut st = c.prepare_cached(&format!(
        "SELECT {ITEM_COLS} FROM items WHERE parent_id = ?1 ORDER BY ino"
    ))?;
    let rows = st.query_map([parent], row_item)?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

pub fn visible_children_count(c: &Connection, parent: &str) -> Result<u64> {
    let n: i64 = c.query_row(
        &format!("SELECT count(*) FROM items i WHERE parent_id = ?1 AND {VISIBLE}"),
        [parent],
        |r| r.get(0),
    )?;
    Ok(n as u64)
}

/// Remove o item e o estado local (não mexe em arquivos do cache).
pub fn delete_item_rows(c: &Connection, id: &str) -> Result<()> {
    c.execute("DELETE FROM items WHERE id = ?1", [id])?;
    c.execute("DELETE FROM local_state WHERE item_id = ?1", [id])?;
    c.execute("DELETE FROM cache_chunks WHERE item_id = ?1", [id])?;
    c.execute("DELETE FROM ops WHERE item_id = ?1", [id])?;
    Ok(())
}

/// Tira um ID reservado do estoque (IDs com mais de 7 dias são descartados).
pub fn take_pool_id(c: &Connection) -> Result<Option<String>> {
    let old = crate::now_ms() - 7 * 86_400_000;
    c.execute("DELETE FROM id_pool WHERE created_ms < ?1", [old])?;
    let id: Option<String> = c
        .query_row(
            "SELECT id FROM id_pool ORDER BY created_ms LIMIT 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = &id {
        c.execute("DELETE FROM id_pool WHERE id = ?1", [id])?;
    }
    Ok(id)
}

pub fn pool_size(c: &Connection) -> Result<u64> {
    let old = crate::now_ms() - 7 * 86_400_000;
    let n: i64 = c.query_row(
        "SELECT count(*) FROM id_pool WHERE created_ms >= ?1",
        [old],
        |r| r.get(0),
    )?;
    Ok(n as u64)
}

pub fn add_pool_ids(c: &Connection, ids: &[String]) -> Result<()> {
    let now = crate::now_ms();
    for id in ids {
        c.execute(
            "INSERT OR IGNORE INTO id_pool (id, created_ms) VALUES (?1, ?2)",
            params![id, now],
        )?;
    }
    Ok(())
}

fn unique_name(c: &Connection, parent: Option<&str>, id: &str, base: &str) -> Result<String> {
    let taken = |name: &str| -> Result<bool> {
        let n: i64 = c.query_row(
            "SELECT count(*) FROM items WHERE parent_id IS ?1 AND local_name = ?2 AND id <> ?3",
            params![parent, name, id],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    };
    if !taken(base)? {
        return Ok(base.to_owned());
    }
    for n in 2.. {
        let cand = names::with_suffix(base, n);
        if !taken(&cand)? {
            return Ok(cand);
        }
    }
    unreachable!()
}

/// Dados de um item vindos da nuvem, antes de receber nome local e inode.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NewItem {
    pub id: String,
    pub parent_id: Option<String>,
    pub remote_name: String,
    pub kind: ItemKind,
    pub mime: String,
    pub size: u64,
    pub mtime_ms: i64,
    pub md5: Option<String>,
    pub version: Option<i64>,
    pub link_target: Option<String>,
}

/// Aplica as migrações pendentes. Cópia de segurança antes de migrar banco com dados.
pub fn migrate(conn: &mut Connection, path: &Path, migrations: &[&str]) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    let known = migrations.len() as i64;
    if version > known {
        return Err(DbError::TooNew {
            found: version,
            known,
        });
    }
    if version == known {
        return Ok(());
    }
    if version > 0 {
        let backup = backup_path(path, version);
        conn.execute("VACUUM INTO ?1", [backup.to_string_lossy()])?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&backup, std::fs::Permissions::from_mode(0o600))?;
        crate::log::info(&format!(
            "cópia de segurança antes de migrar o esquema {version}: {}",
            backup.display()
        ));
    }
    for (i, sql) in migrations.iter().enumerate().skip(version as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}

fn backup_path(path: &Path, version: i64) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state.db");
    path.with_file_name(format!("{name}.bak-v{version}-{}", crate::now_ms()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_item(id: &str, parent: Option<&str>, name: &str, kind: ItemKind) -> NewItem {
        NewItem {
            id: id.into(),
            parent_id: parent.map(Into::into),
            remote_name: name.into(),
            kind,
            mime: "text/plain".into(),
            size: 3,
            mtime_ms: 1,
            md5: None,
            version: Some(1),
            link_target: None,
        }
    }

    #[test]
    fn state_survives_reopen() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("state.db");
        {
            let db = Db::open(&p).unwrap();
            db.tx(|tx| {
                upsert_item(tx, &new_item("root", None, "Meu Drive", ItemKind::Folder))?;
                upsert_item(tx, &new_item("a", Some("root"), "a.txt", ItemKind::File))?;
                Ok(())
            })
            .unwrap();
            let mut s = LocalState::new("a");
            s.pin = Pin::Keep;
            s.presence = Presence::Local;
            s.dirty = true;
            s.created_locally = true;
            s.confirmed_md5 = Some("abc".into());
            s.delete_state = DeleteState::LocalPending;
            db.put_local_state(&s).unwrap();
            db.meta_set("changes_cursor", "42").unwrap();
            db.push_event("teste", Some("a"), None).unwrap();
        }
        let db = Db::open(&p).unwrap();
        assert_eq!(
            db.meta_get("changes_cursor").unwrap().as_deref(),
            Some("42")
        );
        let s = db.local_state("a").unwrap().unwrap();
        assert_eq!(
            (s.pin, s.presence, s.dirty, s.created_locally),
            (Pin::Keep, Presence::Local, true, true)
        );
        assert_eq!(s.delete_state, DeleteState::LocalPending);
        assert_eq!(db.item("root").unwrap().unwrap().ino, 1);
        assert_eq!(db.events_since(0, 10).unwrap().len(), 1);
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn migration_backs_up_and_refuses_newer_schema() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("state.db");
        {
            let db = Db::open(&p).unwrap();
            db.meta_set("k", "v").unwrap();
        }
        let mut v2: Vec<&str> = MIGRATIONS.to_vec();
        v2.push("ALTER TABLE meta ADD COLUMN extra TEXT;");
        let known = MIGRATIONS.len() as i64;
        {
            let db = Db::open_with(&p, &v2).unwrap();
            assert_eq!(db.meta_get("k").unwrap().as_deref(), Some("v"));
        }
        let backups: Vec<_> = std::fs::read_dir(t.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(&format!("state.db.bak-v{known}-"))
            })
            .collect();
        assert_eq!(backups.len(), 1);
        let old = Connection::open(backups[0].path()).unwrap();
        let v: String = old
            .query_row("SELECT value FROM meta WHERE key='k'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, "v");
        // Binário antigo não abre banco novo.
        assert!(matches!(
            Db::open(&p),
            Err(DbError::TooNew { found, known: k }) if found == known + 1 && k == known
        ));
    }

    #[test]
    fn duplicate_names_get_stable_suffix() {
        let t = tempfile::tempdir().unwrap();
        let db = Db::open(&t.path().join("s.db")).unwrap();
        db.tx(|tx| {
            upsert_item(tx, &new_item("root", None, "r", ItemKind::Folder))?;
            assert_eq!(
                upsert_item(tx, &new_item("x", Some("root"), "rel.pdf", ItemKind::File))?
                    .local_name,
                "rel.pdf"
            );
            assert_eq!(
                upsert_item(tx, &new_item("y", Some("root"), "rel.pdf", ItemKind::File))?
                    .local_name,
                "rel (2).pdf"
            );
            // Atualizar metadados não troca o nome.
            let mut y = new_item("y", Some("root"), "rel.pdf", ItemKind::File);
            y.size = 99;
            assert_eq!(upsert_item(tx, &y)?.local_name, "rel (2).pdf");
            assert_eq!(
                upsert_item(tx, &new_item("z", Some("root"), "a/b", ItemKind::File))?.local_name,
                "a∕b"
            );
            Ok(())
        })
        .unwrap();
        assert_eq!(db.children("root").unwrap().len(), 3);
    }
}
