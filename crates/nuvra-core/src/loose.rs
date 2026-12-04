//! Pastas fora do backup.
//!
//! Uma pasta fica fora do que sai desta máquina quando:
//! - tem MAIS de `limit` arquivos (padrão 2.000) criados ou copiados aqui diretamente dentro
//!   dela (subpastas não contam), ou
//! - tem um nome de árvore de programação (`node_modules`, `.git`, `venv`…; lista configurável).
//!
//! Vale para a pasta e tudo abaixo dela. O app avisa (evento `folder_excluded`, uma vez por
//! pasta) e o usuário escolhe: **manter fora** ou **enviar mesmo assim**; a escolha é gravada pelo
//! ID da pasta. Só afeta o que sai: o que já está na nuvem continua lá e aparece normalmente.
//! Na dúvida (erro ao contar), a resposta é "fora" — nunca supõe que pode enviar.

use crate::db::{self, DbError};
use crate::model::{Item, ItemKind};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Pending,
    KeepOut,
    Send,
}

impl Decision {
    pub fn as_str(self) -> &'static str {
        match self {
            Decision::Pending => "pending",
            Decision::KeepOut => "keep_out",
            Decision::Send => "send",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "pending" => Decision::Pending,
            "keep_out" => Decision::KeepOut,
            "send" => Decision::Send,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Arquivos soltos acima do limite.
    Count,
    /// Nome de pasta de programação.
    Name,
}

impl Reason {
    fn as_str(self) -> &'static str {
        match self {
            Reason::Count => "count",
            Reason::Name => "name",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Admission {
    Allowed,
    Excluded {
        folder_id: String,
        reason: Reason,
        files: u64,
    },
    /// Não deu para decidir (erro ao contar): tratado como fora.
    Unknown,
}

impl Admission {
    pub fn allowed(&self) -> bool {
        *self == Admission::Allowed
    }
}

/// Pasta fora do backup, para a lista do app.
#[derive(Debug, Clone, Serialize)]
pub struct ExcludedFolder {
    pub id: String,
    pub name: String,
    pub decision: Decision,
    pub reason: Reason,
    pub files: u64,
}

#[derive(Debug, Clone)]
pub struct LoosePolicy {
    pub limit: u64,
    pub names: Vec<String>,
}

impl Default for LoosePolicy {
    fn default() -> Self {
        Self::from_config(&crate::config::Config::default())
    }
}

impl LoosePolicy {
    pub fn from_config(c: &crate::config::Config) -> Self {
        Self {
            limit: c.loose_files_limit as u64,
            names: c.excluded_folder_names.clone(),
        }
    }

    /// O item (arquivo ou pasta) pode sair desta máquina?
    pub fn admit(&self, c: &Connection, item: &Item) -> Admission {
        self.try_admit(c, item).unwrap_or(Admission::Unknown)
    }

    /// Item dentro de pasta fora do backup (ou indecidível).
    pub fn is_excluded(&self, c: &Connection, item: &Item) -> bool {
        !self.admit(c, item).allowed()
    }

    fn try_admit(&self, c: &Connection, item: &Item) -> Result<Admission, DbError> {
        let mut cur = if item.kind == ItemKind::Folder {
            Some(item.clone())
        } else {
            match &item.parent_id {
                Some(p) => db::item(c, p)?,
                None => None,
            }
        };
        let mut depth = 0;
        while let Some(f) = cur {
            depth += 1;
            if depth > 4096 {
                return Ok(Admission::Unknown);
            }
            if let Some(a) = self.folder(c, &f)? {
                return Ok(a);
            }
            cur = match &f.parent_id {
                Some(p) => db::item(c, p)?,
                None => None,
            };
        }
        Ok(Admission::Allowed)
    }

    /// Esta pasta, sozinha, tira o conteúdo do backup? Grava/atualiza o aviso.
    fn folder(&self, c: &Connection, f: &Item) -> Result<Option<Admission>, DbError> {
        let row: Option<(String, String)> = c
            .query_row(
                "SELECT decision, reason FROM folder_policy WHERE item_id = ?1",
                [&f.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let decision = row.as_ref().and_then(|(d, _)| Decision::parse(d));
        match decision {
            Some(Decision::Send) => return Ok(None),
            Some(Decision::KeepOut) => {
                let reason = if row.as_ref().is_some_and(|(_, r)| r == "name") {
                    Reason::Name
                } else {
                    Reason::Count
                };
                return Ok(Some(Admission::Excluded {
                    folder_id: f.id.clone(),
                    reason,
                    files: loose_files(c, &f.id)?,
                }));
            }
            _ => {}
        }
        let files = loose_files(c, &f.id)?;
        let reason = if self.names.contains(&f.local_name) {
            Some(Reason::Name)
        } else if files > self.limit {
            Some(Reason::Count)
        } else {
            None
        };
        match (reason, decision) {
            (Some(r), None) => {
                c.execute(
                    "INSERT INTO folder_policy (item_id, decision, reason, files, updated_ms)
                     VALUES (?1, 'pending', ?2, ?3, ?4)",
                    params![f.id, r.as_str(), files as i64, crate::now_ms()],
                )?;
                let detail = serde_json::json!({
                    "name": f.local_name, "reason": r, "files": files,
                })
                .to_string();
                db::push_event(c, "folder_excluded", Some(&f.id), Some(&detail))?;
            }
            (Some(_), Some(Decision::Pending)) => {
                c.execute(
                    "UPDATE folder_policy SET files = ?2 WHERE item_id = ?1 AND files <> ?2",
                    params![f.id, files as i64],
                )?;
            }
            (None, Some(Decision::Pending)) => {
                // Voltou para baixo do limite: o aviso some e o envio segue.
                c.execute("DELETE FROM folder_policy WHERE item_id = ?1", [&f.id])?;
                db::push_event(c, "folder_included", Some(&f.id), Some(&f.local_name))?;
            }
            _ => {}
        }
        Ok(reason.map(|reason| Admission::Excluded {
            folder_id: f.id.clone(),
            reason,
            files,
        }))
    }
}

/// Arquivos criados/copiados nesta máquina diretamente dentro da pasta.
pub fn loose_files(c: &Connection, folder: &str) -> Result<u64, DbError> {
    let n: i64 = c.query_row(
        "SELECT count(*) FROM items i JOIN local_state l ON l.item_id = i.id
         WHERE i.parent_id = ?1 AND i.kind = 'file' AND l.created_locally = 1
           AND l.delete_state = 'none' AND l.local_only = 0",
        [folder],
        |r| r.get(0),
    )?;
    Ok(n as u64)
}

/// Escolha do usuário para a pasta. "Enviar mesmo assim" acorda o que estava parado na fila.
pub fn decide(c: &Connection, folder_id: &str, d: Decision) -> Result<(), DbError> {
    let Some(f) = db::item(c, folder_id)? else {
        return Err(DbError::Corrupt("pasta não encontrada".into()));
    };
    if f.kind != ItemKind::Folder || d == Decision::Pending {
        return Err(DbError::Corrupt("escolha vale só para pasta".into()));
    }
    let files = loose_files(c, folder_id)?;
    c.execute(
        "INSERT INTO folder_policy (item_id, decision, reason, files, updated_ms)
         VALUES (?1, ?2, 'count', ?3, ?4)
         ON CONFLICT(item_id) DO UPDATE SET decision = excluded.decision,
             files = excluded.files, updated_ms = excluded.updated_ms",
        params![folder_id, d.as_str(), files as i64, crate::now_ms()],
    )?;
    if d == Decision::Send {
        c.execute(
            "UPDATE ops SET next_try_ms = 0
             WHERE state = 'queued' AND kind IN ('upload','create_folder')",
            [],
        )?;
    }
    db::push_event(c, "folder_decision", Some(folder_id), Some(d.as_str()))?;
    Ok(())
}

/// Pastas fora do backup (aguardando escolha ou mantidas fora).
pub fn list(c: &Connection) -> Result<Vec<ExcludedFolder>, DbError> {
    let mut st = c.prepare(
        "SELECT p.item_id, i.local_name, p.decision, p.reason, p.files
         FROM folder_policy p JOIN items i ON i.id = p.item_id
         WHERE p.decision <> 'send' ORDER BY p.updated_ms",
    )?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, name, d, r, files) = row?;
        out.push(ExcludedFolder {
            id,
            name,
            decision: Decision::parse(&d).unwrap_or(Decision::Pending),
            reason: if r == "name" {
                Reason::Name
            } else {
                Reason::Count
            },
            files: files as u64,
        });
    }
    Ok(out)
}
