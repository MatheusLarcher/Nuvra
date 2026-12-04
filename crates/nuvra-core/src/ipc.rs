//! Protocolo local entre o serviço e seus clientes (app de bandeja, plugin do Dolphin, CLI).
//!
//! Socket Unix em `$XDG_RUNTIME_DIR/nuvra/nuvra.sock` (diretório 700, socket 600). O serviço
//! recusa conexões de outro UID (`SO_PEERCRED`). Uma linha JSON por pedido e uma por resposta.
//! Clientes lentos ou desconectados não travam o serviço: cada conexão tem prazo de leitura e
//! escrita e roda na própria thread, com limite de conexões simultâneas.

use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

pub const PROTOCOL_VERSION: u32 = 1;
/// Tamanho máximo de uma linha de pedido.
pub const MAX_LINE: usize = 64 * 1024;
pub const MAX_CONNECTIONS: usize = 32;
const IO_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Ping,
    Status,
    /// Eventos com número de sequência maior que `since`.
    Events {
        since: i64,
        limit: Option<u32>,
    },
    /// Pausa uploads, downloads automáticos, consulta e liberação por 2, 8 ou 24 horas.
    Pause {
        hours: u32,
    },
    Resume,
    /// Estado de um caminho dentro da pasta montada.
    ItemState {
        path: PathBuf,
    },
    /// Inicia o login: devolve o endereço que o usuário abre no navegador.
    LoginStart,
    /// Desconecta a conta (revoga o acesso e apaga a credencial local). Não apaga arquivos.
    Logout,
    /// Fila de envio: contagem por tipo/estado e itens com falha ou aguardando confirmação.
    Queue,
    /// Confirma o lote de exclusões que aguarda (vai para a lixeira do Drive).
    TrashConfirm,
    /// Desfaz exclusões que ainda não foram para a lixeira do Drive.
    TrashUndo,
    /// Tenta de novo o que falhou de vez.
    RetryFailed,
    /// Escolha do usuário para arquivo ou pasta: `keep` (manter na máquina, baixa tudo),
    /// `cloud_only` (deixar só na nuvem, libera após conferir) ou `none`.
    Pin {
        path: PathBuf,
        pin: crate::model::Pin,
    },
    /// Baixa agora sem fixar (pode ser liberado depois pelo tempo sem uso).
    DownloadNow {
        path: PathBuf,
    },
    /// Liberar espaço. `confirm = false` só mostra quantos arquivos e quanto espaço;
    /// `confirm = true` libera em segundo plano e publica o resultado item a item no evento
    /// `release_report`.
    FreeSpace {
        path: PathBuf,
        #[serde(default)]
        confirm: bool,
    },
    /// Escolha para pasta fora do backup: `send` (enviar mesmo assim) ou `keep_out`.
    FolderPolicy {
        path: PathBuf,
        decision: crate::loose::Decision,
    },
    /// Pastas fora do backup (aguardando escolha ou mantidas fora).
    ExcludedFolders,
    /// Escolha para pasta fora do backup, pelo ID da pasta (lista do app).
    FolderDecision {
        id: String,
        decision: crate::loose::Decision,
    },
    /// Caminho de um item dentro da pasta montada (para "mostrar na pasta").
    ItemPath {
        id: String,
    },
    /// Envios e downloads em andamento, com bytes e velocidade medidos.
    Transfers,
    /// Histórico dos últimos 30 dias (enviado, baixado, liberado, apagado, erro).
    History {
        limit: Option<u32>,
    },
    /// Preferências atuais (as do `config.json` que o app pode mudar).
    Prefs,
    /// Muda preferências; grava o `config.json` e aplica na hora o que der.
    SetPrefs {
        prefs: crate::config::PrefsPatch,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Response {
    Ok { data: serde_json::Value },
    Error { code: ErrorCode, message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    BadRequest,
    OutsideRoot,
    NotFound,
    NotConnected,
    Busy,
    Internal,
}

impl Response {
    pub fn ok(data: impl Serialize) -> Self {
        Self::Ok {
            data: serde_json::to_value(data).unwrap_or(serde_json::Value::Null),
        }
    }
    pub fn err(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Error {
            code,
            message: message.into(),
        }
    }
}

/// Converte um caminho absoluto em componentes relativos à raiz montada.
/// Recusa caminho fora da raiz, relativo, com `..` ou `.`, sem tocar no sistema de arquivos.
pub fn relative_to_root(root: &Path, path: &Path) -> Result<Vec<String>, ErrorCode> {
    if !path.is_absolute() {
        return Err(ErrorCode::OutsideRoot);
    }
    let rest = path
        .strip_prefix(root)
        .map_err(|_| ErrorCode::OutsideRoot)?;
    let mut out = Vec::new();
    for c in rest.components() {
        match c {
            Component::Normal(s) => out.push(s.to_str().ok_or(ErrorCode::BadRequest)?.to_owned()),
            _ => return Err(ErrorCode::OutsideRoot),
        }
    }
    Ok(out)
}

/// Trata um pedido e devolve a resposta. Implementado pelo serviço.
pub trait Handler: Send + Sync + 'static {
    fn handle(&self, req: Request) -> Response;
}

pub struct Server {
    listener: UnixListener,
    path: PathBuf,
}

impl Server {
    /// Cria o socket. Só chamar com o lock de instância obtido: um socket antigo é removido.
    pub fn bind(path: &Path) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            crate::paths::ensure_private_dir(dir)?;
        }
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        // O diretório já é 700, então não há janela de acesso entre o bind e o chmod.
        // (Não mexer na umask: ela vale para o processo inteiro e afetaria outras threads.)
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(Self {
            listener,
            path: path.to_owned(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Atende até `stop` ser marcado. Cada conexão em uma thread própria.
    pub fn serve(self, handler: Arc<dyn Handler>, stop: Arc<AtomicBool>) -> io::Result<()> {
        self.listener.set_nonblocking(true)?;
        let active = Arc::new(AtomicUsize::new(0));
        // SAFETY: getuid não tem pré-condições.
        let my_uid = unsafe { libc::getuid() };
        while !stop.load(Ordering::Relaxed) {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if peer_uid(&stream) != Some(my_uid) {
                        crate::log::warn("conexão recusada: outro usuário");
                        continue;
                    }
                    if active.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
                        let _ = reply_busy(stream);
                        continue;
                    }
                    active.fetch_add(1, Ordering::Relaxed);
                    let (h, a, s) = (handler.clone(), active.clone(), stop.clone());
                    std::thread::spawn(move || {
                        let _ = serve_conn(stream, &*h, &s);
                        a.fetch_sub(1, Ordering::Relaxed);
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        let _ = std::fs::remove_file(&self.path);
        Ok(())
    }
}

fn reply_busy(mut stream: UnixStream) -> io::Result<()> {
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    write_line(
        &mut stream,
        &Response::err(ErrorCode::Busy, "muitas conexões abertas"),
    )
}

fn serve_conn(stream: UnixStream, h: &dyn Handler, stop: &AtomicBool) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let Some(line) = read_line_limited(&mut reader)? else {
            return Ok(());
        };
        let resp = match serde_json::from_slice::<Request>(&line) {
            Ok(req) => h.handle(req),
            Err(_) => Response::err(ErrorCode::BadRequest, "pedido inválido"),
        };
        write_line(&mut writer, &resp)?;
    }
}

/// Lê uma linha sem deixar o cliente crescer o buffer além de `MAX_LINE`.
fn read_line_limited(r: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    loop {
        let avail = r.fill_buf()?;
        if avail.is_empty() {
            return Ok(if buf.is_empty() { None } else { Some(buf) });
        }
        if let Some(i) = avail.iter().position(|&b| b == b'\n') {
            buf.extend_from_slice(&avail[..i]);
            r.consume(i + 1);
            return Ok(Some(buf));
        }
        let n = avail.len();
        buf.extend_from_slice(avail);
        r.consume(n);
        if buf.len() > MAX_LINE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "linha grande demais",
            ));
        }
    }
}

