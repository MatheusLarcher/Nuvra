//! Onde o Nuvra guarda estado, credencial, cache e socket.
//!
//! - dados (`$XDG_DATA_HOME/nuvra`, 700): `state.db`, `token.json` (600), `cache/`, `nuvra.lock`
//! - configuração (`$XDG_CONFIG_HOME/nuvra`, 700): `config.json`
//! - execução (`$XDG_RUNTIME_DIR/nuvra`, 700): `nuvra.sock` (600)
//!
//! `NUVRA_HOME` concentra tudo num diretório (testes e instâncias isoladas).

use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Paths {
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
    pub runtime_dir: PathBuf,
}

impl Paths {
    /// Resolve pelos padrões XDG (ou `NUVRA_HOME`).
    pub fn from_env() -> io::Result<Self> {
        if let Some(home) = std::env::var_os("NUVRA_HOME") {
            return Ok(Self::under(Path::new(&home)));
        }
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME não definido"))?;
        let xdg = |var: &str, fallback: &str| -> PathBuf {
            std::env::var_os(var)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(fallback))
        };
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| xdg("XDG_STATE_HOME", ".local/state"));
        Ok(Self {
            data_dir: xdg("XDG_DATA_HOME", ".local/share").join("nuvra"),
            config_dir: xdg("XDG_CONFIG_HOME", ".config").join("nuvra"),
            runtime_dir: runtime.join("nuvra"),
        })
    }

    pub fn under(root: &Path) -> Self {
        Self {
            data_dir: root.join("data"),
            config_dir: root.join("config"),
            runtime_dir: root.join("run"),
        }
    }

    pub fn db(&self) -> PathBuf {
        self.data_dir.join("state.db")
    }
    pub fn token(&self) -> PathBuf {
        self.data_dir.join("token.json")
    }
    pub fn cache_dir(&self) -> PathBuf {
        self.data_dir.join("cache")
    }
    pub fn lock(&self) -> PathBuf {
        self.data_dir.join("nuvra.lock")
    }
    pub fn config(&self) -> PathBuf {
        self.config_dir.join("config.json")
    }
    pub fn socket(&self) -> PathBuf {
        self.runtime_dir.join("nuvra.sock")
    }

    /// Cria os diretórios privados (700). Diretório existente de outro dono é recusado.
    pub fn ensure(&self) -> io::Result<()> {
        for d in [
            &self.data_dir,
            &self.config_dir,
            &self.runtime_dir,
            &self.cache_dir(),
        ] {
            ensure_private_dir(d)?;
        }
        Ok(())
    }
}

/// Garante diretório com permissão 700 e dono igual ao usuário atual.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let meta = fs::symlink_metadata(dir)?;
    if !meta.is_dir() {
        return Err(io::Error::other(format!(
            "{} não é um diretório",
            dir.display()
        )));
    }
    // SAFETY: getuid não tem pré-condições.
    let uid = unsafe { libc::getuid() };
    if meta.uid() != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} pertence a outro usuário", dir.display()),
        ));
    }
    if meta.mode() & 0o777 != 0o700 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Grava um arquivo privado (600) de forma atômica: temporário + fsync + rename + fsync do diretório.
pub fn write_private_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("caminho sem diretório"))?;
    ensure_private_dir(dir)?;
    let tmp = dir.join(format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("arquivo"),
        std::process::id()
    ));
    {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.set_permissions(fs::Permissions::from_mode(0o600))?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_dirs_and_files() {
        let t = tempfile::tempdir().unwrap();
        let p = Paths::under(t.path());
        p.ensure().unwrap();
        for d in [&p.data_dir, &p.config_dir, &p.runtime_dir, &p.cache_dir()] {
            assert_eq!(fs::metadata(d).unwrap().mode() & 0o777, 0o700);
        }
        fs::set_permissions(&p.data_dir, fs::Permissions::from_mode(0o755)).unwrap();
        p.ensure().unwrap();
        assert_eq!(fs::metadata(&p.data_dir).unwrap().mode() & 0o777, 0o700);
        write_private_atomic(&p.token(), b"{}").unwrap();
        assert_eq!(fs::metadata(p.token()).unwrap().mode() & 0o777, 0o600);
    }
}
