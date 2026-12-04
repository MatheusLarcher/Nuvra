//! Teste de fumaça do binário `nuvrad` real, em diretório temporário e sem conta.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn nuvrad(home: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_nuvrad"));
    c.env("NUVRA_HOME", home)
        .env("HOME", home)
        .env_remove("XDG_RUNTIME_DIR")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

fn start(home: &Path) -> Child {
    // Montagem desligada: o teste não depende de FUSE.
    let cfg = home.join("config");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("config.json"), br#"{"mount": false}"#).unwrap();
    let child = nuvrad(home).arg("run").spawn().unwrap();
    let sock = home.join("run/nuvra.sock");
    let t = Instant::now();
    // Espera o serviço atender (um socket velho de processo morto pode existir).
    while std::os::unix::net::UnixStream::connect(&sock).is_err() {
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "serviço não passou a atender"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    child
}

fn status(home: &Path) -> serde_json::Value {
    let out = nuvrad(home).arg("status").output().unwrap();
    assert!(
        out.status.success(),
        "status falhou: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn terminate(mut child: Child) {
    // SAFETY: pid de um filho vivo.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let t = Instant::now();
    loop {
        if let Some(st) = child.try_wait().unwrap() {
            assert!(st.success(), "serviço saiu com erro: {st:?}");
            return;
        }
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "serviço não encerrou com SIGTERM"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn starts_stops_and_recovers_state() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path();
    let child = start(home);

    let s = status(home);
    assert_eq!(s["account"], "none");
    assert_eq!(s["mounted"], false);

    // Segunda instância é recusada sem afetar a primeira.
    let second = nuvrad(home).arg("run").output().unwrap();
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("outra instância"));

    // Pausa persiste depois de reiniciar.
    assert!(
        nuvrad(home)
            .args(["pause", "8"])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        !nuvrad(home)
            .args(["pause", "5"])
            .status()
            .unwrap()
            .success()
    );
    // Caminho fora da pasta é recusado.
    let out = nuvrad(home)
        .args(["state", "/etc/passwd"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("OutsideRoot"));

    terminate(child);
    assert!(
        !home.join("run/nuvra.sock").exists(),
        "socket deveria ser removido"
    );

    let child = start(home);
    let s = status(home);
    assert!(s["paused_until_ms"].as_i64().unwrap() > 0);
    let ev = nuvrad(home).arg("events").output().unwrap();
    let ev: serde_json::Value = serde_json::from_slice(&ev.stdout).unwrap();
    let kinds: Vec<&str> = ev
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert!(kinds.starts_with(&[
        "service_started",
        "paused",
        "service_stopped",
        "service_started"
    ]));
    terminate(child);

    // Permissões privadas.
    use std::os::unix::fs::PermissionsExt;
    for (p, m) in [
        ("data", 0o700),
        ("run", 0o700),
        ("data/state.db", 0o600),
        ("data/nuvra.lock", 0o600),
    ] {
        let mode = std::fs::metadata(home.join(p))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, m, "{p}");
    }
}

#[test]
fn killed_service_restarts_without_losing_state() {
    let t = tempfile::tempdir().unwrap();
    let home = t.path();
    let mut child = start(home);
    assert!(
        nuvrad(home)
            .args(["pause", "2"])
            .status()
            .unwrap()
            .success()
    );
    child.kill().unwrap(); // SIGKILL: sem encerramento limpo
    child.wait().unwrap();
    // Socket velho fica, mas o lock é do kernel: novo serviço assume.
    let child = start(home);
    assert!(status(home)["paused_until_ms"].as_i64().unwrap() > 0);
    terminate(child);
}
