//! Núcleo do Nuvra: estado durável (SQLite), caminhos privados, instância única,
//! protocolo local (socket Unix), índice da nuvem e cache de conteúdo.
//!
//! Toda regra que decide o que pode ser baixado, enviado ou apagado mora aqui e no
//! serviço. Clientes (app de bandeja, plugin do Dolphin) só consultam e pedem.

pub mod badge;
pub mod cache;
pub mod config;
pub mod db;
pub mod history;
pub mod index;
pub mod instance;
pub mod ipc;
pub mod localtree;
pub mod log;
pub mod loose;
pub mod model;
pub mod names;
pub mod ops;
pub mod paths;
pub mod provider;
pub mod release;
pub mod sync;
pub mod time;
pub mod transfer;
pub mod trash;

pub fn now_ms() -> i64 {
    time::now_ms()
}
