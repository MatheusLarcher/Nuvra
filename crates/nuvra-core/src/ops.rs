//! Fila durável de operações na nuvem (tabela `ops`).
//!
//! Regras:
//! - toda operação é gravada aqui ANTES de qualquer efeito remoto; reiniciar, cair a energia
//!   ou fechar o serviço não perde o que estava pendente;
//! - uma operação por (tipo, item): repetir o pedido só reagenda (coalescente);
//! - `move` não guarda destino: na hora de executar, a nuvem é levada ao nome e à pasta que o
//!   item tem no banco naquele momento (várias renomeações viram uma);
//! - operação é removida da fila só depois do efeito conferido.

use crate::db::{Db, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum OpKind {
    CreateFolder,
    Upload,
    Move,
    Trash,
}

impl OpKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CreateFolder => "create_folder",
            Self::Upload => "upload",
            Self::Move => "move",
            Self::Trash => "trash",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "create_folder" => Self::CreateFolder,
            "upload" => Self::Upload,
            "move" => Self::Move,
            "trash" => Self::Trash,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpState {
    Queued,
    /// Exclusão em lote grande: espera o usuário confirmar ou desfazer.
    AwaitingConfirmation,
    /// Tentativas esgotadas: visível com o motivo; a cópia local continua guardada.
    Failed,
}

impl OpState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::AwaitingConfirmation => "awaiting_confirmation",
            Self::Failed => "failed",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "queued" => Self::Queued,
            "awaiting_confirmation" => Self::AwaitingConfirmation,
            "failed" => Self::Failed,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Op {
    pub seq: i64,
    pub kind: OpKind,
    pub item_id: String,
    pub state: OpState,
    pub attempts: u32,
    pub next_try_ms: i64,
    pub created_ms: i64,
    pub last_error: Option<String>,
    pub payload: serde_json::Value,
}

const COLS: &str =
    "seq, kind, item_id, state, attempts, next_try_ms, created_ms, last_error, payload";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Op> {
    let kind: String = r.get(1)?;
    let state: String = r.get(3)?;
    let payload: String = r.get(8)?;
    Ok(Op {
        seq: r.get(0)?,
        kind: OpKind::parse(&kind).unwrap_or(OpKind::Upload),
        item_id: r.get(2)?,
        state: OpState::parse(&state).unwrap_or(OpState::Failed),
        attempts: r.get::<_, i64>(4)?.max(0) as u32,
        next_try_ms: r.get(5)?,
        created_ms: r.get(6)?,
        last_error: r.get(7)?,
        payload: serde_json::from_str(&payload).unwrap_or(serde_json::Value::Null),
    })
}

/// Agenda (ou reagenda) uma operação. `payload = None` mantém o que já estava gravado
/// (ex.: sessão de envio retomável).
pub fn enqueue(
    c: &Connection,
    kind: OpKind,
    item_id: &str,
    payload: Option<&serde_json::Value>,
    delay_ms: i64,
) -> Result<()> {
    let now = crate::now_ms();
    let p = payload.map(|p| p.to_string());
    c.execute(
        "INSERT INTO ops (kind, item_id, state, attempts, next_try_ms, created_ms, payload)
         VALUES (?1, ?2, 'queued', 0, ?3, ?4, coalesce(?5, '{}'))
         ON CONFLICT(kind, item_id) DO UPDATE SET
             state = CASE WHEN ops.state = 'awaiting_confirmation' THEN ops.state ELSE 'queued' END,
             attempts = 0, last_error = NULL,
             next_try_ms = excluded.next_try_ms,
             payload = coalesce(?5, ops.payload)",
        params![kind.as_str(), item_id, now + delay_ms, now, p],
    )?;
    Ok(())
}

pub fn get(c: &Connection, kind: OpKind, item_id: &str) -> Result<Option<Op>> {
    let mut st = c.prepare_cached(&format!(
        "SELECT {COLS} FROM ops WHERE kind = ?1 AND item_id = ?2"
    ))?;
    Ok(st
        .query_row(params![kind.as_str(), item_id], row)
        .optional()?)
}

pub fn by_seq(c: &Connection, seq: i64) -> Result<Option<Op>> {
    let mut st = c.prepare_cached(&format!("SELECT {COLS} FROM ops WHERE seq = ?1"))?;
    Ok(st.query_row([seq], row).optional()?)
}

pub fn for_item(c: &Connection, item_id: &str) -> Result<Vec<Op>> {
    let mut st = c.prepare_cached(&format!(
        "SELECT {COLS} FROM ops WHERE item_id = ?1 ORDER BY seq"
    ))?;
    let rows = st.query_map([item_id], row)?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

pub fn has_pending(c: &Connection, item_id: &str) -> Result<bool> {
    let n: i64 = c.query_row(
        "SELECT count(*) FROM ops WHERE item_id = ?1",
        [item_id],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

pub fn has(c: &Connection, kind: OpKind, item_id: &str) -> Result<bool> {
    Ok(get(c, kind, item_id)?.is_some())
}

/// Tira da fila todas as operações de um item (item que nunca chegou à nuvem foi removido).
pub fn cancel_item(c: &Connection, item_id: &str) -> Result<()> {
    c.execute("DELETE FROM ops WHERE item_id = ?1", [item_id])?;
    Ok(())
}

pub fn cancel(c: &Connection, kind: OpKind, item_id: &str) -> Result<()> {
    c.execute(
        "DELETE FROM ops WHERE kind = ?1 AND item_id = ?2",
        params![kind.as_str(), item_id],
    )?;
    Ok(())
}

pub fn done(c: &Connection, seq: i64) -> Result<()> {
    c.execute("DELETE FROM ops WHERE seq = ?1", [seq])?;
    Ok(())
}

pub fn set_payload(c: &Connection, seq: i64, payload: &serde_json::Value) -> Result<()> {
    c.execute(
        "UPDATE ops SET payload = ?2 WHERE seq = ?1",
        params![seq, payload.to_string()],
    )?;
    Ok(())
}

/// Espera crescente entre tentativas: 5 s, 10 s, 20 s… até 15 min.
pub fn backoff_ms(attempts: u32) -> i64 {
    (5_000i64 << attempts.min(10)).min(15 * 60_000)
}

/// Falha transitória: tenta de novo mais tarde. Depois de `max` tentativas fica `failed`
/// (visível, sem nova tentativa automática até o usuário pedir ou o arquivo mudar).
/// Devolve `true` se a operação foi para `failed`.
pub fn retry_later(c: &Connection, seq: i64, error: &str, max: u32) -> Result<bool> {
    let Some(op) = by_seq(c, seq)? else {
        return Ok(false);
    };
    let attempts = op.attempts + 1;
    let failed = attempts >= max;
    c.execute(
        "UPDATE ops SET attempts = ?2, last_error = ?3, next_try_ms = ?4,
             state = CASE WHEN ?5 THEN 'failed' ELSE state END
         WHERE seq = ?1",
        params![
            seq,
            attempts as i64,
            error,
            crate::now_ms() + backoff_ms(attempts),
            failed
        ],
    )?;
    Ok(failed)
}

/// Espera sem contar tentativa (dependência ainda não pronta, arquivo aberto).
pub fn postpone(c: &Connection, seq: i64, ms: i64) -> Result<()> {
    c.execute(
        "UPDATE ops SET next_try_ms = ?2 WHERE seq = ?1",
        params![seq, crate::now_ms() + ms],
    )?;
    Ok(())
}

pub fn fail(c: &Connection, seq: i64, error: &str) -> Result<()> {
    c.execute(
        "UPDATE ops SET state = 'failed', last_error = ?2 WHERE seq = ?1",
        params![seq, error],
    )?;
    Ok(())
}

/// Operações prontas para executar agora, na ordem em que foram pedidas.
pub fn ready(c: &Connection, now: i64, limit: u32) -> Result<Vec<Op>> {
    let mut st = c.prepare_cached(&format!(
        "SELECT {COLS} FROM ops WHERE state = 'queued' AND next_try_ms <= ?1 ORDER BY seq LIMIT ?2"
    ))?;
    let rows = st.query_map(params![now, limit], row)?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

pub fn list(c: &Connection, state: Option<OpState>, limit: u32) -> Result<Vec<Op>> {
    let mut st = c.prepare_cached(&format!(
        "SELECT {COLS} FROM ops WHERE (?1 IS NULL OR state = ?1) ORDER BY seq LIMIT ?2"
    ))?;
    let rows = st.query_map(params![state.map(|s| s.as_str()), limit], row)?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

pub fn count(c: &Connection, kind: Option<OpKind>, state: Option<OpState>) -> Result<u64> {
    let n: i64 = c.query_row(
        "SELECT count(*) FROM ops WHERE (?1 IS NULL OR kind = ?1) AND (?2 IS NULL OR state = ?2)",
        params![kind.map(|k| k.as_str()), state.map(|s| s.as_str())],
        |r| r.get(0),
    )?;
    Ok(n as u64)
}

/// Volta para a fila o que tinha falhado de vez (pedido do usuário).
pub fn retry_failed(c: &Connection) -> Result<usize> {
    Ok(c.execute(
        "UPDATE ops SET state = 'queued', attempts = 0, next_try_ms = 0 WHERE state = 'failed'",
        [],
    )?)
}

/// Resumo para o app: contagem por tipo e estado.
pub fn summary(db: &Db) -> Result<serde_json::Value> {
    let c = db.conn();
    let mut st = c.prepare("SELECT kind, state, count(*) FROM ops GROUP BY kind, state")?;
    let mut out = serde_json::Map::new();
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })?;
    for r in rows {
        let (k, s, n) = r?;
        out.insert(format!("{k}:{s}"), serde_json::json!(n));
    }
    Ok(serde_json::Value::Object(out))
}
