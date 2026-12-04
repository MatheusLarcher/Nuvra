//! Provas com queda de verdade (SIGKILL) no meio do envio e da liberação.
//!
//! O Drive simulado roda neste processo (continua vivo como o Google continuaria); o trabalho
//! roda num processo filho (este mesmo binário de teste, função `filho`) que fala com ele por
//! um socket local. O teste mata o filho em cada ponto crítico e confere, depois de reabrir:
//! o arquivo local continua inteiro (mesmo MD5), nada duplica na nuvem e o envio termina.

use base64::Engine as _;
use nuvra_core::cache::Cache;
use nuvra_core::db::Db;
use nuvra_core::index::sync_once;
use nuvra_core::localtree::{LocalFiles, LocalTree};
use nuvra_core::ops::{self, OpState};
use nuvra_core::provider::CloudProvider;
use nuvra_core::release::{Mode, Releaser, Stage, no_exclusions};
use nuvra_core::sync::{Engine, EngineConfig};
use nuvra_core::trash::Disposal;
use nuvra_drive::drive::DriveClient;
use nuvra_drive::testing::{FakeDrive, StaticToken, md5_hex};
use nuvra_drive::transport::{HttpRequest, HttpResponse, Method, Transport, TransportError};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

const SIZE: usize = 10 * 1024 * 1024; // 3 partes de envio
const NAME: &str = "relatorio-anual.bin";

fn content() -> Vec<u8> {
    (0..SIZE)
        .map(|i| (i as u32).wrapping_mul(2_654_435_761).to_le_bytes()[1])
        .collect()
}

// ------------------------------------------------------------------ ponte HTTP por socket

fn method_str(m: Method) -> &'static str {
    m.as_str()
}
fn method_parse(s: &str) -> Method {
    match s {
        "POST" => Method::Post,
        "PATCH" => Method::Patch,
        "PUT" => Method::Put,
        "DELETE" => Method::Delete,
        _ => Method::Get,
    }
}
fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

struct SocketTransport(PathBuf);

impl Transport for SocketTransport {
    fn send(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError> {
        let s = UnixStream::connect(&self.0).map_err(|e| TransportError(e.to_string()))?;
        let mut w = s.try_clone().map_err(|e| TransportError(e.to_string()))?;
        let msg = json!({
            "m": method_str(req.method), "u": req.url, "h": req.headers,
            "b": req.body.as_ref().map(|b| b64().encode(b)),
        });
        writeln!(w, "{msg}").map_err(|e| TransportError(e.to_string()))?;
        let mut line = String::new();
        BufReader::new(s)
            .read_line(&mut line)
            .map_err(|e| TransportError(e.to_string()))?;
        let v: Value = serde_json::from_str(&line).map_err(|e| TransportError(e.to_string()))?;
        if let Some(e) = v["err"].as_str() {
            return Err(TransportError(e.into()));
        }
        Ok(HttpResponse {
            status: v["s"].as_u64().unwrap_or(500) as u16,
            headers: serde_json::from_value(v["h"].clone()).unwrap_or_default(),
            body: b64()
                .decode(v["b"].as_str().unwrap_or(""))
                .unwrap_or_default(),
        })
    }
}

/// Atrasos controlados pelo teste para abrir a janela de queda.
#[derive(Default)]
struct Knobs {
    /// ms de espera antes de responder cada parte do envio.
    chunk_delay_ms: AtomicU64,
    /// Segura a resposta do envio que COMPLETOU o arquivo (o Drive já gravou).
    hold_completion: AtomicBool,
    /// Envio completado pelo Drive cuja resposta foi segurada.
    completion_held: AtomicBool,
}

fn serve(sock: &Path, d: Arc<FakeDrive>, knobs: Arc<Knobs>) {
    let l = UnixListener::bind(sock).unwrap();
    let tr = d.transport();
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let tr = tr.clone();
            let knobs = knobs.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let v: Value = serde_json::from_str(&line).unwrap();
                let req = HttpRequest {
                    method: method_parse(v["m"].as_str().unwrap()),
                    url: v["u"].as_str().unwrap().into(),
                    headers: serde_json::from_value(v["h"].clone()).unwrap(),
                    body: v["b"].as_str().map(|b| b64().decode(b).unwrap()),
                };
                let is_chunk = req.method == Method::Put && req.url.contains("upload_id=");
                if is_chunk {
                    std::thread::sleep(Duration::from_millis(
                        knobs.chunk_delay_ms.load(Ordering::SeqCst),
                    ));
                }
                let out = match tr.send(&req) {
                    Ok(resp) => {
                        if is_chunk
                            && (resp.status == 200 || resp.status == 201)
                            && knobs.hold_completion.load(Ordering::SeqCst)
                        {
                            knobs.completion_held.store(true, Ordering::SeqCst);
                            std::thread::sleep(Duration::from_secs(30));
                        }
                        json!({ "s": resp.status, "h": resp.headers, "b": b64().encode(&resp.body) })
                    }
                    Err(e) => json!({ "err": e.0 }),
                };
                let mut c = c;
                let _ = writeln!(c, "{out}");
            });
        }
    });
}

