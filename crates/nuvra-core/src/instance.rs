//! Instância única por diretório de dados (`flock` exclusivo e não bloqueante).

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// Mantém o lock enquanto existir. O kernel solta o lock se o processo morrer.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("outra instância do Nuvra já está rodando para este usuário")]
    AlreadyRunning,
    #[error("não foi possível criar o arquivo de lock: {0}")]
    Io(#[from] io::Error),
}

impl InstanceLock {
    pub fn acquire(path: &Path) -> Result<Self, LockError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        // SAFETY: descritor válido enquanto `file` existir.
        let r = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if r != 0 {
            let err = io::Error::last_os_error();
            return match err.raw_os_error() {
                Some(libc::EWOULDBLOCK) => Err(LockError::AlreadyRunning),
                _ => Err(LockError::Io(err)),
            };
        }
        Ok(Self { _file: file })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_instance_is_refused_until_first_exits() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("nuvra.lock");
        let a = InstanceLock::acquire(&p).unwrap();
        assert!(matches!(
            InstanceLock::acquire(&p),
            Err(LockError::AlreadyRunning)
        ));
        drop(a);
        InstanceLock::acquire(&p).unwrap();
    }
}
