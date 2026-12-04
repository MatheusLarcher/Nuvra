//! Preferências que são só do app (`~/.config/nuvra/app.json`): iniciar com o sistema,
//! aviso de versão e avisos já dispensados. As do serviço ficam no `config.json` dele.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppPrefs {
    /// Serviço e app sobem no login (ligado por padrão).
    pub iniciar_sistema: bool,
    /// Consulta a página de versões do GitHub (ligado por padrão).
    pub avisar_versao: bool,
    /// Eventos de recuperação/conflito que o usuário já viu (por número de sequência).
    pub dispensados: Vec<i64>,
    /// Versão nova que o usuário pediu para não lembrar.
    pub versao_dispensada: Option<String>,
}

impl Default for AppPrefs {
    fn default() -> Self {
        Self {
            iniciar_sistema: true,
            avisar_versao: true,
            dispensados: Vec::new(),
            versao_dispensada: None,
        }
    }
}

const MAX_DISMISSED: usize = 500;

impl AppPrefs {
    pub fn path(config_dir: &Path) -> PathBuf {
        config_dir.join("app.json")
    }

    /// Arquivo ausente ou ilegível = padrão (o app nunca deixa de abrir por isso).
    pub fn load(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            nuvra_core::paths::ensure_private_dir(dir)?;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        nuvra_core::paths::write_private_atomic(path, &bytes)
    }

    pub fn dismiss(&mut self, seq: i64) {
        if !self.dispensados.contains(&seq) {
            self.dispensados.push(seq);
        }
        if self.dispensados.len() > MAX_DISMISSED {
            let cut = self.dispensados.len() - MAX_DISMISSED;
            self.dispensados.drain(..cut);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_on_and_roundtrip() {
        let t = tempfile::tempdir().unwrap();
        let p = AppPrefs::path(&t.path().join("cfg"));
        let mut a = AppPrefs::load(&p);
        assert!(a.iniciar_sistema && a.avisar_versao);
        for i in 0..600 {
            a.dismiss(i);
        }
        a.dismiss(599);
        assert_eq!(a.dispensados.len(), 500);
        assert_eq!(a.dispensados[0], 100);
        a.save(&p).unwrap();
        assert_eq!(AppPrefs::load(&p), a);
        std::fs::write(&p, b"lixo").unwrap();
        assert_eq!(AppPrefs::load(&p), AppPrefs::default());
    }
}
