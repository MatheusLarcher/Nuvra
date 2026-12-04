//! Configuração do usuário (`config.json`). Campos ausentes usam o padrão.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Raiz das pastas de provedores. Padrão: `~/Nuvra`.
    pub root: Option<PathBuf>,
    /// Identificador OAuth do app (tipo "app para computador"). Público por natureza;
    /// quem compila o código informa o próprio aqui ou em `NUVRA_GOOGLE_CLIENT_ID` no build.
    pub google_client_id: Option<String>,
    /// "Segredo" do cliente desktop do Google. Não é confidencial (vai em todo binário).
    pub google_client_secret: Option<String>,
    /// Intervalo da consulta de mudanças, em segundos.
    pub poll_seconds: u64,
    /// Dias sem uso para liberar automaticamente arquivos baixados ao abrir (0 = nunca).
    pub auto_release_days: u32,
    /// Montar a pasta ao iniciar o serviço.
    pub mount: bool,
    /// Envios em paralelo.
    pub upload_parallel: usize,
    /// Limite de velocidade de envio em KiB/s (0 = sem limite).
    pub upload_kbps: u64,
    /// Limite de velocidade de download em KiB/s (0 = sem limite).
    pub download_kbps: u64,
    /// Arquivo sem gravação há este tempo (e fechado) é considerado estável para enviar.
    pub settle_ms: u64,
    /// Exclusões em lote acima disto esperam confirmação (ou desfazer) antes de ir à lixeira.
    pub trash_confirm_threshold: usize,
    /// Pasta com mais arquivos que isto, diretamente dentro dela, fica fora do backup.
    pub loose_files_limit: usize,
    /// Nomes de pasta que ficam fora do backup (árvores de programação).
    pub excluded_folder_names: Vec<String>,
    /// Nome desta máquina nas cópias de conflito (padrão: nome do host).
    pub machine_name: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            root: None,
            google_client_id: None,
            google_client_secret: None,
            poll_seconds: 30,
            auto_release_days: 30,
            mount: true,
            upload_parallel: 4,
            upload_kbps: 0,
            download_kbps: 0,
            settle_ms: 2_000,
            trash_confirm_threshold: 50,
            loose_files_limit: 2_000,
            excluded_folder_names: DEFAULT_EXCLUDED_NAMES
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            machine_name: None,
        }
    }
}

/// Pastas de programação que espalham milhares de arquivos em subpastas pequenas.
pub const DEFAULT_EXCLUDED_NAMES: &[&str] = &[
    "node_modules",
    ".git",
    "venv",
    ".venv",
    "__pycache__",
    ".cache",
    "target",
    ".gradle",
    ".tox",
];

impl Config {
    pub fn load(path: &Path) -> std::io::Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| std::io::Error::other(format!("config.json inválido: {e}"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    pub fn root_dir(&self) -> PathBuf {
        match &self.root {
            Some(p) if p.is_absolute() => p.clone(),
            Some(p) => home().join(p),
            None => home().join("Nuvra"),
        }
    }

    /// Pasta montada do Google Drive.
    pub fn google_mount(&self) -> PathBuf {
        self.root_dir().join("Google Drive")
    }

    /// Pasta de recuperação (fora da montagem): alterações não enviadas de arquivos que
    /// sumiram da nuvem.
    pub fn recovery_dir(&self) -> PathBuf {
        self.root_dir().join("Recuperação")
    }

    pub fn machine(&self) -> String {
        if let Some(n) = self
            .machine_name
            .as_deref()
            .filter(|n| !n.trim().is_empty())
        {
            return crate::names::sanitize(n.trim());
        }
        let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
            .ok()
            .map(|h| h.trim().to_owned())
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| "este PC".into());
        crate::names::sanitize(&host)
    }

    pub fn client_id(&self) -> Option<String> {
        self.google_client_id
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| option_env!("NUVRA_GOOGLE_CLIENT_ID").map(str::to_owned))
            .filter(|s| !s.is_empty())
    }

