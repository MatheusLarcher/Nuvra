//! Aviso de versão nova: consulta a última versão publicada no GitHub do projeto.
//!
//! O pedido leva só o necessário para o GitHub responder (endereço da API, `User-Agent` com o
//! nome e a versão do app). Como toda conexão, o GitHub vê o IP e o horário. Nada é baixado nem
//! executado: o app só mostra o aviso e, se o usuário clicar, abre o link no navegador.

use serde::Serialize;

pub const REPO: &str = "MatheusLarcher/Nuvra";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateInfo {
    pub version: String,
    /// Link do instalador (.deb) ou da página da versão. Sempre dentro do repositório oficial.
    pub url: String,
}

fn parse_version(s: &str) -> Option<Vec<u64>> {
    let core = s.trim().trim_start_matches('v');
    let core = core.split(['-', '+']).next()?;
    let parts: Option<Vec<u64>> = core.split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| !p.is_empty() && p.len() <= 4)
}

/// `latest` é mais nova que `current`? (pré-versões `-beta` não contam como novas)
pub fn is_newer(current: &str, latest: &str) -> bool {
    if latest.contains('-') {
        return false;
    }
    match (parse_version(current), parse_version(latest)) {
        (Some(mut a), Some(mut b)) => {
            let n = a.len().max(b.len());
            a.resize(n, 0);
            b.resize(n, 0);
            b > a
        }
        _ => false,
    }
}

/// Só aceita link do repositório oficial (nunca abre endereço arbitrário vindo da rede).
pub fn trusted_url(url: &str) -> bool {
    let ok_prefix = [
        format!("https://github.com/{REPO}/releases/"),
        format!("https://github.com/{REPO}/releases"),
    ];
    ok_prefix.iter().any(|p| url.starts_with(p.as_str()))
        && !url.contains("..")
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Interpreta a resposta de `releases/latest`.
pub fn from_release_json(current: &str, v: &serde_json::Value) -> Option<UpdateInfo> {
    if v["draft"].as_bool() == Some(true) || v["prerelease"].as_bool() == Some(true) {
        return None;
    }
    let tag = v["tag_name"].as_str()?;
    if !is_newer(current, tag) {
        return None;
    }
    let deb = v["assets"].as_array().and_then(|a| {
        a.iter()
            .filter_map(|x| x["browser_download_url"].as_str())
            .find(|u| u.ends_with(".deb") && u.contains("amd64"))
    });
    let page = v["html_url"].as_str();
    let url = deb.or(page).filter(|u| trusted_url(u))?;
    Some(UpdateInfo {
        version: tag.trim_start_matches('v').to_owned(),
        url: url.to_owned(),
    })
}

/// Consulta o GitHub (rede). Erro = sem aviso; nunca bloqueia o app.
pub fn check(current: &str) -> Result<Option<UpdateInfo>, String> {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(15)))
        .build()
        .new_agent();
    let mut resp = agent
        .get(&format!(
            "https://api.github.com/repos/{REPO}/releases/latest"
        ))
        .header("User-Agent", &format!("Nuvra/{current}"))
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?;
    let text = resp
        .body_mut()
        .with_config()
        .limit(2 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    Ok(from_release_json(current, &v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn versions() {
        assert!(is_newer("0.1.0", "v0.2.0"));
        assert!(is_newer("0.1.0", "0.1.1"));
        assert!(is_newer("0.9", "0.10.0"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.2.0", "0.1.9"));
        assert!(!is_newer("0.1.0", "0.2.0-beta.1"));
        assert!(!is_newer("0.1.0", "lixo"));
    }

    #[test]
    fn only_official_links() {
        let base =
            format!("https://github.com/{REPO}/releases/download/v0.2.0/nuvra_0.2.0_amd64.deb");
        let v = json!({ "tag_name": "v0.2.0", "html_url": format!("https://github.com/{REPO}/releases/tag/v0.2.0"),
            "assets": [{ "browser_download_url": base }] });
        assert_eq!(from_release_json("0.1.0", &v).unwrap().url, base);
        let evil = json!({ "tag_name": "v0.2.0", "html_url": "https://exemplo.invalid/x",
            "assets": [{ "browser_download_url": "https://exemplo.invalid/a_amd64.deb" }] });
        assert_eq!(from_release_json("0.1.0", &evil), None);
        let pre = json!({ "tag_name": "v0.2.0", "prerelease": true, "html_url": format!("https://github.com/{REPO}/releases/tag/v0.2.0") });
        assert_eq!(from_release_json("0.1.0", &pre), None);
        assert!(!trusted_url(&format!(
            "https://github.com/{REPO}/releases/../../evil"
        )));
    }
}