// ------------------------------------------------------------------ processo filho

struct Local {
    db: Arc<Db>,
    cache: Arc<Cache>,
    tree: Arc<LocalTree>,
    engine: Engine,
    rel: Releaser,
}

fn local(dir: &Path, transport: Arc<dyn Transport>) -> Local {
    let db = Arc::new(Db::open(&dir.join("state.db")).unwrap());
    let client: Arc<dyn CloudProvider> = Arc::new(
        DriveClient::my_drive(transport, Arc::new(StaticToken)).with_sleeper(Arc::new(|_| {})),
    );
    if db.meta_get("root_id").unwrap().is_none() {
        sync_once(&db, &*client).unwrap();
    }
    let cache = Cache::new(dir.join("cache"), db.clone(), client.clone()).unwrap();
    let files = Arc::new(LocalFiles::default());
    let disposal = Disposal {
        trash_root: dir.join("Trash"),
        recovery_dir: dir.join("Recuperação"),
    };
    let tree = LocalTree::new(
        db.clone(),
        cache.clone(),
        files.clone(),
        disposal.clone(),
        dir.join("Google Drive"),
        0,
    );
    let engine = Engine::new(
        db.clone(),
        client.clone(),
        cache.clone(),
        files.clone(),
        disposal,
        EngineConfig {
            parallel: 1,
            kbps: 0,
            settle_ms: 0,
            trash_threshold: 50,
            machine: "PC".into(),
            mount: dir.join("Google Drive"),
            loose: Default::default(),
        },
    );
    let rel = Releaser::new(
        db.clone(),
        client,
        cache.clone(),
        files,
        Arc::new(|| Ok(())),
        no_exclusions(),
    );
    Local {
        db,
        cache,
        tree,
        engine,
        rel,
    }
}

fn say(s: &str) {
    println!("PROVA:{s}");
    std::io::stdout().flush().unwrap();
}

/// Ponto de entrada do processo filho (só age com NUVRA_PROVA_DIR definido).
#[test]
fn filho() {
    let Ok(dir) = std::env::var("NUVRA_PROVA_DIR") else {
        return;
    };
    let dir = PathBuf::from(dir);
    let l = local(&dir, Arc::new(SocketTransport(dir.join("drive.sock"))));
    // Recuperação de liberação interrompida, como o serviço faz ao iniciar.
    let rec = l.rel.recover();
    say(&format!("recover:{rec}"));
    match std::env::var("NUVRA_PROVA_MODO").unwrap().as_str() {
        "criar" => {
            let root = l.db.meta_get("root_id").unwrap().unwrap();
            l.engine.refill_ids().unwrap();
            let it = l.tree.create_file(&root, NAME).unwrap();
            l.tree.write(&it.id, 0, &content()).unwrap();
            l.tree.release_write(&it.id).unwrap();
            say(&format!("id:{}", it.id));
        }
        "enviar" => {
            say("enviando");
            for _ in 0..60 {
                l.db.conn()
                    .execute(
                        "UPDATE ops SET next_try_ms = 0, created_ms = created_ms - 60000",
                        [],
                    )
                    .unwrap();
                let _ = l.engine.run_once();
                if ops::count(&l.db.conn(), None, Some(OpState::Queued)).unwrap() == 0 {
                    break;
                }
            }
            say("enviado");
        }
        "liberar" => {
            let id = std::env::var("NUVRA_PROVA_ID").unwrap();
            let stop_at = std::env::var("NUVRA_PROVA_ETAPA").unwrap();
            l.rel.set_hook(Some(Box::new(move |st, _| {
                let name = match st {
                    Stage::LocalChecked => "local",
                    Stage::RemoteChecked => "remoto",
                    Stage::Committed => "gravado",
                };
                say(&format!("etapa:{name}"));
                if name == stop_at {
                    std::thread::sleep(Duration::from_secs(30)); // o pai mata aqui
                }
                true
            })));
            let r = l.rel.release(&id, Mode::Manual);
            say(&format!("liberado:{}", r.released));
        }
        "abrir_disco_cheio" => {
            // Disco "cheio": nenhum arquivo deste processo passa de 1 MiB (EFBIG ao gravar).
            unsafe {
                libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
                let lim = libc::rlimit {
                    rlim_cur: 1024 * 1024,
                    rlim_max: libc::RLIM_INFINITY,
                };
                assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &lim), 0);
            }
            let id = std::env::var("NUVRA_PROVA_ID").unwrap();
            let it = l.db.item(&id).unwrap().unwrap();
            let r = l.cache.download_all(&it);
            say(&format!("falhou:{}", r.is_err()));
            say(&format!("local:{}", l.cache.is_local(&it)));
        }
        "abrir" => {
            let id = std::env::var("NUVRA_PROVA_ID").unwrap();
            let it = l.db.item(&id).unwrap().unwrap();
            l.cache.download_all(&it).unwrap();
            let p = l.cache.path(&id).unwrap();
            say(&format!("md5:{}", md5_hex(&std::fs::read(p).unwrap())));
        }
        m => panic!("modo desconhecido {m}"),
    }
}