    pub fn client_secret(&self) -> Option<String> {
        self.google_client_secret
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| option_env!("NUVRA_GOOGLE_CLIENT_SECRET").map(str::to_owned))
            .filter(|s| !s.is_empty())
    }
}

/// Alteração de preferências pedida pelo app. Campos ausentes ficam como estão.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrefsPatch {
    pub upload_kbps: Option<u64>,
    pub download_kbps: Option<u64>,
    pub auto_release_days: Option<u32>,
    pub loose_files_limit: Option<usize>,
    pub excluded_folder_names: Option<Vec<String>>,
    pub root: Option<PathBuf>,
}

/// Resultado de aplicar preferências: o que exige reiniciar o serviço para valer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PrefsApplied {
    pub restart_needed: bool,
}

impl PrefsPatch {
    /// Confere e aplica sobre `c`. Valor inválido = erro, nada muda.
    pub fn apply(&self, c: &mut Config) -> Result<PrefsApplied, String> {
        let mut next = c.clone();
        let mut restart = false;
        if let Some(v) = self.upload_kbps {
            next.upload_kbps = v.min(10_000_000);
        }
        if let Some(v) = self.download_kbps {
            next.download_kbps = v.min(10_000_000);
        }
        if let Some(v) = self.auto_release_days {
            if v > 3650 {
                return Err("dias sem uso: use de 1 a 3650 (0 desliga)".into());
            }
            next.auto_release_days = v;
        }
        if let Some(v) = self.loose_files_limit {
            if v == 0 {
                return Err("limite de arquivos soltos precisa ser pelo menos 1".into());
            }
            restart |= v != c.loose_files_limit;
            next.loose_files_limit = v;
        }
        if let Some(names) = &self.excluded_folder_names {
            let mut out: Vec<String> = Vec::new();
            for n in names {
                let n = n.trim();
                if n.is_empty() || n.contains('/') || n == "." || n == ".." {
                    return Err(format!("nome de pasta inválido: {n:?}"));
                }
                if !out.iter().any(|x| x == n) {
                    out.push(n.to_owned());
                }
            }
            restart |= out != c.excluded_folder_names;
            next.excluded_folder_names = out;
        }
        if let Some(r) = &self.root {
            if !r.is_absolute() {
                return Err("a pasta precisa ser um caminho completo".into());
            }
            restart |= c.root.as_ref() != Some(r);
            next.root = Some(r.clone());
        }
        *c = next;
        Ok(PrefsApplied {
            restart_needed: restart,
        })
    }
}

impl Config {
    /// Grava de forma atômica (arquivo temporário + rename), legível só pelo usuário.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let tmp = path.with_extension("json.tmp");
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)?;
        if let Some(dir) = path.parent() {
            std::fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_validates_and_flags_restart() {
        let mut c = Config::default();
        let p = PrefsPatch {
            upload_kbps: Some(512),
            auto_release_days: Some(0),
            ..Default::default()
        };
        assert_eq!(
            p.apply(&mut c).unwrap(),
            PrefsApplied {
                restart_needed: false
            }
        );
        assert_eq!((c.upload_kbps, c.auto_release_days), (512, 0));

        let bad = PrefsPatch {
            excluded_folder_names: Some(vec!["a/b".into()]),
            upload_kbps: Some(1),
            ..Default::default()
        };
        assert!(bad.apply(&mut c).is_err());
        assert_eq!(c.upload_kbps, 512, "erro não muda nada");

        let names = PrefsPatch {
            excluded_folder_names: Some(vec![" build ".into(), "build".into()]),
            ..Default::default()
        };
        assert!(names.apply(&mut c).unwrap().restart_needed);
        assert_eq!(c.excluded_folder_names, vec!["build".to_owned()]);
        assert!(
            PrefsPatch {
                root: Some("rel".into()),
                ..Default::default()
            }
            .apply(&mut c)
            .is_err()
        );
    }

    #[test]
    fn save_is_private_and_roundtrips() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("config.json");
        let c = Config {
            download_kbps: 77,
            ..Default::default()
        };
        c.save(&p).unwrap();
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(Config::load(&p).unwrap().download_kbps, 77);
    }
}
