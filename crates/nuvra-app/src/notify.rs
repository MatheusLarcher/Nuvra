//! Notificação do sistema (freedesktop, D-Bus). Clicar abre o app já no aviso.

use crate::reminders::Notice;

/// Mostra a notificação; `on_click` roda (numa thread própria) se o usuário clicar.
pub fn show(n: &Notice, on_click: impl FnOnce(String) + Send + 'static) {
    let focus = n.focus.clone();
    let text = n.text.clone();
    std::thread::Builder::new()
        .name("notificacao".into())
        .spawn(move || {
            let shown = notify_rust::Notification::new()
                .appname("Nuvra")
                .summary("Nuvra")
                .body(text.trim_start_matches("Nuvra: "))
                .icon("nuvra-tray-erro")
                .action("default", "Abrir")
                .urgency(notify_rust::Urgency::Normal)
                .show();
            if let Ok(h) = shown {
                h.wait_for_action(|a| {
                    if a == "default" {
                        on_click(focus);
                    }
                });
            }
        })
        .ok();
}
