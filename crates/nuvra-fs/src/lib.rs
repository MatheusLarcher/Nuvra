//! Pasta montada do Nuvra (FUSE).
//!
//! - `readdir`/`stat` respondem só com o índice local: nenhum byte é baixado para listar.
//! - Abrir um arquivo só na nuvem baixa a primeira parte na hora (o programa começa a ler)
//!   e o resto em segundo plano; leituras pedem primeiro as partes que precisam.
//! - Documentos do Google e atalhos aparecem como `.desktop` (tipo Link) que abre o Drive
//!   no navegador. O conteúdo é gerado aqui, com URL montada a partir do ID validado.
//! - Miniaturizadores e indexadores não recebem conteúdo de arquivo só na nuvem (evita o
//!   download em massa que trava o Dolphin). A identificação pelo processo é heurística de
//!   desempenho, não controle de segurança.
//! - Nesta etapa a montagem é só leitura: gravar entra com a fila de envio.

use fuser::{
    AccessFlags, Config, Errno, FileAttr, FileHandle, FileType, Filesystem, FopenFlags, Generation,
    INodeNo, LockOwner, MountOption, OpenAccMode, OpenFlags, ReplyAttr, ReplyData, ReplyDirectory,
    ReplyEmpty, ReplyEntry, ReplyOpen, ReplyStatfs, Request,
};
use nuvra_core::cache::{Cache, CacheError};
use nuvra_core::db::Db;
use nuvra_core::model::{Item, ItemKind};
use nuvra_core::provider::ProviderError;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TTL: Duration = Duration::from_secs(1);
pub const FS_NAME: &str = "nuvra";

/// Entrada de diretório já resolvida (inode, tipo, nome).
type DirEntry = (u64, FileType, String);

pub struct NuvraFs {
    db: Arc<Db>,
    cache: Arc<Cache>,
    uid: u32,
    gid: u32,
    dirs: Mutex<HashMap<u64, Vec<DirEntry>>>,
    next_fh: AtomicU64,
    is_background_reader: fn(u32) -> bool,
}

impl NuvraFs {
    pub fn new(db: Arc<Db>, cache: Arc<Cache>) -> Self {
        // SAFETY: getuid/getgid não têm pré-condições.
        let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
        Self {
            db,
            cache,
            uid,
            gid,
            dirs: Mutex::new(HashMap::new()),
            next_fh: AtomicU64::new(1),
            is_background_reader,
        }
    }

    /// Troca a detecção de leitor automático (testes simulam um miniaturizador).
    pub fn with_reader_policy(mut self, f: fn(u32) -> bool) -> Self {
        self.is_background_reader = f;
        self
    }

    fn root(&self) -> Option<Item> {
        let id = self.db.meta_get("root_id").ok().flatten()?;
        self.db.item(&id).ok().flatten()
    }

    fn item(&self, ino: INodeNo) -> Option<Item> {
        if ino == INodeNo::ROOT {
            return self.root();
        }
        self.db.item_by_ino(ino.0).ok().flatten()
    }

