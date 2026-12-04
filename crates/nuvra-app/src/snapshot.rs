//! Retrato do estado para a tela: junta as respostas do serviço num formato só, já com o
//! estado geral decidido e os avisos que pedem ação. Função pura (testada sem serviço).

use crate::prefs::AppPrefs;
use crate::update::UpdateInfo;
use serde::Serialize;
use serde_json::{Value, json};

/// Respostas cruas do serviço (cada uma pode faltar se o pedido falhou).
#[derive(Debug, Default, Clone)]
pub struct Raw {
    pub servico: bool,
    pub status: Value,
    pub queue: Value,
    pub transfers: Value,
    pub history: Value,
    pub excluded: Value,
    pub prefs: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Snapshot {
    pub servico: bool,
    pub estado: &'static str,
    pub conta: Value,
    pub pausa_ate: Option<i64>,
    pub resumo: Value,
    pub transferencias: Vec<Value>,
    pub avisos: Vec<Value>,
    pub historico: Vec<Value>,
    pub prefs: Value,
    pub fora: Vec<Value>,
    pub versao: String,
}

/// Avisos de recuperação/conflito ficam visíveis por 7 dias (ou até "Entendi").
const NOTICE_MS: i64 = 7 * 86_400_000;

fn arr(v: &Value) -> Vec<Value> {
    v.as_array().cloned().unwrap_or_default()
}

pub fn build(
    raw: &Raw,
    app: &AppPrefs,
    update: Option<&UpdateInfo>,
    now_ms: i64,
    app_version: &str,
) -> Snapshot {
    let st = &raw.status;
    let account = st.get("account").and_then(Value::as_str).unwrap_or("none");
    let connected = account == "connected";
    let paused_until = st
        .get("paused_until_ms")
        .and_then(Value::as_i64)
        .filter(|t| *t > now_ms);

    let attention = arr(&raw.queue["attention"]);
    let failed: Vec<&Value> = attention
        .iter()
        .filter(|a| a["state"] == "failed")
        .collect();
    let awaiting = attention
        .iter()
        .filter(|a| a["state"] == "awaiting_confirmation")
        .count();
    let queued: i64 = raw.queue["summary"]
        .as_object()
        .map(|m| {
            m.iter()
                .filter(|(k, _)| k.ends_with(":queued") || k.ends_with(":running"))
                .filter_map(|(_, v)| v.as_i64())
                .sum()
        })
        .unwrap_or(0);

    let transferencias: Vec<Value> = arr(&raw.transfers)
        .iter()
        .map(|t| {
            json!({
                "id": t["id"],
                "nome": t["name"],
                "direcao": if t["direction"] == "upload" { "envio" } else { "download" },
                "feitos": t["done"],
                "total": t["total"],
                "bps": t["bps"],
            })
        })
        .collect();

    let estado = if !raw.servico {
        "sem_servico"
    } else if !connected {
        "desconectado"
    } else if paused_until.is_some() {
        "pausado"
    } else if !failed.is_empty() {
        "erro"
    } else if !transferencias.is_empty() || queued > 0 {
        "sincronizando"
    } else {
        "em_dia"
    };

    let historico_raw = arr(&raw.history);
    let mut avisos = Vec::new();
    if raw.servico && !connected {
        // "revogada" = o Google recusou (avisar a cada hora); senão a conta nunca foi conectada.
        avisos
            .push(json!({ "id": "conta", "tipo": "conta", "revogada": account == "disconnected" }));
    }
    for f in &failed {
        avisos.push(json!({
            "id": format!("falha-{}", f["seq"]),
            "tipo": "falha",
            "item_id": f["item_id"],
            "nome": f["name"].as_str().unwrap_or("(sem nome)"),
            "motivo": f["error"].as_str().unwrap_or("Motivo não informado pelo serviço."),
        }));
    }
    if awaiting > 0 {
        avisos.push(json!({ "id": "lixeira", "tipo": "lixeira", "n": awaiting }));
    }
    let fora = arr(&raw.excluded);
    for f in fora.iter().filter(|f| f["decision"] == "pending") {
        avisos.push(json!({
            "id": f["id"], "tipo": "fora", "nome": f["name"],
            "razao": f["reason"], "arquivos": f["files"],
        }));
    }
    for h in &historico_raw {
        let seq = h["seq"].as_i64().unwrap_or(0);
        let recent = now_ms - h["ts_ms"].as_i64().unwrap_or(0) <= NOTICE_MS;
        if !recent || app.dispensados.contains(&seq) {
            continue;
        }
        match h["kind"].as_str() {
            Some("recovered") => avisos.push(json!({
                "id": format!("rec-{seq}"), "tipo": "recuperacao", "seq": seq, "nome": h["name"],
            })),
            Some("conflict") => avisos.push(json!({
                "id": format!("conf-{seq}"), "tipo": "conflito", "seq": seq,
                "nome": h["name"], "copia": h["detail"],
            })),
            _ => {}
        }
    }
    if let Some(u) =
        update.filter(|u| app.avisar_versao && app.versao_dispensada.as_deref() != Some(&u.version))
    {
        avisos.push(
            json!({ "id": "versao", "tipo": "versao", "versao": u.version, "url": u.url,
            "instalavel": u.installable() }),
        );
    }

    let historico = historico_raw
        .iter()
        .filter_map(|h| {
            let tipo = match h["kind"].as_str()? {
                "uploaded" => "enviado",
                "downloaded" => "baixado",
                "released" => "liberado",
                "trashed" => "apagado",
                "error" => "erro",
                "recovered" => "recuperado",
                "conflict" => "conflito",
                _ => return None,
            };
            Some(json!({
                "ts": h["ts_ms"], "tipo": tipo, "nome": h["name"],
                "bytes": h["bytes"], "detalhe": h["detail"],
            }))
        })
        .collect();

    let p = &raw.prefs;
    Snapshot {
        servico: raw.servico,
        estado,
        conta: json!({ "conectada": connected, "email": Value::Null }),
        pausa_ate: paused_until,
        resumo: json!({
            "arquivos_nuvem": st.get("items").cloned().unwrap_or(json!(0)),
            "bytes_local": st.get("local_bytes").cloned().unwrap_or(json!(0)),
        }),
        transferencias,
        avisos,
        historico,
        prefs: json!({
            "pasta": p.get("mount_path").cloned().unwrap_or(Value::Null),
            "upload_kbps": p.get("upload_kbps").cloned().unwrap_or(json!(0)),
            "download_kbps": p.get("download_kbps").cloned().unwrap_or(json!(0)),
            "auto_release_days": p.get("auto_release_days").cloned().unwrap_or(json!(30)),
            "loose_files_limit": p.get("loose_files_limit").cloned().unwrap_or(json!(2000)),
            "excluded_folder_names": p.get("excluded_folder_names").cloned().unwrap_or(json!([])),
            "iniciar_sistema": app.iniciar_sistema,
            "avisar_versao": app.avisar_versao,
        }),
        fora: fora
            .iter()
            .map(|f| {
                json!({ "id": f["id"], "nome": f["name"], "decision": f["decision"],
                        "reason": f["reason"], "files": f["files"] })
            })
            .collect(),
        versao: app_version.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw() -> Raw {
        Raw {
            servico: true,
            status: json!({ "account": "connected", "items": 10, "local_bytes": 2048 }),
            queue: json!({ "summary": {}, "attention": [] }),
            transfers: json!([]),
            history: json!([]),
            excluded: json!([]),
            prefs: json!({ "upload_kbps": 0, "mount_path": "/h/Nuvra/Google Drive" }),
        }
    }

    #[test]
    fn state_priority() {
        let app = AppPrefs::default();
        let now = 1_000_000;
        assert_eq!(build(&raw(), &app, None, now, "0.1.0").estado, "em_dia");

        let mut r = raw();
        r.queue = json!({ "summary": { "upload:queued": 2 }, "attention": [] });
        assert_eq!(build(&r, &app, None, now, "").estado, "sincronizando");

        r.queue = json!({ "summary": {}, "attention": [
            { "seq": 7, "state": "failed", "name": "a.mp4", "error": "sem espaço", "item_id": "x" }
        ]});
        let s = build(&r, &app, None, now, "");
        assert_eq!(s.estado, "erro");
        assert_eq!(s.avisos[0]["tipo"], "falha");
        assert_eq!(s.avisos[0]["motivo"], "sem espaço");

        r.status["paused_until_ms"] = json!(now + 1000);
        assert_eq!(build(&r, &app, None, now, "").estado, "pausado");
        // pausa vencida não conta
        r.status["paused_until_ms"] = json!(now - 1);
        assert_eq!(build(&r, &app, None, now, "").estado, "erro");

        r.status["account"] = json!("disconnected");
        let s = build(&r, &app, None, now, "");
        assert_eq!(s.estado, "desconectado");
        assert_eq!(s.avisos[0]["tipo"], "conta");
        assert_eq!(s.avisos[0]["revogada"], true);

        // Instalação nova: pede para conectar, sem dizer que o Google recusou.
        r.status["account"] = json!("none");
        let s = build(&r, &app, None, now, "");
        assert_eq!(s.estado, "desconectado");
        assert_eq!(s.avisos[0]["revogada"], false);

        r.servico = false;
        assert_eq!(build(&r, &app, None, now, "").estado, "sem_servico");
    }

    #[test]
    fn notices_respect_dismissal_and_age() {
        let mut r = raw();
        let day = 86_400_000;
        let now = 30 * day;
        r.history = json!([
            { "seq": 5, "ts_ms": now - day, "kind": "recovered", "name": "a.txt", "detail": "/x/a.txt" },
            { "seq": 4, "ts_ms": now - 8 * day, "kind": "conflict", "name": "b.md", "detail": "b (conflito).md" },
            { "seq": 3, "ts_ms": now - day, "kind": "conflict", "name": "c.md", "detail": "c (conflito).md" },
            { "seq": 2, "ts_ms": now - day, "kind": "uploaded", "name": "d", "bytes": 3 }
        ]);
        let mut app = AppPrefs::default();
        let s = build(&r, &app, None, now, "");
        let tipos: Vec<_> = s
            .avisos
            .iter()
            .map(|a| a["tipo"].as_str().unwrap())
            .collect();
        assert_eq!(tipos, vec!["recuperacao", "conflito"]);
        assert_eq!(s.historico.len(), 4);
        app.dispensados.push(5);
        let s = build(&r, &app, None, now, "");
        assert_eq!(s.avisos.len(), 1);
    }

    #[test]
    fn update_notice_can_be_turned_off_or_dismissed() {
        let u = UpdateInfo {
            version: "0.2.0".into(),
            url: "https://github.com/x".into(),
            sha256_url: None,
        };
        let mut app = AppPrefs::default();
        assert_eq!(build(&raw(), &app, Some(&u), 0, "").avisos.len(), 1);
        app.versao_dispensada = Some("0.2.0".into());
        assert!(build(&raw(), &app, Some(&u), 0, "").avisos.is_empty());
        app.versao_dispensada = None;
        app.avisar_versao = false;
        assert!(build(&raw(), &app, Some(&u), 0, "").avisos.is_empty());
    }
}
