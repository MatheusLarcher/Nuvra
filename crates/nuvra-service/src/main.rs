//! `nuvrad` — serviço do Nuvra e comandos locais.
//!
//! ```text
//! nuvrad run                 inicia o serviço (é o que o systemd chama)
//! nuvrad status              estado do serviço
//! nuvrad login               conecta a conta Google (abre o navegador)
//! nuvrad logout              desconecta a conta (não apaga arquivos)
//! nuvrad pause 2|8|24        pausa por horas
//! nuvrad resume              retoma
//! nuvrad state <caminho>     estado de um arquivo da pasta
//! nuvrad events [desde]      eventos recentes
//! nuvrad queue               fila de envio (falhas, exclusões aguardando confirmação)
//! nuvrad trash-confirm       confirma o lote de exclusões que aguarda
//! nuvrad trash-undo          desfaz exclusões ainda não enviadas à lixeira do Drive
//! nuvrad retry               tenta de novo o que falhou
//! nuvrad drive-test ...      arnês de teste no Drive real, preso à pasta Nuvra-Teste
//! ```

mod account;
mod alert;
mod drive_test;
mod mount;
mod runner;
mod service;
mod workers;

use nuvra_core::ipc::{Client, Request, Response};
use nuvra_core::paths::Paths;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let paths = match Paths::from_env() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("nuvrad: {e}");
            return ExitCode::FAILURE;
        }
    };
    let cmd = args.first().map(String::as_str).unwrap_or("help");
    let req = match cmd {
        "run" => return runner::run(paths),
        "drive-test" => return drive_test::main(&paths, &args[1..]),
        "status" => Request::Status,
        "login" => Request::LoginStart,
        "logout" => Request::Logout,
        "resume" => Request::Resume,
        "pause" => match args.get(1).and_then(|h| h.parse().ok()) {
            Some(hours) => Request::Pause { hours },
            None => return usage(),
        },
        "state" => match args.get(1) {
            Some(p) => Request::ItemState { path: absolute(p) },
            None => return usage(),
        },
        "events" => Request::Events {
            since: args.get(1).and_then(|s| s.parse().ok()).unwrap_or(0),
            limit: None,
        },
        "queue" => Request::Queue,
        "trash-confirm" => Request::TrashConfirm,
        "trash-undo" => Request::TrashUndo,
        "retry" => Request::RetryFailed,
        "keep" | "cloud-only" | "unpin" => match args.get(1) {
            Some(p) => Request::Pin {
                path: absolute(p),
                pin: match args[0].as_str() {
                    "keep" => nuvra_core::model::Pin::Keep,
                    "cloud-only" => nuvra_core::model::Pin::CloudOnly,
                    _ => nuvra_core::model::Pin::None,
                },
            },
            None => return usage(),
        },
        "download" => match args.get(1) {
            Some(p) => Request::DownloadNow { path: absolute(p) },
            None => return usage(),
        },
        "send-anyway" | "keep-out" => match args.get(1) {
            Some(p) => Request::FolderPolicy {
                path: absolute(p),
                decision: if args[0] == "send-anyway" {
                    nuvra_core::loose::Decision::Send
                } else {
                    nuvra_core::loose::Decision::KeepOut
                },
            },
            None => return usage(),
        },
        "excluded" => Request::ExcludedFolders,
        "free" => match args.get(1) {
            Some(p) => Request::FreeSpace {
                path: absolute(p),
                confirm: args.get(2).is_some_and(|a| a == "--confirm"),
            },
            None => return usage(),
        },
        _ => return usage(),
    };
    let mut client = match Client::connect(&paths.socket()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!(
                "nuvrad: serviço não está rodando ({e}). Inicie com: systemctl --user start nuvra"
            );
            return ExitCode::FAILURE;
        }
    };
    match client.call(&req) {
        Ok(Response::Ok { data }) => {
            if cmd == "login" {
                if let Some(url) = data.get("url").and_then(|u| u.as_str()) {
                    println!("Abra no navegador para conectar a conta Google:\n{url}");
                    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
                    return ExitCode::SUCCESS;
                }
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&data).unwrap_or_default()
            );
            ExitCode::SUCCESS
        }
        Ok(Response::Error { code, message }) => {
            eprintln!("nuvrad: {message} ({code:?})");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("nuvrad: {e}");
            ExitCode::FAILURE
        }
    }
}

fn absolute(p: &str) -> std::path::PathBuf {
    let p = std::path::PathBuf::from(p);
    if p.is_absolute() {
        p
    } else {
        std::env::current_dir().map(|d| d.join(&p)).unwrap_or(p)
    }
}

fn usage() -> ExitCode {
    eprintln!(
        "uso: nuvrad run | status | login | logout | pause 2|8|24 | resume | state <caminho> | events [desde]\n       | queue | trash-confirm | trash-undo | retry\n       | keep|cloud-only|unpin|download <caminho> | free <caminho> [--confirm]\n       | excluded | send-anyway|keep-out <pasta>"
    );
    ExitCode::from(2)
}
