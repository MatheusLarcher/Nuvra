//! Aviso de conta desconectada na tela. Fica no serviço, e não no app, porque o app pode estar
//! fechado (ou ter travado) justamente quando o backup para.

use crate::service::Service;
use notify_rust::{ActionResponse, Notification, NotificationHandle, Urgency};
use nuvra_core::model::AccountState;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Enquanto a conta não volta, o aviso reaparece neste intervalo, mesmo se o usuário fechar.
const REPEAT_MS: i64 = 10 * 60 * 1000;
/// Área de notificação ainda indisponível (sessão abrindo, painel reiniciando): tenta logo.
const RETRY_MS: i64 = 15 * 1000;

pub fn run(svc: &Service) {
    let mut shown = None;
    let mut next_ms = 0;
    while !svc.stop.load(Ordering::Relaxed) {
        let disconnected = svc.account_state() == AccountState::Disconnected;
        step(
            disconnected,
            nuvra_core::now_ms(),
            &mut shown,
            &mut next_ms,
            show,
            close,
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    if let Some(n) = shown {
        close(n);
    }
}

/// Uma checagem: mostra na hora em que cai, troca o aviso a cada [`REPEAT_MS`] (nunca empilha) e
/// tira da tela assim que a conta volta.
fn step<N>(
    disconnected: bool,
    now_ms: i64,
    shown: &mut Option<N>,
    next_ms: &mut i64,
    show: impl FnOnce() -> Option<N>,
    close: impl FnOnce(N),
) {
    if disconnected && now_ms < *next_ms {
        return;
    }
    if let Some(n) = shown.take() {
        close(n);
    }
    *next_ms = 0;
    if disconnected {
        *shown = show();
        *next_ms = now_ms + if shown.is_some() { REPEAT_MS } else { RETRY_MS };
    }
}

fn show() -> Option<Arc<NotificationHandle>> {
    let handle = Notification::new()
        .appname("Nuvra")
        .summary("Backup do Nuvra parado")
        .body(
            "A conta do Google foi desconectada e nada novo está indo para o Drive. \
             Clique para conectar de novo.",
        )
        .icon("nuvra-tray-erro")
        .action("default", "Abrir o Nuvra")
        // Crítica: fica na tela até o usuário agir.
        .urgency(Urgency::Critical)
        .show()
        .ok()?;
    let handle = Arc::new(handle);
    let waiting = handle.clone();
    // Termina no clique ou quando a notificação fecha.
    let _ = std::thread::Builder::new()
        .name("aviso-clique".into())
        .spawn(move || {
            zbus::block_on(waiting.wait_for_action_async(|a| {
                if matches!(a, ActionResponse::Custom(_)) {
                    open_app();
                }
            }))
        });
    Some(handle)
}

fn close(handle: Arc<NotificationHandle>) {
    zbus::block_on(handle.close_async());
}

/// Pelo systemd do usuário: o serviço sobe antes da sessão gráfica e não tem o endereço da tela.
fn open_app() {
    let _ = Command::new("systemd-run")
        .args(["--user", "--collect", "--quiet", "nuvra"])
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warns_at_once_repeats_without_stacking_and_clears_on_reconnect() {
        let (mut shown, mut next) = (None, 0);
        let (mut shows, mut closes) = (0, 0);
        let mut at = |disconnected, now, works: bool| {
            step(
                disconnected,
                now,
                &mut shown,
                &mut next,
                || {
                    shows += 1;
                    works.then_some(())
                },
                |()| closes += 1,
            );
            (shows, closes)
        };
        let t = 1_000_000_000;
        assert_eq!(at(false, t, true), (0, 0), "conectada: nada");
        assert_eq!(at(true, t, false), (1, 0), "sem painel ainda");
        assert_eq!(at(true, t + RETRY_MS - 1, true), (1, 0));
        assert_eq!(at(true, t + RETRY_MS, true), (2, 0), "painel voltou");
        let t = t + RETRY_MS;
        assert_eq!(at(true, t + REPEAT_MS - 1, true), (2, 0));
        assert_eq!(at(true, t + REPEAT_MS, true), (3, 1), "troca, não empilha");
        assert_eq!(at(false, t + REPEAT_MS + 1, true), (3, 2), "voltou: some");
        assert_eq!(at(true, t + REPEAT_MS + 2, true), (4, 2), "caiu: na hora");
    }
}