    fn attr(&self, it: &Item) -> FileAttr {
        let mtime = UNIX_EPOCH + Duration::from_millis(it.mtime_ms.max(0) as u64);
        let (kind, perm, size, nlink) = match it.kind {
            ItemKind::Folder => (FileType::Directory, 0o755, 0, 2),
            ItemKind::File => (FileType::RegularFile, 0o644, it.size, 1),
            ItemKind::Link => (
                FileType::RegularFile,
                0o444,
                desktop_entry(it).len() as u64,
                1,
            ),
        };
        // Só na nuvem ocupa 0 blocos (du mostra o que está de fato na máquina).
        let blocks = if it.kind == ItemKind::File && self.cache.is_local(it) {
            size.div_ceil(512)
        } else {
            0
        };
        FileAttr {
            ino: INodeNo(if it.parent_id.is_none() { 1 } else { it.ino }),
            size,
            blocks,
            atime: mtime,
            mtime,
            ctime: mtime,
            crtime: mtime,
            kind,
            perm,
            nlink,
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
    }

    fn empty_root_attr(&self) -> FileAttr {
        FileAttr {
            ino: INodeNo::ROOT,
            size: 0,
            blocks: 0,
            atime: SystemTime::now(),
            mtime: SystemTime::now(),
            ctime: SystemTime::now(),
            crtime: SystemTime::now(),
            kind: FileType::Directory,
            perm: 0o755,
            nlink: 2,
            uid: self.uid,
            gid: self.gid,
            rdev: 0,
            blksize: 4096,
            flags: 0,
        }
    }
}

/// `.desktop` do tipo Link: abre o arquivo no Drive pelo navegador. Nada remoto é executado.
pub fn desktop_entry(it: &Item) -> Vec<u8> {
    let target = it
        .link_target
        .as_deref()
        .filter(|t| {
            !t.is_empty()
                && t.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .unwrap_or("");
    let name: String = it.remote_name.chars().filter(|c| !c.is_control()).collect();
    let icon = match it.mime.as_str() {
        "application/vnd.google-apps.document" => "x-office-document",
        "application/vnd.google-apps.spreadsheet" => "x-office-spreadsheet",
        "application/vnd.google-apps.presentation" => "x-office-presentation",
        "application/vnd.google-apps.drawing" => "x-office-drawing",
        _ => "folder-gdrive",
    };
    format!(
        "[Desktop Entry]\nType=Link\nName={name}\nIcon={icon}\nURL=https://drive.google.com/open?id={target}\n"
    )
    .into_bytes()
}

/// Processo é miniaturizador ou indexador? (Dolphin/KIO, Baloo, GNOME/Tracker)
pub fn is_background_reader(pid: u32) -> bool {
    let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    let comm = comm.trim();
    if comm.starts_with("baloo_file")
        || comm.starts_with("tracker-")
        || comm.starts_with("localsearch")
    {
        return true;
    }
    let cmd = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let cmd = String::from_utf8_lossy(&cmd).to_lowercase();
    comm.contains("thumbnail") || cmd.contains("thumbnail") || cmd.contains("baloo_file")
}

fn errno(e: &CacheError) -> Errno {
    match e {
        CacheError::Provider(ProviderError::Offline) => Errno::from_i32(libc::ENETUNREACH),
        CacheError::Provider(ProviderError::Disconnected) => Errno::EACCES,
        CacheError::Provider(ProviderError::NotFound) => Errno::ENOENT,
        CacheError::Provider(ProviderError::Forbidden(_)) => Errno::EACCES,
        CacheError::Io(e) if e.raw_os_error() == Some(libc::ENOSPC) => Errno::ENOSPC,
        _ => Errno::EIO,
    }
}

impl Filesystem for NuvraFs {
    fn lookup(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let (Some(p), Some(name)) = (self.item(parent), name.to_str()) else {
            return reply.error(Errno::ENOENT);
        };
        match self.db.lookup(&p.id, name) {
            Ok(Some(it)) => reply.entry(&TTL, &self.attr(&it), Generation(0)),
            _ => reply.error(Errno::ENOENT),
        }
    }

    fn getattr(&self, _req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        match self.item(ino) {
            Some(it) => reply.attr(&TTL, &self.attr(&it)),
            None if ino == INodeNo::ROOT => reply.attr(&TTL, &self.empty_root_attr()),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn opendir(&self, _req: &Request, ino: INodeNo, _flags: OpenFlags, reply: ReplyOpen) {
        let mut entries: Vec<DirEntry> = vec![(ino.0, FileType::Directory, ".".into())];
        let item = self.item(ino);
        let parent_ino = match &item {
            Some(it) => it
                .parent_id
                .as_deref()
                .and_then(|p| self.db.item(p).ok().flatten())
                .map(|p| if p.parent_id.is_none() { 1 } else { p.ino })
                .unwrap_or(1),
            None => 1,
        };
        entries.push((parent_ino, FileType::Directory, "..".into()));
        match item {
            Some(it) if it.kind == ItemKind::Folder => {
                for c in self.db.children(&it.id).unwrap_or_default() {
                    let kind = if c.kind == ItemKind::Folder {
                        FileType::Directory
                    } else {
                        FileType::RegularFile
                    };
                    entries.push((c.ino, kind, c.local_name));
                }
            }
            Some(_) => return reply.error(Errno::ENOTDIR),
            None if ino == INodeNo::ROOT => {}
            None => return reply.error(Errno::ENOENT),
        }
        let fh = self.next_fh.fetch_add(1, Ordering::Relaxed);
        self.dirs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(fh, entries);
        reply.opened(FileHandle(fh), FopenFlags::empty());
    }

    fn readdir(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let dirs = self.dirs.lock().unwrap_or_else(|p| p.into_inner());
        let Some(entries) = dirs.get(&fh.0) else {
            return reply.error(Errno::EBADF);
        };
        for (i, (ino, kind, name)) in entries.iter().enumerate().skip(offset as usize) {
            if reply.add(INodeNo(*ino), (i + 1) as u64, *kind, name) {
                break;
            }
        }
        reply.ok();
    }

    fn releasedir(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        reply: ReplyEmpty,
    ) {
        self.dirs
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&fh.0);
        reply.ok();
    }

    fn open(&self, req: &Request, ino: INodeNo, flags: OpenFlags, _kill: bool, reply: ReplyOpen) {
        if !matches!(flags.acc_mode(), OpenAccMode::O_RDONLY) {
            return reply.error(Errno::EROFS);
        }
        let Some(it) = self.item(ino) else {
            return reply.error(Errno::ENOENT);
        };
        match it.kind {
            ItemKind::Folder => return reply.error(Errno::EISDIR),
            ItemKind::Link => return reply.opened(FileHandle(0), FopenFlags::empty()),
            ItemKind::File => {}
        }
        if !self.cache.is_local(&it) {
            if (self.is_background_reader)(req.pid()) {
                // Sem miniatura/indexação de arquivo só na nuvem.
                return reply.error(Errno::EACCES);
            }
            // O começo chega antes (o programa já pode ler); o resto em segundo plano.
            if it.size > 0 {
                if let Err(e) = self.cache.read(&it, 0, 1) {
                    let _ = self
                        .db
                        .push_event("open_failed", Some(&it.id), Some(&e.to_string()));
                    return reply.error(errno(&e));
                }
            }
            self.cache.spawn_full_download(it.clone());
        }
        self.cache.touch(&it.id);
        // Conteúdo pode mudar com o índice: sem cache de página do kernel entre aberturas.
        reply.opened(FileHandle(0), FopenFlags::empty());
    }

    fn read(
        &self,
        req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        _lock: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let Some(it) = self.item(ino) else {
            return reply.error(Errno::ENOENT);
        };
        match it.kind {
            ItemKind::Folder => reply.error(Errno::EISDIR),
            ItemKind::Link => {
                let data = desktop_entry(&it);
                let start = (offset as usize).min(data.len());
                let end = (start + size as usize).min(data.len());
                reply.data(&data[start..end]);
            }
            ItemKind::File => {
                if !self.cache.is_local(&it) && (self.is_background_reader)(req.pid()) {
                    return reply.error(Errno::EACCES);
                }
                match self.cache.read(&it, offset, size) {
                    Ok(b) => reply.data(&b),
                    Err(e) => reply.error(errno(&e)),
                }
            }
        }
    }

    fn release(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _flags: OpenFlags,
        _lock: Option<LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        reply.ok();
    }

    fn access(&self, _req: &Request, ino: INodeNo, mask: AccessFlags, reply: ReplyEmpty) {
        if mask.contains(AccessFlags::W_OK) {
            return reply.error(Errno::EROFS);
        }
        match self.item(ino) {
            Some(_) => reply.ok(),
            None if ino == INodeNo::ROOT => reply.ok(),
            None => reply.error(Errno::ENOENT),
        }
    }

    fn statfs(&self, _req: &Request, _ino: INodeNo, reply: ReplyStatfs) {
        let bsize = 4096u64;
        let quota: Option<(u64, u64)> = self
            .db
            .meta_get("quota")
            .ok()
            .flatten()
            .and_then(|q| serde_quota(&q));
        let (limit, usage) = quota.unwrap_or((1 << 50, 0));
        let blocks = limit / bsize;
        let free = limit.saturating_sub(usage) / bsize;
        reply.statfs(blocks, free, free, 0, 0, bsize as u32, 255, bsize as u32);
    }
}

fn serde_quota(s: &str) -> Option<(u64, u64)> {
    let (a, b) = s.split_once(':')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

// ---------------------------------------------------------------- montagem

#[derive(Debug, thiserror::Error)]
pub enum MountError {
    /// O diretório tem arquivos: montar por cima os esconderia.
    #[error("{} já tem arquivos; o Nuvra não monta por cima para não escondê-los", .0.display())]
    NotEmpty(PathBuf),
    #[error("{0}")]
    Io(io::Error),
}

impl From<io::Error> for MountError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// O caminho é ponto de montagem de um sistema `fuse.nuvra`? (montagem velha de queda)
pub fn is_nuvra_mount(path: &Path) -> bool {
    let Ok(info) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return false;
    };
    let target = path.to_string_lossy();
    info.lines().any(|l| {
        let mut parts = l.split(" - ");
        let left = parts.next().unwrap_or("");
        let right = parts.next().unwrap_or("");
        let mp = left
            .split(' ')
            .nth(4)
            .map(unescape_mount)
            .unwrap_or_default();
        // fusermount3: tipo `fuse.nuvra`; mount(2) direto: tipo `fuse`, origem `nuvra`.
        mp == target
            && (right.starts_with(&format!("fuse.{FS_NAME} "))
                || right.starts_with(&format!("fuse {FS_NAME} ")))
    })
}

fn unescape_mount(s: &str) -> String {
    s.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

/// Prepara o ponto de montagem sem esconder nada:
/// - cria se não existe;
/// - desfaz montagem velha do próprio Nuvra (processo anterior caiu);
/// - recusa diretório com conteúdo.
pub fn prepare_mountpoint(path: &Path) -> Result<(), MountError> {
    if is_nuvra_mount(path) {
        detach(path)?;
    }
    match std::fs::read_dir(path) {
        Ok(mut rd) => {
            if rd.next().is_some() {
                return Err(MountError::NotEmpty(path.to_owned()));
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => std::fs::create_dir_all(path)?,
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

/// Desfaz uma montagem velha: `umount2` direto (funciona com privilégio no namespace) e,
/// sem permissão, o `fusermount3 -uz` do sistema.
fn detach(path: &Path) -> Result<(), MountError> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| MountError::Io(io::Error::other("caminho inválido")))?;
    // SAFETY: string C válida durante a chamada.
    if unsafe { libc::umount2(c.as_ptr(), libc::MNT_DETACH) } == 0 {
        return Ok(());
    }
    let st = std::process::Command::new("fusermount3")
        .arg("-uz")
        .arg(path)
        .status()?;
    if st.success() {
        Ok(())
    } else {
        Err(MountError::Io(io::Error::other(
            "não foi possível desfazer a montagem anterior",
        )))
    }
}

/// Monta em segundo plano. Soltar o `BackgroundSession` desmonta.
pub fn mount(fs: NuvraFs, path: &Path) -> Result<fuser::BackgroundSession, MountError> {
    prepare_mountpoint(path)?;
    let mut cfg = Config::default();
    cfg.mount_options = vec![
        MountOption::FSName(FS_NAME.into()),
        MountOption::Subtype(FS_NAME.into()),
        MountOption::RO,
        MountOption::NoDev,
        MountOption::NoSuid,
        MountOption::NoExec,
        MountOption::NoAtime,
    ];
    cfg.n_threads = Some(8);
    Ok(fuser::spawn_mount(fs, path, &cfg)?)
}