// ------------------------------------------------------------------ lado do teste

struct Run {
    child: Child,
    lines: mpsc::Receiver<String>,
}

fn spawn(dir: &Path, mode: &str, extra: &[(&str, &str)]) -> Run {
    let mut c = Command::new(std::env::current_exe().unwrap());
    c.args(["--exact", "filho", "--nocapture", "--test-threads=1"])
        .env("NUVRA_PROVA_DIR", dir)
        .env("NUVRA_PROVA_MODO", mode)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (k, v) in extra {
        c.env(k, v);
    }
    let mut child = c.spawn().unwrap();
    let out = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for l in BufReader::new(out).lines().map_while(Result::ok) {
            if let Some(s) = l.strip_prefix("PROVA:") {
                let _ = tx.send(s.to_owned());
            }
        }
    });
    Run { child, lines: rx }
}

fn wait_line(r: &Run, prefix: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match r.lines.recv_timeout(left) {
            Ok(l) if l.starts_with(prefix) => return l[prefix.len()..].to_owned(),
            Ok(_) => {}
            Err(_) => panic!("filho não chegou em {prefix}"),
        }
    }
}

fn finish(mut r: Run) {
    let st = r.child.wait().unwrap();
    assert!(st.success(), "filho falhou");
}

fn kill(mut r: Run) {
    r.child.kill().unwrap(); // SIGKILL: sem chance de arrumar nada
    r.child.wait().unwrap();
}

/// MD5 do conteúdo local do item, lido do disco depois da queda.
fn local_md5(dir: &Path, d: &Arc<FakeDrive>, id: &str) -> Option<String> {
    let l = local(dir, d.transport());
    let p = l.cache.path(id).ok()?;
    std::fs::read(p).ok().map(|b| md5_hex(&b))
}

fn setup() -> (tempfile::TempDir, Arc<FakeDrive>, Arc<Knobs>, String) {
    let t = tempfile::tempdir().unwrap();
    let d = Arc::new(FakeDrive::new());
    let knobs = Arc::new(Knobs::default());
    serve(&t.path().join("drive.sock"), d.clone(), knobs.clone());
    let r = spawn(t.path(), "criar", &[]);
    let id = wait_line(&r, "id:");
    finish(r);
    (t, d, knobs, id)
}

fn sent_completely(d: &FakeDrive) -> usize {
    d.find(nuvra_drive::testing::FAKE_ROOT, NAME)
        .iter()
        .filter(|f| f.content.as_deref() == Some(&content()[..]))
        .count()
}

