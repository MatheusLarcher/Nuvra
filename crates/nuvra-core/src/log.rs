//! Log mínimo para o journal (stderr). Regra: nunca passar token, URL com credencial,
//! cabeçalho de autorização nem conteúdo de arquivo para estas funções.

use std::sync::atomic::{AtomicBool, Ordering};

static QUIET: AtomicBool = AtomicBool::new(false);

pub fn set_quiet(q: bool) {
    QUIET.store(q, Ordering::Relaxed);
}

pub fn info(msg: &str) {
    if !QUIET.load(Ordering::Relaxed) {
        eprintln!("<6>nuvra: {msg}");
    }
}

pub fn warn(msg: &str) {
    if !QUIET.load(Ordering::Relaxed) {
        eprintln!("<4>nuvra: {msg}");
    }
}

pub fn error(msg: &str) {
    eprintln!("<3>nuvra: {msg}");
}
