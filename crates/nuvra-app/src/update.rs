//! Versão nova: consulta as versões publicadas no GitHub do projeto e, quando o usuário clica em
//! "Atualizar agora", baixa o instalador oficial e confere o SHA-256 antes de entregar ao sistema.
//!
//! Os pedidos levam só o necessário para o GitHub responder (endereço, `User-Agent` com o nome e
//! a versão do app). Como toda conexão, o GitHub vê o IP e o horário. Nada é baixado nem
//! instalado sem o clique do usuário.

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

pub const REPO: &str = "MatheusLarcher/Nuvra";
/// Teto do instalador baixado (o .deb tem poucos MB; acima disso algo está errado).
const MAX_DEB: u64 = 200 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateInfo {
    pub version: String,
    /// Link do instalador (.deb) ou da página da versão. Sempre dentro do repositório oficial.
    pub url: String,
    /// Link do `.sha256` publicado junto do instalador. Sem ele, não dá para instalar pelo app.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256_url: Option<String>,
}

impl UpdateInfo {
    /// Dá para instalar pelo app (instalador .deb + soma publicada)?
    pub fn installable(&self) -> bool {
        self.url.ends_with(".deb") && self.sha256_url.is_some()
    }
}

fn parse_version(s: &str) -> Option<Vec<u64>> {
    let core = s.trim().trim_start_matches('v');
    let core = core.split(['-', '+']).next()?;
    let parts: Option<Vec<u64>> = core.split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| !p.is_empty() && p.len() <= 4)
}

/// `latest` é mais nova que `current`? (tags de teste `-beta` não contam como novas)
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

/// Interpreta uma versão publicada. Rascunho nunca conta; versão marcada como pré-lançamento
/// conta (todas as versões 0.x do Nuvra saem assim), desde que a tag não tenha sufixo `-beta`.
pub fn from_release_json(current: &str, v: &serde_json::Value) -> Option<UpdateInfo> {
    if v["draft"].as_bool() == Some(true) {
        return None;
    }
    let tag = v["tag_name"].as_str()?;
    if !is_newer(current, tag) {
        return None;
    }
    let assets: Vec<&str> = v["assets"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x["browser_download_url"].as_str())
                .filter(|u| trusted_url(u))
                .collect()
        })
        .unwrap_or_default();
    let deb = assets
        .iter()
        .copied()
        .find(|u| u.ends_with(".deb") && u.contains("amd64"));
    let sha256_url = deb.and_then(|d| {
        let want = format!("{d}.sha256");
        assets.iter().find(|u| **u == want).map(|u| (*u).to_owned())
    });
    let page = v["html_url"].as_str().filter(|u| trusted_url(u));
    let url = deb.or(page)?;
    Some(UpdateInfo {
        version: tag.trim_start_matches('v').to_owned(),
        url: url.to_owned(),
        sha256_url,
    })
}

/// Escolhe a versão mais nova da lista de `releases` (a API devolve da mais recente para a mais
/// antiga, mas a ordem não é garantida: compara pelos números).
pub fn from_releases_json(current: &str, v: &serde_json::Value) -> Option<UpdateInfo> {
    v.as_array()?
        .iter()
        .filter_map(|r| from_release_json(current, r))
        .max_by(|a, b| parse_version(&a.version).cmp(&parse_version(&b.version)))
}

fn agent(secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(secs)))
        .build()
        .new_agent()
}

/// Consulta o GitHub (rede). Erro = sem aviso; nunca bloqueia o app.
///
/// Usa a lista de versões, não `releases/latest`: esse endereço ignora versões marcadas como
/// pré-lançamento e responde 404 quando só existem elas.
pub fn check(current: &str) -> Result<Option<UpdateInfo>, String> {
    let mut resp = agent(15)
        .get(&format!(
            "https://api.github.com/repos/{REPO}/releases?per_page=20"
        ))
        .header("User-Agent", &format!("Nuvra/{current}"))
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?;
    let text = resp
        .body_mut()
        .with_config()
        .limit(4 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    Ok(from_releases_json(current, &v))
}

/// Lê o arquivo `.sha256` publicado (`<hex>  <nome>`).
pub fn parse_sha256_file(text: &str) -> Option<String> {
    let h = text.split_whitespace().next()?.to_ascii_lowercase();
    (h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())).then_some(h)
}

fn sha256_hex(path: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Confere o arquivo contra a soma publicada; se não bater, apaga o que foi baixado.
pub fn verify(path: &Path, expected: &str) -> Result<(), String> {
    let got = sha256_hex(path)?;
    if got.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        let _ = std::fs::remove_file(path);
        Err("o instalador baixado não confere com o publicado; nada foi instalado".into())
    }
}

