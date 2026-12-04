//! Núcleo do Nuvra: estado durável (SQLite), caminhos privados, instância única,
//! protocolo local (socket Unix), índice da nuvem e cache de conteúdo.
//!
//! Toda regra que decide o que pode ser baixado, enviado ou apagado mora aqui e no
//! serviço. Clientes (app de bandeja, plugin do Dolphin) só consultam e pedem.

pub mod cache;
pub mod config;
pub mod db;
pub mod index;
pub mod instance;
pub mod ipc;
pub mod log;
pub mod model;
pub mod names;
pub mod paths;
pub mod provider;
pub mod time;

pub fn now_ms() -> i64 {
    time::now_ms()
}
