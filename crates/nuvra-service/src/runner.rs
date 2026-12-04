//! Ciclo de vida do serviço: lock, banco, socket, sinais e encerramento limpo.

use crate::service::Service;
use nuvra_core::config::Config;
use nuvra_core::db::Db;
use nuvra_core::instance::{InstanceLock, LockError};
use nuvra_core::ipc::Server;
use nuvra_core::log;
use nuvra_core::paths::Paths;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub fn run(paths: Paths) -> ExitCode {
    match run_inner(paths) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log::error(&e);
            ExitCode::FAILURE
        }
    }
}

fn run_inner(paths: Paths) -> Result<(), String> {
    // Sinais bloqueados em todas as threads; uma thread dedicada espera por eles.
    let stop = Arc::new(AtomicBool::new(false));
    let sigset = block_signals();

    paths
        .ensure()
        .map_err(|e| format!("diretórios privados: {e}"))?;
    let _lock = match InstanceLock::acquire(&paths.lock()) {
        Ok(l) => l,
        Err(LockError::AlreadyRunning) => return Err("outra instância já está rodando".into()),
        Err(e) => return Err(e.to_string()),
    };
    let config = Config::load(&paths.config()).map_err(|e| e.to_string())?;
    let db = Arc::new(Db::open(&paths.db()).map_err(|e| e.to_string())?);
    let account = crate::account::Account::from_config(&paths, &config, db.clone());
    let svc = Arc::new(Service {
        paths: paths.clone(),
        config,
        db: db.clone(),
        stop: stop.clone(),
        account,
        mounted: AtomicBool::new(false),
    });
    let _ = db.push_event("service_started", None, None);

    {
        let stop = stop.clone();
        std::thread::Builder::new()
            .name("sinais".into())
            .spawn(move || wait_signal(sigset, &stop))
            .map_err(|e| e.to_string())?;
    }

    let workers = crate::workers::start(&svc);

    let server = Server::bind(&paths.socket()).map_err(|e| format!("socket: {e}"))?;
    log::info(&format!(
        "serviço iniciado; socket {}",
        server.path().display()
    ));
    let result = server.serve(svc.clone(), stop.clone());

    stop.store(true, Ordering::Relaxed);
    workers.shutdown();
    let _ = db.push_event("service_stopped", None, None);
    db.checkpoint().map_err(|e| e.to_string())?;
    log::info("serviço encerrado");
    result.map_err(|e| format!("socket: {e}"))
}

fn block_signals() -> libc::sigset_t {
    // SAFETY: sigset local inicializado por sigemptyset antes do uso.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGTERM);
        libc::sigaddset(&mut set, libc::SIGINT);
        libc::sigaddset(&mut set, libc::SIGHUP);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    }
}

fn wait_signal(set: libc::sigset_t, stop: &AtomicBool) {
    let mut sig: libc::c_int = 0;
    // SAFETY: `set` válido; sigwait só escreve em `sig`.
    unsafe { libc::sigwait(&set, &mut sig) };
    log::info(&format!("sinal {sig} recebido; encerrando"));
    stop.store(true, Ordering::Relaxed);
}
