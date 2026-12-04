//! Índice da nuvem: carga completa (só metadados) e acompanhamento de mudanças.
//!
//! Garantias:
//! - o cursor de mudanças é capturado ANTES da carga completa: nada que mude durante a
//!   listagem fica de fora (as mudanças são reaplicadas depois);
//! - a carga fica em `listing_staging` (retomável página a página) e só substitui o índice
//!   numa única transação, quando termina inteira — erro no meio nunca vira "nuvem vazia";
//! - cada página de mudanças é gravada na mesma transação que avança o cursor;
//! - item que some da nuvem com estado local (cópia, fixação, alteração) não é apagado:
//!   fica oculto como `remote_gone` para a próxima etapa decidir;
//! - nenhuma função daqui baixa conteúdo.

use crate::db::{self, Db, DbError, NewItem};
use crate::model::{DeleteState, ItemKind, LocalState};
use crate::provider::{Change, CloudProvider, ProviderError};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error(transparent)]
    Provider(#[from] ProviderError),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<rusqlite::Error> for IndexError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Db(DbError::Sql(e))
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SyncReport {
    pub full_listing: bool,
    pub listed: usize,
    pub changes: usize,
}

const STATE: &str = "index_state";
const LIST_START: &str = "listing_start_cursor";
const LIST_PAGE: &str = "listing_page";
const LIST_STARTED: &str = "listing_started";
const CURSOR: &str = "changes_cursor";
const ROOT: &str = "root_id";

/// Uma rodada: termina a carga completa se preciso e aplica as mudanças pendentes.
pub fn sync_once(db: &Db, p: &dyn CloudProvider) -> Result<SyncReport, IndexError> {
    let mut report = SyncReport::default();
    if db.meta_get(STATE)?.as_deref() != Some("ready") {
        report.full_listing = true;
        report.listed = full_listing(db, p)?;
    }
    match apply_changes(db, p) {
        Ok(n) => report.changes = n,
        Err(IndexError::Provider(ProviderError::CursorExpired)) => {
            // Cursor velho demais: refaz a carga (o índice atual continua visível até lá).
            crate::log::warn("cursor de mudanças expirou; refazendo a carga completa");
            db.tx(|tx| {
                db::meta_set(tx, STATE, "empty")?;
                db::meta_del(tx, CURSOR)?;
                Ok(())
            })?;
            report.full_listing = true;
            report.listed = full_listing(db, p)?;
            report.changes = apply_changes(db, p)?;
        }
        Err(e) => return Err(e),
    }
    db.meta_set("last_sync_ms", &crate::now_ms().to_string())?;
    Ok(report)
}

fn full_listing(db: &Db, p: &dyn CloudProvider) -> Result<usize, IndexError> {
    if db.meta_get(LIST_STARTED)?.is_none() {
        let start = p.start_cursor()?;
        let root = p.root()?;
        db.tx(|tx| {
            tx.execute("DELETE FROM listing_staging", [])?;
            db::meta_set(tx, LIST_START, &start)?;
            db::meta_set(tx, LIST_STARTED, "1")?;
            db::meta_del(tx, LIST_PAGE)?;
            db::meta_set(tx, STATE, "listing")?;
            db::meta_set(
                tx,
                "listing_root",
                &serde_json::to_string(&root).unwrap_or_default(),
            )?;
            Ok(())
        })?;
    }
    loop {
        let token = db.meta_get(LIST_PAGE)?;
        // "" = todas as páginas já gravadas (retomada depois de reiniciar antes da troca).
        if token.as_deref() == Some("") {
            break;
        }
        let page = p.list_page(token.as_deref())?;
        db.tx(|tx| {
            let mut st = tx.prepare_cached(
                "INSERT OR REPLACE INTO listing_staging (id, json) VALUES (?1, ?2)",
            )?;
            for it in &page.items {
                st.execute(params![
                    it.id,
                    serde_json::to_string(it).unwrap_or_default()
                ])?;
            }
            match &page.next {
                Some(n) => db::meta_set(tx, LIST_PAGE, n)?,
                None => db::meta_set(tx, LIST_PAGE, "")?,
            }
            Ok(())
        })?;
        if page.next.is_none() {
            break;
        }
    }
    commit_listing(db)
}

/// Troca o índice pelo resultado da carga, numa transação só.
fn commit_listing(db: &Db) -> Result<usize, IndexError> {
    let n = db.tx(|tx| {
        let root: NewItem = db::meta_get(tx, "listing_root")?
            .and_then(|s| serde_json::from_str(&s).ok())
            .ok_or_else(|| DbError::Corrupt("raiz da listagem ausente".into()))?;
        let staged: Vec<NewItem> = {
            let mut st = tx.prepare("SELECT json FROM listing_staging")?;
            let rows = st.query_map([], |r| r.get::<_, String>(0))?;
            rows.filter_map(|r| r.ok())
                .filter_map(|s| serde_json::from_str(&s).ok())
                .collect()
        };
        // Só o que é alcançável a partir da raiz ("Meu Drive" ou a pasta de testes).
        let mut by_parent: HashMap<&str, Vec<&NewItem>> = HashMap::new();
        for it in &staged {
            if let Some(p) = &it.parent_id {
                by_parent.entry(p.as_str()).or_default().push(it);
            }
        }
        let old_root = db::meta_get(tx, ROOT)?;
        if old_root.as_deref().is_some_and(|r| r != root.id) {
            return Err(DbError::Corrupt(
                "a raiz do índice mudou; use outro diretório de dados".into(),
            ));
        }
        // Ordem de pais antes de filhos, só com o que a raiz alcança.
        let mut order: Vec<&NewItem> = Vec::new();
        let mut seen: HashSet<String> = HashSet::from([root.id.clone()]);
        let mut queue = VecDeque::from([root.id.as_str()]);
        while let Some(pid) = queue.pop_front() {
            for it in by_parent.get(pid).into_iter().flatten() {
                if seen.insert(it.id.clone()) {
                    order.push(it);
                    if it.kind == ItemKind::Folder {
                        queue.push_back(it.id.as_str());
                    }
                }
            }
        }
        // 1) O que estava no índice e não veio na carga saiu da nuvem. Removido antes de
        //    gravar os novos para não "ocupar" nomes (ex.: arquivo renomeado fora do ar).
        let stale: Vec<String> = {
            // Itens criados aqui e ainda não enviados não estão na nuvem por definição.
            let mut st = tx.prepare("SELECT id FROM items WHERE remote = 1")?;
            st.query_map([], |r| r.get::<_, String>(0))?
                .filter_map(|r| r.ok())
                .filter(|id| !seen.contains(id))
                .collect()
        };
        let stale_set: HashSet<&str> = stale.iter().map(String::as_str).collect();
        // Pastas velhas que guardam algo preservado também ficam (ocultas).
        let mut keep: HashSet<String> = HashSet::new();
        for id in &stale {
            if db::local_state(tx, id)?
                .as_ref()
                .is_some_and(LocalState::must_preserve)
            {
                let mut cur = Some(id.clone());
                while let Some(c) = cur {
                    if !stale_set.contains(c.as_str()) || !keep.insert(c.clone()) {
                        break;
                    }
                    cur = db::item(tx, &c)?.and_then(|i| i.parent_id);
                }
            }
        }
        for id in &stale {
            if keep.contains(id) {
                let mut s = db::local_state(tx, id)?.unwrap_or_else(|| LocalState::new(id));
                s.delete_state = DeleteState::RemoteGone;
                db::put_local_state(tx, &s)?;
            } else {
                tx.execute("DELETE FROM items WHERE id = ?1", [id])?;
                tx.execute("DELETE FROM local_state WHERE item_id = ?1", [id])?;
                tx.execute("DELETE FROM cache_chunks WHERE item_id = ?1", [id])?;
            }
        }
        // 2) Grava a raiz e o que veio, pais antes de filhos.
        db::upsert_item(tx, &root)?;
        clear_gone(tx, &root.id)?;
        for it in order {
            upsert_tracking_content(tx, it)?;
        }
        // Criados aqui dentro de pasta que sumiu da nuvem: guardados para recuperação.
        orphan_local_items(tx)?;
        let start = db::meta_get(tx, LIST_START)?
            .ok_or_else(|| DbError::Corrupt("cursor inicial ausente".into()))?;
        tx.execute("DELETE FROM listing_staging", [])?;
        db::meta_set(tx, ROOT, &root.id)?;
        db::meta_set(tx, CURSOR, &start)?;
        db::meta_set(tx, STATE, "ready")?;
        for k in [LIST_START, LIST_PAGE, LIST_STARTED, "listing_root"] {
            db::meta_del(tx, k)?;
        }
        db::push_event(tx, "index_ready", None, Some(&seen.len().to_string()))?;
        Ok(seen.len())
    })?;
    Ok(n)
}

fn apply_changes(db: &Db, p: &dyn CloudProvider) -> Result<usize, IndexError> {
    let mut total = 0;
    loop {
        let Some(cursor) = db.meta_get(CURSOR)? else {
            return Ok(total);
        };
        let page = p.changes(&cursor)?;
        // Pastas que entram no índice já com conteúdo: listar antes de gravar, para que
        // a página e o novo cursor entrem juntos (falha aqui = nada gravado, tenta de novo).
        let new_folders: Vec<String> = {
            let c = db.conn();
            let known = |id: &str| -> bool { db::item(&c, id).ok().flatten().is_some() };
            let upserts: HashSet<&str> = page
                .changes
                .iter()
                .filter_map(|ch| match ch {
                    Change::Upsert(it) => Some(it.id.as_str()),
                    _ => None,
                })
                .collect();
            page.changes
                .iter()
                .filter_map(|ch| match ch {
                    Change::Upsert(it)
                        if it.kind == ItemKind::Folder
                            && !known(&it.id)
                            && it
                                .parent_id
                                .as_deref()
                                .is_some_and(|pid| known(pid) || upserts.contains(pid)) =>
                    {
                        Some(it.id.clone())
                    }
                    _ => None,
                })
                .collect()
        };
        let mut subtree: Vec<NewItem> = Vec::new();
        for f in &new_folders {
            subtree.extend(p.list_subtree(f)?);
        }
        let n = page.changes.len();
        db.tx(|tx| {
            let root = db::meta_get(tx, ROOT)?.unwrap_or_default();
            apply_page(tx, &root, &page.changes, &subtree)?;
            match (&page.new_cursor, &page.next_page) {
                (Some(c), _) => db::meta_set(tx, CURSOR, c)?,
                (None, Some(nx)) => db::meta_set(tx, CURSOR, nx)?,
                (None, None) => {}
            }
            if n > 0 {
                db::push_event(tx, "index_changed", None, Some(&n.to_string()))?;
            }
            Ok(())
        })?;
        total += n;
        if page.new_cursor.is_some() || page.next_page.is_none() {
            return Ok(total);
        }
    }
}

fn apply_page(
    tx: &Connection,
    root: &str,
    changes: &[Change],
    subtree: &[NewItem],
) -> Result<(), DbError> {
    // Várias passadas: um filho pode vir antes da pasta pai na mesma página.
    // Gravações antes das remoções: um filho tirado de uma pasta que foi para a lixeira
    // na mesma página sai dela antes de a pasta ser removida.
    let mut pending: Vec<&NewItem> = Vec::new();
    let mut removed: Vec<&str> = Vec::new();
    for ch in changes {
        match ch {
            Change::Removed { id } => removed.push(id),
            Change::Upsert(it) => pending.push(it),
        }
    }
    pending.extend(subtree.iter());
    upsert_pending(tx, root, pending)?;
    for id in removed {
        if id != root && db::item(tx, id)?.is_some() {
            remove_tree(tx, id)?;
        }
    }
    orphan_local_items(tx)?;
    Ok(())
}

fn upsert_pending(tx: &Connection, root: &str, mut pending: Vec<&NewItem>) -> Result<(), DbError> {
    // Várias passadas: um filho pode vir antes da pasta pai na mesma página. Um item novo
    // espera enquanto um item conhecido que ainda vai sair (mover/renomear) ocupa o nome que
    // ele quer — assim não ganha sufixo "(2)" à toa. Sem progresso, grava mesmo assim.
    let mut relaxed = false;
    loop {
        let before = pending.len();
        let leaving: HashSet<(Option<String>, String)> = {
            let mut set = HashSet::new();
            for it in &pending {
                if let Some(old) = db::item(tx, &it.id)? {
                    if old.parent_id != it.parent_id || old.remote_name != it.remote_name {
                        set.insert((old.parent_id, old.local_name));
                    }
                }
            }
            set
        };
        let mut rest = Vec::new();
        for it in pending {
            if it.id == root {
                let mut r = it.clone();
                r.parent_id = None;
                r.kind = ItemKind::Folder;
                db::upsert_item(tx, &r)?;
                continue;
            }
            let parent_known = it
                .parent_id
                .as_deref()
                .is_some_and(|p| db::item(tx, p).ok().flatten().is_some());
            let is_new = db::item(tx, &it.id)?.is_none();
            let wanted = (
                it.parent_id.clone(),
                crate::names::local_base(&it.remote_name, it.kind),
            );
            if parent_known && !(is_new && !relaxed && leaving.contains(&wanted)) {
                upsert_tracking_content(tx, it)?;
            } else {
                rest.push(it);
            }
        }
        if rest.is_empty() {
            return Ok(());
        }
        if rest.len() == before {
            if !relaxed {
                relaxed = true;
                pending = rest;
                continue;
            }
            // Pai fora do índice: o item saiu da raiz (ou nunca esteve nela).
            for it in rest {
                if db::item(tx, &it.id)?.is_some() {
                    remove_tree(tx, &it.id)?;
                }
            }
            return Ok(());
        }
        relaxed = false;
        pending = rest;
    }
}

/// Grava o item. Se o conteúdo mudou na nuvem e a cópia local está limpa, a cópia em cache
/// fica desatualizada: volta a "só na nuvem" (o arquivo velho é sobrescrito no próximo download).
fn upsert_tracking_content(tx: &Connection, it: &NewItem) -> Result<(), DbError> {
    let old = db::item(tx, &it.id)?;
    // Renomeação/movimento local ainda não aplicado na nuvem: o nome e a pasta locais valem
    // até a operação rodar (senão a consulta de mudanças desfaria o que o usuário fez).
    let mut it = it.clone();
    if let Some(o) = &old {
        if crate::ops::has(tx, crate::ops::OpKind::Move, &it.id)?
            || crate::ops::has(tx, crate::ops::OpKind::Trash, &it.id)?
        {
            it.parent_id = o.parent_id.clone();
            it.remote_name = o.remote_name.clone();
        }
    }
    let it = &it;
    db::upsert_item(tx, it)?;
    clear_gone(tx, &it.id)?;
    let Some(old) = old else { return Ok(()) };
    let changed = old.md5 != it.md5 || old.size != it.size;
    if it.kind == ItemKind::File && changed {
        if let Some(mut s) = db::local_state(tx, &it.id)? {
            if !s.dirty && !s.created_locally {
                s.presence = crate::model::Presence::Cloud;
                db::put_local_state(tx, &s)?;
                tx.execute("DELETE FROM cache_chunks WHERE item_id = ?1", [&it.id])?;
                tx.execute(
                    "UPDATE local_state SET cache_md5 = NULL, cache_version = NULL, cache_size = NULL WHERE item_id = ?1",
                    [&it.id],
                )?;
                db::push_event(tx, "cache_stale", Some(&it.id), None)?;
            } else {
                // Conflito: alteração local e remota. Fica para o envio (prompt 2).
                db::push_event(tx, "conflict_pending", Some(&it.id), None)?;
            }
        }
    }
    Ok(())
}

/// Itens só locais cuja pasta saiu do índice (ou sumiu da nuvem) viram `remote_gone`.
fn orphan_local_items(tx: &Connection) -> Result<(), DbError> {
    tx.execute(
        "INSERT INTO local_state (item_id, delete_state)
         SELECT i.id, 'remote_gone' FROM items i
         WHERE i.remote = 0 AND i.parent_id IS NOT NULL AND (
             NOT EXISTS (SELECT 1 FROM items p WHERE p.id = i.parent_id)
             OR EXISTS (SELECT 1 FROM local_state ps WHERE ps.item_id = i.parent_id
                        AND ps.delete_state = 'remote_gone'))
         ON CONFLICT(item_id) DO UPDATE SET delete_state = 'remote_gone'",
        [],
    )?;
    Ok(())
}

fn clear_gone(tx: &Connection, id: &str) -> Result<(), DbError> {
    tx.execute(
        "UPDATE local_state SET delete_state = 'none' WHERE item_id = ?1 AND delete_state = 'remote_gone'",
        [id],
    )?;
    Ok(())
}

/// Tira do índice um item e seus descendentes. O que tem estado local a preservar fica
/// guardado (oculto) como `remote_gone`, junto com as pastas acima dele.
/// Devolve `true` se algo foi preservado.
pub fn remove_tree(tx: &Connection, id: &str) -> Result<bool, DbError> {
    let children: Vec<String> = {
        let mut st = tx.prepare_cached("SELECT id FROM items WHERE parent_id = ?1")?;
        st.query_map([id], |r| r.get(0))?
            .filter_map(|r| r.ok())
            .collect()
    };
    let mut preserved = false;
    for c in children {
        preserved |= remove_tree(tx, &c)?;
    }
    let local = db::local_state(tx, id)?;
    let keep_self = local.as_ref().is_some_and(LocalState::must_preserve);
    if preserved || keep_self {
        let mut s = local.unwrap_or_else(|| LocalState::new(id));
        s.delete_state = DeleteState::RemoteGone;
        db::put_local_state(tx, &s)?;
        db::push_event(tx, "remote_gone_preserved", Some(id), None)?;
        return Ok(true);
    }
    tx.execute("DELETE FROM items WHERE id = ?1", [id])?;
    tx.execute("DELETE FROM local_state WHERE item_id = ?1", [id])?;
    tx.execute("DELETE FROM cache_chunks WHERE item_id = ?1", [id])?;
    Ok(false)
}

/// Caminho local de um item (componentes a partir da raiz), para mensagens e IPC.
pub fn local_path(db: &Db, id: &str) -> Result<Option<Vec<String>>, DbError> {
    let c = db.conn();
    let mut parts = Vec::new();
    let mut cur = id.to_owned();
    for _ in 0..4096 {
        let row: Option<(Option<String>, String)> = c
            .query_row(
                "SELECT parent_id, local_name FROM items WHERE id = ?1",
                [&cur],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match row {
            None => return Ok(None),
            Some((None, _)) => {
                parts.reverse();
                return Ok(Some(parts));
            }
            Some((Some(p), name)) => {
                parts.push(name);
                cur = p;
            }
        }
    }
    Ok(None)
}
