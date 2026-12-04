//! Histórico para o app: o que foi enviado, baixado, liberado, apagado e o que deu erro,
//! montado a partir dos eventos gravados pelo serviço (mais novo primeiro).

use crate::db::DbError;
use rusqlite::{Connection, params};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Uploaded,
    Downloaded,
    Released,
    Trashed,
    Error,
    /// Alteração local guardada na pasta Recuperação (o arquivo sumiu da nuvem).
    Recovered,
    /// Conflito: as duas versões foram mantidas.
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub seq: i64,
    pub ts_ms: i64,
    pub kind: Kind,
    pub name: String,
    pub bytes: Option<u64>,
    pub detail: Option<String>,
}

/// Dias que o histórico cobre (e que os eventos ficam guardados, no mínimo).
pub const DAYS: i64 = 30;

const KINDS: &[&str] = &[
    "uploaded",
    "downloaded",
    "released",
    "auto_released",
    "trashed",
    "upload_failed",
    "create_folder_failed",
    "move_failed",
    "trash_failed",
    "download_failed",
    "recovered",
    "conflict",
];

/// Últimos `DAYS` dias até `now_ms`, no máximo `limit` itens.
pub fn recent(c: &Connection, now_ms: i64, limit: u32) -> Result<Vec<Entry>, DbError> {
    let since = now_ms - DAYS * 86_400_000;
    let placeholders = KINDS.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT e.seq, e.ts_ms, e.kind, e.detail, i.local_name, i.size
         FROM events e LEFT JOIN items i ON i.id = e.item_id
         WHERE e.ts_ms >= ? AND e.kind IN ({placeholders})
         ORDER BY e.seq DESC LIMIT ?"
    );
    let mut st = c.prepare(&sql)?;
    let mut args: Vec<rusqlite::types::Value> = vec![since.into()];
    args.extend(
        KINDS
            .iter()
            .map(|k| rusqlite::types::Value::from((*k).to_owned())),
    );
    args.push((limit as i64).into());
    let rows = st.query_map(rusqlite::params_from_iter(args), |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<i64>>(5)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (seq, ts_ms, kind, detail, item_name, size) = row?;
        if let Some(e) = entry(seq, ts_ms, &kind, detail, item_name, size) {
            out.push(e);
        }
    }
    Ok(out)
}

fn entry(
    seq: i64,
    ts_ms: i64,
    kind: &str,
    detail: Option<String>,
    item_name: Option<String>,
    size: Option<i64>,
) -> Option<Entry> {
    let size = size.filter(|s| *s >= 0).map(|s| s as u64);
    let unknown = || "(item removido)".to_owned();
    let (kind, name, bytes, extra) = match kind {
        "uploaded" => (
            Kind::Uploaded,
            detail.or(item_name).unwrap_or_else(unknown),
            size,
            None,
        ),
        "downloaded" => (
            Kind::Downloaded,
            item_name.unwrap_or_else(unknown),
            size,
            None,
        ),
        "released" => {
            // "manual: nome" / "auto: nome"
            let (why, n) = detail
                .as_deref()
                .and_then(|d| d.split_once(": "))
                .map(|(a, b)| (a.to_owned(), b.to_owned()))
                .unwrap_or_else(|| (String::new(), item_name.clone().unwrap_or_else(unknown)));
            let extra = (why == "auto").then(|| "automático".to_owned());
            (Kind::Released, n, size, extra)
        }
        "auto_released" => {
            // "N arquivos, B bytes"
            let d = detail.unwrap_or_default();
            let mut it = d.split(", ");
            let files = it.next().unwrap_or_default().to_owned();
            let bytes = it
                .next()
                .and_then(|b| b.trim_end_matches(" bytes").parse::<u64>().ok());
            (
                Kind::Released,
                "Liberação automática".to_owned(),
                bytes,
                Some(files),
            )
        }
        "trashed" => (
            Kind::Trashed,
            detail.or(item_name).unwrap_or_else(unknown),
            None,
            None,
        ),
        "download_failed" => (Kind::Error, item_name.unwrap_or_else(unknown), None, detail),
        "recovered" => {
            let name = detail
                .as_deref()
                .and_then(|d| std::path::Path::new(d).file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .or(item_name)
                .unwrap_or_else(unknown);
            (Kind::Recovered, name, size, detail)
        }
        "conflict" => {
            let v: serde_json::Value = detail
                .as_deref()
                .and_then(|d| serde_json::from_str(d).ok())
                .unwrap_or(serde_json::Value::Null);
            let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_owned);
            (
                Kind::Conflict,
                s("original").or(item_name).unwrap_or_else(unknown),
                None,
                s("copy"),
            )
        }
        _ => {
            // *_failed com {name, reason}
            let v: serde_json::Value = detail
                .as_deref()
                .and_then(|d| serde_json::from_str(d).ok())
                .unwrap_or(serde_json::Value::Null);
            let name = v
                .get("name")
                .and_then(|n| n.as_str())
                .map(str::to_owned)
                .or(item_name)
                .unwrap_or_else(unknown);
            let reason = v.get("reason").and_then(|r| r.as_str()).map(str::to_owned);
            (Kind::Error, name, None, reason)
        }
    };
    Some(Entry {
        seq,
        ts_ms,
        kind,
        name,
        bytes,
        detail: extra,
    })
}

