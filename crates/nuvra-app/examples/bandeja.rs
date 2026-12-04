//! Prova da bandeja no Plasma: registra o ícone e imprime cada clique/item de menu recebido.
//! Uso: `cargo run -p nuvra-app --example bandeja [estado]` (Ctrl+C encerra).
use ksni::blocking::TrayMethods;
use nuvra_app::tray::{NuvraTray, TrayEvent};

fn main() {
    let estado = std::env::args().nth(1).unwrap_or_else(|| "em_dia".into());
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = NuvraTray { estado, tx }
        .spawn()
        .expect("bandeja (StatusNotifierWatcher) indisponível");
    println!("bandeja registrada");
    for e in rx {
        println!("evento: {e:?}");
        if e == TrayEvent::Quit {
            break;
        }
        if let TrayEvent::Pause(_) = e {
            handle.update(|t| t.estado = "pausado".into());
        }
        if e == TrayEvent::Resume {
            handle.update(|t| t.estado = "em_dia".into());
        }
    }
}
