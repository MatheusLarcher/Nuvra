//! Lado nativo do app do Nuvra, sem dependência de interface gráfica: retrato do estado para
//! a tela, ações, lembretes de 1 em 1 hora, aviso de versão, início com o sistema, ícone na
//! bandeja (StatusNotifierItem) e notificações. O app Tauri só hospeda a tela e os diálogos.

pub mod control;
pub mod notify;
pub mod prefs;
pub mod reminders;
pub mod snapshot;
pub mod tray;
pub mod update;