/// Baixa o instalador para `dir` (pasta só do usuário) e confere o SHA-256 publicado.
/// Devolve o caminho do .deb pronto para instalar.
pub fn download(info: &UpdateInfo, dir: &Path, current: &str) -> Result<PathBuf, String> {
    let sha_url = info
        .sha256_url
        .as_deref()
        .filter(|u| trusted_url(u))
        .ok_or("esta versão não tem instalador conferível; baixe pela página do GitHub")?;
    if !info.url.ends_with(".deb") || !trusted_url(&info.url) {
        return Err("esta versão não tem instalador .deb oficial".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
    }
    let ua = format!("Nuvra/{current}");
    let ag = agent(600);
    let sha_text = ag
        .get(sha_url)
        .header("User-Agent", &ua)
        .call()
        .map_err(|e| format!("não deu para baixar a soma de conferência: {e}"))?
        .body_mut()
        .with_config()
        .limit(4096)
        .read_to_string()
        .map_err(|e| e.to_string())?;
    let expected = parse_sha256_file(&sha_text).ok_or("soma de conferência publicada inválida")?;

    let dest = dir.join("nuvra-atualizacao.deb");
    let part = dir.join("nuvra-atualizacao.deb.part");
    let mut resp = ag
        .get(&info.url)
        .header("User-Agent", &ua)
        .call()
        .map_err(|e| format!("não deu para baixar o instalador: {e}"))?;
    let mut reader = resp.body_mut().with_config().limit(MAX_DEB).reader();
    let mut out = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    std::io::copy(&mut reader, &mut out).map_err(|e| {
        let _ = std::fs::remove_file(&part);
        format!("download interrompido: {e}")
    })?;
    out.sync_all().map_err(|e| e.to_string())?;
    drop(out);
    verify(&part, &expected)?;
    std::fs::rename(&part, &dest).map_err(|e| e.to_string())?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn deb(v: &str) -> String {
        format!("https://github.com/{REPO}/releases/download/v{v}/nuvra_{v}_amd64.deb")
    }

    fn release(v: &str, pre: bool) -> serde_json::Value {
        json!({ "tag_name": format!("v{v}"), "prerelease": pre, "draft": false,
            "html_url": format!("https://github.com/{REPO}/releases/tag/v{v}"),
            "assets": [{ "browser_download_url": deb(v) },
                       { "browser_download_url": format!("{}.sha256", deb(v)) }] })
    }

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
        let v = json!({ "tag_name": "v0.2.0", "html_url": format!("https://github.com/{REPO}/releases/tag/v0.2.0"),
            "assets": [{ "browser_download_url": deb("0.2.0") }] });
        let u = from_release_json("0.1.0", &v).unwrap();
        assert_eq!(u.url, deb("0.2.0"));
        assert!(!u.installable(), "sem .sha256 não instala pelo app");
        let evil = json!({ "tag_name": "v0.2.0", "html_url": "https://exemplo.invalid/x",
            "assets": [{ "browser_download_url": "https://exemplo.invalid/a_amd64.deb" },
                       { "browser_download_url": "https://exemplo.invalid/a_amd64.deb.sha256" }] });
        assert_eq!(from_release_json("0.1.0", &evil), None);
        assert!(!trusted_url(&format!(
            "https://github.com/{REPO}/releases/../../evil"
        )));
    }

    #[test]
    fn prerelease_counts_draft_does_not() {
        // Era o defeito: todas as versões 0.x saem como pré-lançamento e o app nunca as via.
        let u = from_release_json("0.1.1", &release("0.1.2", true)).unwrap();
        assert_eq!(u.version, "0.1.2");
        assert_eq!(
            u.sha256_url.as_deref(),
            Some(format!("{}.sha256", deb("0.1.2")).as_str())
        );
        assert!(u.installable());
        let mut draft = release("0.1.2", false);
        draft["draft"] = json!(true);
        assert_eq!(from_release_json("0.1.1", &draft), None);
    }

    #[test]
    fn picks_newest_from_list() {
        let list = json!([release("0.1.1", true), release("0.1.3", true), release("0.1.2", false),
            { "tag_name": "v0.9.0-beta.1", "prerelease": true, "html_url": format!("https://github.com/{REPO}/releases/tag/v0.9.0-beta.1") }]);
        assert_eq!(from_releases_json("0.1.1", &list).unwrap().version, "0.1.3");
        assert_eq!(from_releases_json("0.1.3", &list), None);
        assert_eq!(
            from_releases_json("0.1.0", &json!({ "message": "Not Found" })),
            None
        );
    }

    #[test]
    fn sha256_file_and_verify() {
        assert_eq!(parse_sha256_file("lixo"), None);
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("a.deb");
        std::fs::write(&f, b"abc").unwrap();
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(
            parse_sha256_file(&format!("{}  nuvra.deb\n", abc.to_uppercase())).as_deref(),
            Some(abc)
        );
        assert!(verify(&f, abc).is_ok());
        assert!(verify(&f, &"0".repeat(64)).is_err());
        assert!(!f.exists(), "arquivo que não confere é apagado");
    }
}

/// Rede real (rodar à mão: `cargo test -p nuvra-app -- --ignored github_real`).
#[cfg(test)]
mod rede {
    #[test]
    #[ignore]
    fn github_real_acha_baixa_e_confere() {
        let u = super::check("0.1.1").unwrap().expect("há versão mais nova que 0.1.1");
        assert!(u.installable(), "{u:?}");
        let t = tempfile::tempdir().unwrap();
        let deb = super::download(&u, &t.path().join("atualizacao"), "0.1.1").unwrap();
        assert!(std::fs::metadata(&deb).unwrap().len() > 1_000_000);
        println!("versão {} baixada e conferida: {}", u.version, deb.display());
    }
}
