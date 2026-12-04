//! Para onde vão as cópias locais que saem da pasta. Nada é apagado direto:
//!
//! - cópia limpa de arquivo apagado na nuvem → lixeira do computador (padrão freedesktop,
//!   a mesma do Dolphin, restaurável por lá);
//! - alteração ainda não enviada de arquivo que sumiu da nuvem → pasta de recuperação, fora
//!   da montagem.
//!
//! Mover falhou (disco cheio, lixeira indisponível)? O erro sobe e o chamador mantém o
//! arquivo onde está: nunca "segue sem a cópia".

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Disposal {
    /// Raiz da lixeira (`$XDG_DATA_HOME/Trash`).
    pub trash_root: PathBuf,
    /// Pasta de recuperação (ex.: `~/Nuvra/Recuperação`).
    pub recovery_dir: PathBuf,
}

impl Disposal {
    /// Lixeira do usuário pelas variáveis XDG.
    pub fn home_trash() -> PathBuf {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/"));
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(".local/share"))
            .join("Trash")
    }

    /// Manda `src` para a lixeira, registrando `original` como caminho de restauração.
    pub fn to_trash(&self, src: &Path, original: &Path) -> io::Result<PathBuf> {
        let files = self.trash_root.join("files");
        let info = self.trash_root.join("info");
        fs::create_dir_all(&files)?;
        fs::create_dir_all(&info)?;
        let base = original
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "arquivo".into());
        // O nome é reservado criando o .trashinfo com O_EXCL (regra do padrão).
        for n in 1..10_000u32 {
            let name = if n == 1 {
                base.clone()
            } else {
                crate::names::with_suffix(&base, n)
            };
            let info_path = info.join(format!("{name}.trashinfo"));
            let mut f = match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&info_path)
            {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            };
            let dest = files.join(&name);
            if dest.exists() {
                drop(f);
                let _ = fs::remove_file(&info_path);
                continue;
            }
            let body = format!(
                "[Trash Info]\nPath={}\nDeletionDate={}\n",
                percent_encode(&original.to_string_lossy()),
                local_timestamp()
            );
            let res = f.write_all(body.as_bytes()).and_then(|_| f.sync_all());
            if let Err(e) = res.and_then(|_| move_file(src, &dest)) {
                let _ = fs::remove_file(&info_path);
                return Err(e);
            }
            return Ok(dest);
        }
        Err(io::Error::other("lixeira cheia de nomes iguais"))
    }

    /// Guarda `src` na pasta de recuperação, em subpasta do dia, sem sobrescrever nada.
    pub fn to_recovery(&self, src: &Path, name: &str) -> io::Result<PathBuf> {
        let day = local_timestamp()[..10].to_owned();
        let dir = self.recovery_dir.join(day);
        fs::create_dir_all(&dir)?;
        let name = crate::names::sanitize(name);
        for n in 1..10_000u32 {
            let cand = if n == 1 {
                name.clone()
            } else {
                crate::names::with_suffix(&name, n)
            };
            let dest = dir.join(&cand);
            // Reserva o nome antes de mover (create_new), para nunca sobrescrever.
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&dest)
            {
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
            if let Err(e) = move_file(src, &dest) {
                let _ = fs::remove_file(&dest);
                return Err(e);
            }
            return Ok(dest);
        }
        Err(io::Error::other(
            "pasta de recuperação cheia de nomes iguais",
        ))
    }
}

/// Move com `rename`; entre sistemas de arquivos diferentes, copia, sincroniza e só então
/// remove a origem.
pub fn move_file(src: &Path, dst: &Path) -> io::Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => {}
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            let mut from = File::open(src)?;
            let mut to = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(dst)?;
            io::copy(&mut from, &mut to)?;
            to.sync_all()?;
            fs::remove_file(src)?;
        }
        Err(e) => return Err(e),
    }
    if let Some(d) = dst.parent() {
        if let Ok(f) = File::open(d) {
            let _ = f.sync_all();
        }
    }
    Ok(())
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `AAAA-MM-DDTHH:MM:SS` no fuso local.
pub fn local_timestamp() -> String {
    // SAFETY: time/localtime_r com ponteiros válidos e locais.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trash_keeps_file_and_info_without_overwriting() {
        let t = tempfile::tempdir().unwrap();
        let d = Disposal {
            trash_root: t.path().join("Trash"),
            recovery_dir: t.path().join("Rec"),
        };
        for content in ["um", "dois"] {
            let src = t.path().join("c");
            fs::write(&src, content).unwrap();
            d.to_trash(&src, Path::new("/home/u/Nuvra/Google Drive/a b.txt"))
                .unwrap();
            assert!(!src.exists());
        }
        let files = t.path().join("Trash/files");
        assert_eq!(fs::read_to_string(files.join("a b.txt")).unwrap(), "um");
        assert_eq!(
            fs::read_to_string(files.join("a b (2).txt")).unwrap(),
            "dois"
        );
        let info = fs::read_to_string(t.path().join("Trash/info/a b.txt.trashinfo")).unwrap();
        assert!(info.contains("Path=/home/u/Nuvra/Google%20Drive/a%20b.txt"));

        let src = t.path().join("r");
        fs::write(&src, "alterado").unwrap();
        let p = d.to_recovery(&src, "rel.pdf").unwrap();
        assert_eq!(fs::read_to_string(p).unwrap(), "alterado");
    }

    #[test]
    fn disk_full_while_moving_keeps_source() {
        // /dev/full: outro sistema de arquivos (vira cópia) e toda escrita dá ENOSPC.
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("c");
        fs::write(&src, "dado importante").unwrap();
        let err = move_file(&src, Path::new("/dev/full")).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(libc::ENOSPC), "{err}");
        assert_eq!(fs::read_to_string(&src).unwrap(), "dado importante");
    }

    #[test]
    fn failing_trash_keeps_source() {
        let t = tempfile::tempdir().unwrap();
        // Raiz da lixeira é um arquivo: impossível criar `files/`.
        fs::write(t.path().join("Trash"), "x").unwrap();
        let d = Disposal {
            trash_root: t.path().join("Trash"),
            recovery_dir: t.path().join("Trash/sub"),
        };
        let src = t.path().join("c");
        fs::write(&src, "dado").unwrap();
        assert!(d.to_trash(&src, Path::new("/x/a.txt")).is_err());
        assert!(d.to_recovery(&src, "a.txt").is_err());
        assert_eq!(fs::read_to_string(&src).unwrap(), "dado");
    }
}