/// Apaga eventos mais velhos que o histórico (com folga de 1 dia) e mantém um teto de linhas.
pub fn prune(c: &Connection, now_ms: i64, keep_rows: i64) -> Result<usize, DbError> {
    let cutoff = now_ms - (DAYS + 1) * 86_400_000;
    let max: i64 = c.query_row("SELECT coalesce(max(seq), 0) FROM events", [], |r| r.get(0))?;
    Ok(c.execute(
        "DELETE FROM events WHERE ts_ms < ?1 OR seq <= ?2",
        params![cutoff, max - keep_rows],
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;

    fn ev(c: &Connection, ts: i64, kind: &str, item: Option<&str>, detail: Option<&str>) {
        c.execute(
            "INSERT INTO events (ts_ms, kind, item_id, detail) VALUES (?1, ?2, ?3, ?4)",
            params![ts, kind, item, detail],
        )
        .unwrap();
    }

    #[test]
    fn maps_kinds_and_cuts_at_thirty_days() {
        let t = tempfile::tempdir().unwrap();
        let db = Db::open(&t.path().join("s.db")).unwrap();
        let c = db.conn();
        let now = 100 * 86_400_000_i64;
        let day = 86_400_000_i64;
        ev(&c, now - 31 * day, "uploaded", None, Some("velho.txt"));
        ev(&c, now - 29 * day, "uploaded", None, Some("novo.txt"));
        ev(&c, now - 10, "released", None, Some("auto: foto.jpg"));
        ev(
            &c,
            now - 9,
            "auto_released",
            None,
            Some("3 arquivos, 4096 bytes"),
        );
        ev(
            &c,
            now - 8,
            "upload_failed",
            Some("x"),
            Some(r#"{"name":"video.mp4","reason":"sem espaço"}"#),
        );
        ev(&c, now - 7, "trashed", None, Some("antigo.odt"));
        ev(&c, now - 6, "index_changed", None, Some("4"));
        let h = recent(&c, now, 100).unwrap();
        let names: Vec<_> = h.iter().map(|e| (e.kind, e.name.as_str())).collect();
        assert_eq!(
            names,
            vec![
                (Kind::Trashed, "antigo.odt"),
                (Kind::Error, "video.mp4"),
                (Kind::Released, "Liberação automática"),
                (Kind::Released, "foto.jpg"),
                (Kind::Uploaded, "novo.txt"),
            ]
        );
        assert_eq!(h[1].detail.as_deref(), Some("sem espaço"));
        assert_eq!(h[2].bytes, Some(4096));
        assert_eq!(h[3].detail.as_deref(), Some("automático"));
    }

    #[test]
    fn prune_keeps_thirty_days() {
        let t = tempfile::tempdir().unwrap();
        let db = Db::open(&t.path().join("s.db")).unwrap();
        let c = db.conn();
        let day = 86_400_000_i64;
        let now = 100 * day;
        ev(&c, now - 40 * day, "uploaded", None, Some("a"));
        ev(&c, now - 20 * day, "uploaded", None, Some("b"));
        ev(&c, now, "uploaded", None, Some("c"));
        assert_eq!(prune(&c, now, 1_000_000).unwrap(), 1);
        assert_eq!(recent(&c, now, 10).unwrap().len(), 2);
    }
}
