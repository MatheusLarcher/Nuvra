//! App do Nuvra: janela pequena normal + ícone na bandeja. Tudo que decide sobre arquivos é
//! do serviço (`nuvrad`); aqui só se mostra o estado, se repassam pedidos e se abrem diálogos.
//!
//! `nuvra` abre a janela; `nuvra --bandeja` sobe só o ícone (início com o sistema).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use ksni::blocking::TrayMethods;
use nuvra_app::control::{Controller, RealSystem};
use nuvra_app::tray::{NuvraTray, TrayEvent};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tauri::{Emitter, Manager};
use tauri_plugin_dialog::DialogExt;

struct State {
    ctl: Arc<Controller>,
}

fn now_ms() -> i64 {
    nuvra_core::now_ms()
}

#[tauri::command]
async fn estado(state: tauri::State<'_, State>) -> Result<Value, String> {
    let ctl = state.ctl.clone();
    tauri::async_runtime::spawn_blocking(move || {
        serde_json::to_value(ctl.snapshot(now_ms())).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Ações da tela. Escolher pasta/arquivo abre o diálogo aqui e devolve o caminho; o resto vai
/// para o controlador (que repassa ao serviço).
#[tauri::command]
async fn acao(
    app: tauri::AppHandle,
    state: tauri::State<'_, State>,
    nome: String,
    args: Value,
) -> Result<Value, String> {
    let ctl = state.ctl.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mount = ctl
            .call(&nuvra_core::ipc::Request::Status)
            .ok()
            .and_then(|s| s["mount_path"].as_str().map(std::path::PathBuf::from));
        let pick = |folder: bool, title: &str| {
            let mut d = app.dialog().file().set_title(title);
            if let Some(m) = &mount {
                d = d.set_directory(m);
            }
            let r = if folder {
                d.blocking_pick_folder()
            } else {
                d.blocking_pick_file()
            };
            r.and_then(|p| p.into_path().ok())
        };
        let chosen = |p: Option<std::path::PathBuf>| -> Value {
            match p {
                None => json!({}),
                Some(p) => json!({
                    "caminho": p,
                    "nome": p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                }),
            }
        };
        match nome.as_str() {
            "escolher_pasta_liberar" => Ok(chosen(pick(true, "Escolha a pasta dentro do Google Drive"))),
            "escolher_arquivo_baixar" => Ok(chosen(pick(false, "Escolha o arquivo dentro do Google Drive"))),
            "alterar_pasta" if args.get("caminho").is_none() => {
                match pick(true, "Nova pasta para o Google Drive") {
                    None => Ok(json!({})),
                    Some(p) => ctl.action("alterar_pasta", &json!({ "caminho": p })),
                }
            }
            "instalar_versao" => {
                let r = ctl.action(&nome, &args)?;
                if r["reabrir"].as_bool() == Some(true) {
                    reabrir(&app);
                }
                Ok(r)
            }
            _ => ctl.action(&nome, &args),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Depois de instalar a versão nova: abre o binário novo e fecha este. O novo espera este sair
/// (senão a instância única entregaria a janela para o processo antigo).
fn reabrir(app: &tauri::AppHandle) {
    use std::os::unix::process::CommandExt;
    // Após a troca do pacote, o executável em uso aparece como "/usr/bin/nuvra (deleted)".
    let exe = std::env::current_exe()
        .ok()
        .map(|p| std::path::PathBuf::from(p.to_string_lossy().trim_end_matches(" (deleted)")))
        .filter(|p| p.exists())
        .unwrap_or_else(|| "nuvra".into());
    let novo = std::process::Command::new("sh")
        .args(["-c", "sleep 2; exec \"$0\""])
        .arg(&exe)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn();
    if novo.is_ok() {
        let h = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(800));
            h.exit(0);
        });
    }
}

fn show(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn main() {
    let paths = nuvra_core::paths::Paths::from_env().expect("HOME definido");
    let ctl = Arc::new(Controller::new(
        paths.socket(),
        &paths.config_dir,
        Arc::new(RealSystem),
        env!("CARGO_PKG_VERSION"),
    ));
    let start_hidden = std::env::args().any(|a| a == "--bandeja");

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            show(app)
        }))
        .plugin(tauri_plugin_dialog::init())
        .manage(State { ctl: ctl.clone() })
        .invoke_handler(tauri::generate_handler![estado, acao])
        .on_window_event(|w, e| {
            // Fechar a janela só esconde: o ícone na bandeja continua.
            if let tauri::WindowEvent::CloseRequested { api, .. } = e {
                api.prevent_close();
                let _ = w.hide();
            }
        })
        .setup(move |app| {
            let handle = app.handle().clone();
            {
                // Primeira abertura liga o início com o sistema; serviço parado é iniciado.
                let ctl = ctl.clone();
                let handle = handle.clone();
                std::thread::spawn(move || {
                    if let Err(e) = ctl.on_launch() {
                        let _ = handle.emit("nuvra://erro", e);
                    }
                });
            }
            if !start_hidden {
                show(&handle);
            }

            // Bandeja (StatusNotifierItem). Sem bandeja no ambiente, a janela abre sempre.
            let (tx, rx) = std::sync::mpsc::channel();
            let tray = NuvraTray {
                estado: "em_dia".into(),
                tx,
            }
            .spawn();
            if tray.is_err() {
                show(&handle);
            }
            let tray = tray.ok();
            {
                let handle = handle.clone();
                let ctl = ctl.clone();
                std::thread::spawn(move || {
                    for ev in rx {
                        let r = match ev {
                            TrayEvent::Open => {
                                show(&handle);
                                Ok(json!({}))
                            }
                            TrayEvent::Pause(h) => ctl.action("pausar", &json!({ "horas": h })),
                            TrayEvent::Resume => ctl.action("retomar", &json!({})),
                            TrayEvent::OpenFolder => ctl.action("abrir_pasta", &json!({})),
                            TrayEvent::OpenDrive => ctl.action("abrir_drive", &json!({})),
                            TrayEvent::Quit => {
                                handle.exit(0);
                                Ok(json!({}))
                            }
                        };
                        if let Err(e) = r {
                            let _ = handle.emit("nuvra://erro", e);
                        }
                    }
                });
            }

            // Estado: atualiza a tela e a bandeja; notifica falha de envio (repete a cada 1 h).
            // Conta desconectada quem avisa é o serviço, que roda mesmo com o app fechado.
            {
                let handle = handle.clone();
                let ctl = ctl.clone();
                std::thread::spawn(move || {
                    let mut last = String::new();
                    loop {
                        let s = ctl.snapshot(now_ms());
                        if let Some(t) = &tray {
                            let e = s.estado.to_owned();
                            t.update(|tr| tr.estado = e);
                        }
                        if let Some(n) = ctl.due_notice(&s, now_ms()) {
                            let h = handle.clone();
                            nuvra_app::notify::show(&n, move |focus| {
                                show(&h);
                                let _ = h.emit("nuvra://foco", json!({ "aviso": focus }));
                            });
                        }
                        if let Ok(j) = serde_json::to_string(&s) {
                            if j != last {
                                let _ = handle.emit("nuvra://estado", &s);
                                last = j;
                            }
                        }
                        std::thread::sleep(Duration::from_millis(1500));
                    }
                });
            }

            // Versão nova: 1 min depois de abrir e a cada 24 h (só se o usuário deixou ligado).
            {
                let ctl = ctl.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(60));
                    loop {
                        ctl.check_update();
                        std::thread::sleep(Duration::from_secs(24 * 3600));
                    }
                });
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("erro ao iniciar o app do Nuvra");
}