#[test]
fn kill_before_during_and_after_upload_never_loses_the_file() {
    let want = md5_hex(&content());

    // 1) antes do envio começar
    let (t, d, knobs, id) = setup();
    knobs.chunk_delay_ms.store(400, Ordering::SeqCst);
    let r = spawn(t.path(), "enviar", &[]);
    wait_line(&r, "enviando");
    kill(r);
    assert_eq!(local_md5(t.path(), &d, &id).as_deref(), Some(want.as_str()));

    // 2) no meio do envio (parte já recebida pelo Drive, arquivo incompleto)
    let r = spawn(t.path(), "enviar", &[]);
    let start = Instant::now();
    while d.upload_bytes() == 0 && start.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(d.upload_bytes() > 0 && sent_completely(&d) == 0);
    kill(r);
    assert_eq!(local_md5(t.path(), &d, &id).as_deref(), Some(want.as_str()));

    // 3) depois de o Drive gravar, antes de o app saber (resposta perdida na queda)
    knobs.chunk_delay_ms.store(0, Ordering::SeqCst);
    knobs.hold_completion.store(true, Ordering::SeqCst);
    let r = spawn(t.path(), "enviar", &[]);
    let start = Instant::now();
    while !knobs.completion_held.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(60)
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(knobs.completion_held.load(Ordering::SeqCst));
    kill(r);
    assert_eq!(local_md5(t.path(), &d, &id).as_deref(), Some(want.as_str()));
    knobs.hold_completion.store(false, Ordering::SeqCst);

    // Volta: termina sem duplicar e com o conteúdo certo na nuvem.
    let r = spawn(t.path(), "enviar", &[]);
    wait_line(&r, "enviado");
    finish(r);
    assert_eq!(
        sent_completely(&d),
        1,
        "exatamente uma cópia completa na nuvem"
    );
    assert_eq!(d.find(nuvra_drive::testing::FAKE_ROOT, NAME).len(), 1);
    assert_eq!(local_md5(t.path(), &d, &id).as_deref(), Some(want.as_str()));
}

#[test]
fn full_disk_while_downloading_keeps_state_consistent_and_retries_clean() {
    let want = md5_hex(&content());
    let (t, d, _knobs, id) = setup();
    let r = spawn(t.path(), "enviar", &[]);
    wait_line(&r, "enviado");
    finish(r);
    // Libera (conferido) para a próxima abertura precisar baixar.
    let r = spawn(
        t.path(),
        "liberar",
        &[("NUVRA_PROVA_ID", &id), ("NUVRA_PROVA_ETAPA", "nenhuma")],
    );
    assert_eq!(wait_line(&r, "liberado:"), "1");
    finish(r);
    let r = spawn(t.path(), "abrir_disco_cheio", &[("NUVRA_PROVA_ID", &id)]);
    assert_eq!(wait_line(&r, "falhou:"), "true");
    assert_eq!(
        wait_line(&r, "local:"),
        "false",
        "parte gravada pela metade não vira local"
    );
    finish(r);
    // Com espaço de volta, abre com o conteúdo certo (nada corrompido ficou marcado).
    let r = spawn(t.path(), "abrir", &[("NUVRA_PROVA_ID", &id)]);
    assert_eq!(wait_line(&r, "md5:"), want);
    finish(r);
    assert!(d.exists(&id));
}

#[test]
fn kill_at_each_release_step_never_deletes_unconfirmed_and_reopens_intact() {
    let want = md5_hex(&content());
    let (t, d, _knobs, id) = setup();
    let r = spawn(t.path(), "enviar", &[]);
    wait_line(&r, "enviado");
    finish(r);

    for etapa in ["local", "remoto"] {
        let r = spawn(
            t.path(),
            "liberar",
            &[("NUVRA_PROVA_ID", &id), ("NUVRA_PROVA_ETAPA", etapa)],
        );
        wait_line(&r, &format!("etapa:{etapa}"));
        kill(r);
        assert_eq!(
            local_md5(t.path(), &d, &id).as_deref(),
            Some(want.as_str()),
            "queda na etapa {etapa} não pode apagar"
        );
    }

    // Queda depois de gravar a decisão e antes de apagar: ao voltar, a recuperação termina a
    // remoção (já conferida) e abrir baixa de novo o conteúdo idêntico.
    let r = spawn(
        t.path(),
        "liberar",
        &[("NUVRA_PROVA_ID", &id), ("NUVRA_PROVA_ETAPA", "gravado")],
    );
    wait_line(&r, "etapa:gravado");
    kill(r);
    let r = spawn(t.path(), "abrir", &[("NUVRA_PROVA_ID", &id)]);
    assert_eq!(wait_line(&r, "md5:"), want);
    finish(r);
    assert!(d.exists(&id), "liberar nunca apaga na nuvem");
    assert_eq!(d.deletes_received(), 0);
}