fn write_line(w: &mut impl Write, v: &impl Serialize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(v).map_err(io::Error::other)?;
    bytes.push(b'\n');
    w.write_all(&bytes)?;
    w.flush()
}

fn peer_uid(stream: &UnixStream) -> Option<u32> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: buffer do tamanho certo para SO_PEERCRED; descritor válido.
    let r = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    (r == 0).then_some(cred.uid)
}

/// Cliente síncrono simples.
pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Client {
    pub fn connect(path: &Path) -> io::Result<Self> {
        let s = UnixStream::connect(path)?;
        s.set_read_timeout(Some(Duration::from_secs(60)))?;
        s.set_write_timeout(Some(Duration::from_secs(10)))?;
        Ok(Self {
            writer: s.try_clone()?,
            reader: BufReader::new(s),
        })
    }

    pub fn call(&mut self, req: &Request) -> io::Result<Response> {
        write_line(&mut self.writer, req)?;
        let line = read_line_limited(&mut self.reader)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::UnexpectedEof, "serviço fechou a conexão")
        })?;
        serde_json::from_slice(&line).map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;
    impl Handler for Echo {
        fn handle(&self, req: Request) -> Response {
            match req {
                Request::Ping => Response::ok("pong"),
                other => Response::ok(other),
            }
        }
    }

    #[test]
    fn contract_and_permissions() {
        let t = tempfile::tempdir().unwrap();
        let sock = t.path().join("run").join("nuvra.sock");
        let server = Server::bind(&sock).unwrap();
        let mode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let dmode = std::fs::metadata(sock.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dmode, 0o700);
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let th = std::thread::spawn(move || server.serve(Arc::new(Echo), st));

        // Cliente que conecta e some não trava os outros.
        let idle = UnixStream::connect(&sock).unwrap();
        let mut half = UnixStream::connect(&sock).unwrap();
        half.write_all(b"{\"cmd\":\"pi").unwrap();

        let mut c = Client::connect(&sock).unwrap();
        assert_eq!(c.call(&Request::Ping).unwrap(), Response::ok("pong"));
        let r = c.call(&Request::Pause { hours: 8 }).unwrap();
        assert_eq!(r, Response::ok(Request::Pause { hours: 8 }));

        // Pedido inválido não derruba a conexão.
        let mut raw = UnixStream::connect(&sock).unwrap();
        raw.write_all(b"nao e json\n{\"cmd\":\"ping\"}\n").unwrap();
        let mut rd = BufReader::new(raw.try_clone().unwrap());
        let mut l = String::new();
        rd.read_line(&mut l).unwrap();
        assert!(l.contains("bad_request"));
        l.clear();
        rd.read_line(&mut l).unwrap();
        assert!(l.contains("pong"));

        drop(idle);
        drop(half);
        stop.store(true, Ordering::Relaxed);
        th.join().unwrap().unwrap();
        assert!(!sock.exists());
    }

    #[test]
    fn space_commands_parse() {
        let r: Request =
            serde_json::from_str(r#"{"cmd":"pin","path":"/a","pin":"cloud_only"}"#).unwrap();
        assert_eq!(
            r,
            Request::Pin {
                path: "/a".into(),
                pin: crate::model::Pin::CloudOnly
            }
        );
        let r: Request = serde_json::from_str(r#"{"cmd":"free_space","path":"/a"}"#).unwrap();
        assert_eq!(
            r,
            Request::FreeSpace {
                path: "/a".into(),
                confirm: false
            }
        );
        assert!(serde_json::from_str::<Request>(r#"{"cmd":"pin","path":"/a","pin":"x"}"#).is_err());
        let r: Request =
            serde_json::from_str(r#"{"cmd":"folder_policy","path":"/a","decision":"send"}"#)
                .unwrap();
        assert_eq!(
            r,
            Request::FolderPolicy {
                path: "/a".into(),
                decision: crate::loose::Decision::Send
            }
        );
    }

    #[test]
    fn app_commands_parse() {
        let r: Request =
            serde_json::from_str(r#"{"cmd":"set_prefs","prefs":{"download_kbps":256}}"#).unwrap();
        assert_eq!(
            r,
            Request::SetPrefs {
                prefs: crate::config::PrefsPatch {
                    download_kbps: Some(256),
                    ..Default::default()
                }
            }
        );
        // campo desconhecido é recusado (o app não muda o que não deve)
        assert!(
            serde_json::from_str::<Request>(
                r#"{"cmd":"set_prefs","prefs":{"google_client_id":"x"}}"#
            )
            .is_err()
        );
        let r: Request = serde_json::from_str(r#"{"cmd":"history"}"#).unwrap();
        assert_eq!(r, Request::History { limit: None });
        let r: Request = serde_json::from_str(r#"{"cmd":"transfers"}"#).unwrap();
        assert_eq!(r, Request::Transfers);
    }

    #[test]
    fn paths_outside_root_are_refused() {
        let root = Path::new("/home/u/Nuvra/Google Drive");
        assert_eq!(
            relative_to_root(root, Path::new("/home/u/Nuvra/Google Drive/a/b.txt")).unwrap(),
            vec!["a", "b.txt"]
        );
        assert_eq!(relative_to_root(root, root).unwrap(), Vec::<String>::new());
        assert_eq!(
            relative_to_root(root, Path::new("/etc/passwd")),
            Err(ErrorCode::OutsideRoot)
        );
        assert_eq!(
            relative_to_root(root, Path::new("/home/u/Nuvra/Google Drive/../x")),
            Err(ErrorCode::OutsideRoot)
        );
        assert_eq!(
            relative_to_root(root, Path::new("a/b")),
            Err(ErrorCode::OutsideRoot)
        );
        assert_eq!(
            relative_to_root(root, Path::new("/home/u/Nuvra/Google Drive2/x")),
            Err(ErrorCode::OutsideRoot)
        );
    }
}
