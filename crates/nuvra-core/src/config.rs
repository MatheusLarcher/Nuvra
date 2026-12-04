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
        }
    }
}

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

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}
