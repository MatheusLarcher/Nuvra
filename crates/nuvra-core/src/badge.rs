//! Estado mostrado ao lado de cada arquivo e pasta (ícone do Dolphin, app).
//!
//! Arquivo: fora do backup > erro > sincronizando > só nuvem / baixado (fixado ou não).
//! Pasta: fora do backup se ela (ou uma pasta acima) está fora; senão resume o conteúdo com a
//! prioridade erro > sincronizando > nuvem > check. Pasta vazia ou toda baixada = check
//! (check fixo se a escolha "manter na máquina" vale para ela).

use crate::db::{self, DbError};
use crate::loose::LoosePolicy;
use crate::model::{Item, ItemKind, Pin, Presence};
use rusqlite::{Connection, params};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Badge {
    /// Só na nuvem.
    Cloud,
    /// Baixado na máquina.
    Local,
    /// Baixado e marcado "manter na máquina".
    Pinned,
    /// Enviando, baixando ou com mudança na fila.
    Syncing,
    /// Envio falhou.
    Error,
    /// Fora do backup (não sai desta máquina).
    Excluded,
}

impl Badge {
    /// Texto curto para leitor de tela e legenda.
    pub fn label(self) -> &'static str {
        match self {
            Badge::Cloud => "Só na nuvem",
            Badge::Local => "Na máquina",
            Badge::Pinned => "Sempre na máquina",
            Badge::Syncing => "Sincronizando",
            Badge::Error => "Erro no envio",
            Badge::Excluded => "Fora do backup",
        }
    }
}

/// Itens percorridos no resumo de uma pasta (acima disso, o resumo usa o que já viu).
const FOLDER_SCAN_LIMIT: i64 = 50_000;

pub fn badge(
    c: &Connection,
    policy: &LoosePolicy,
    pin: Pin,
    item: &Item,
) -> Result<Badge, DbError> {
    if policy.is_excluded(c, item) && !(item.kind == ItemKind::File && clean_remote(c, item)?) {
        return Ok(Badge::Excluded);
    }
    match item.kind {
        ItemKind::Folder => folder(c, pin, item),
        _ => file(c, pin, item),
    }
}

/// Arquivo já na nuvem, sem nada pendente: protegido mesmo dentro de pasta fora do backup.
fn clean_remote(c: &Connection, item: &Item) -> Result<bool, DbError> {
    if !item.remote {
        return Ok(false);
    }
    let dirty = db::local_state(c, &item.id)?.is_some_and(|s| s.dirty);
    Ok(!dirty && !crate::ops::has_pending(c, &item.id)?)
}

fn file(c: &Connection, pin: Pin, item: &Item) -> Result<Badge, DbError> {
    let ops = crate::ops::for_item(c, &item.id)?;
    let s = db::local_state(c, &item.id)?;
    if ops.iter().any(|o| o.state == crate::ops::OpState::Failed)
        || s.as_ref().is_some_and(|s| s.error.is_some())
    {
        return Ok(Badge::Error);
    }
    let local_only = s.as_ref().is_some_and(|s| s.local_only);
    if !local_only
        && (!ops.is_empty()
            || s.as_ref()
                .is_some_and(|s| s.dirty || s.presence == Presence::Partial))
    {
        return Ok(Badge::Syncing);
    }
    let local = s.as_ref().is_some_and(|s| s.presence == Presence::Local);
    Ok(match (local, pin) {
        (true, Pin::Keep) => Badge::Pinned,
        (true, _) => Badge::Local,
        (false, _) => Badge::Cloud,
    })
}

fn folder(c: &Connection, pin: Pin, item: &Item) -> Result<Badge, DbError> {
    let (errors, syncing, cloud): (i64, i64, i64) = c.query_row(
        "WITH RECURSIVE sub(id, kind) AS (
             SELECT id, kind FROM items WHERE parent_id = ?1
             UNION ALL
             SELECT i.id, i.kind FROM items i JOIN sub ON i.parent_id = sub.id
             LIMIT ?2
         )
         SELECT
           coalesce(sum(EXISTS(SELECT 1 FROM ops o WHERE o.item_id = sub.id AND o.state = 'failed')
                     OR coalesce(l.error IS NOT NULL, 0)), 0),
           coalesce(sum(coalesce(l.local_only, 0) = 0 AND (
                     EXISTS(SELECT 1 FROM ops o WHERE o.item_id = sub.id AND o.state <> 'failed')
                     OR coalesce(l.dirty, 0) = 1 OR coalesce(l.presence, '') = 'partial')), 0),
           coalesce(sum(sub.kind = 'file' AND coalesce(l.presence, 'cloud') <> 'local'), 0)
         FROM sub LEFT JOIN local_state l ON l.item_id = sub.id
         WHERE coalesce(l.delete_state, 'none') = 'none'",
        params![item.id, FOLDER_SCAN_LIMIT],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let own_syncing = crate::ops::has_pending(c, &item.id)?;
    Ok(if errors > 0 {
        Badge::Error
    } else if syncing > 0 || own_syncing {
        Badge::Syncing
    } else if cloud > 0 {
        Badge::Cloud
    } else if pin == Pin::Keep {
        Badge::Pinned
    } else {
        Badge::Local
    })
}
