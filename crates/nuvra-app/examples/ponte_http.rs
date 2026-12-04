//! Ponte de DESENVOLVIMENTO: serve a tela do app (`apps/desktop/ui`) no navegador e liga ao
//! serviço de verdade pelo mesmo controlador do app Tauri. Serve para testar a tela com o
//! `nuvrad` real enquanto o WebKitGTK não está instalado.
//!
//!   NUVRA_HOME=/tmp/nuvra-ponte nuvrad run &
//!   NUVRA_HOME=/tmp/nuvra-ponte cargo run -p nuvra-app --example ponte_http -- 8794
//!
//! Só escuta em 127.0.0.1. Abrir pasta, navegador e systemctl NÃO são executados: ficam
//! registrados em `<NUVRA_HOME>/ponte-sistema.log`, e o "home" do autostart é o NUVRA_HOME.

use nuvra_app::control::{Controller, System};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;

struct Registro {
    home: PathBuf,
}

impl Registro {
    fn anotar(&self, linha: &str) {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.home.join("ponte-sistema.log"))
            .expect("log da ponte");
        let _ = writeln!(f, "{linha}");
    }
}

impl System for Registro {
    fn open(&self, target: &str) -> Result<(), String> {
        self.anotar(&format!("abrir {target}"));
        Ok(())
    }
    fn run(&self, program: &str, args: &[&str]) -> Result<(), String> {
        self.anotar(&format!("{program} {}", args.join(" ")));
        Ok(())
    }
    fn home(&self) -> PathBuf {
        self.home.clone()
    }
}

const SHIM: &str = r#"// Imita a ponte do Tauri por HTTP (só na ponte de desenvolvimento).
(function () {
  const chamar = (cmd, args) => fetch('/__invoke', { method: 'POST', body: JSON.stringify({ cmd, args: args || {} }) })
    .then(async (r) => { const j = await r.json(); if (!r.ok) throw j.erro; return j.ok; });
  window.__TAURI__ = {
    core: { invoke: chamar },
    event: {
      listen: (nome, cb) => {
        if (nome === 'nuvra://estado') setInterval(() => chamar('estado').then((s) => cb({ payload: s })).catch(() => {}), 1500);
        return Promise.resolve(() => {});
      },
    },
  };
})();
"#;

fn main() {
    let porta: u16 = std::env::args()
        .nth(1)
        .and_then(|p| p.parse().ok())
        .unwrap_or(8794);
    let paths = nuvra_core::paths::Paths::from_env().expect("HOME/NUVRA_HOME");
    let home = PathBuf::from(std::env::var_os("NUVRA_HOME").expect("use NUVRA_HOME isolado"));
    let ui = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../apps/desktop/ui");
    let ctl = Arc::new(Controller::new(
        paths.socket(),
        &paths.config_dir,
        Arc::new(Registro { home }),
        env!("CARGO_PKG_VERSION"),
    ));
    if let Err(e) = ctl.on_launch() {
        eprintln!("primeira abertura: {e}");
    }
    let l = TcpListener::bind(("127.0.0.1", porta)).expect("porta ocupada");
    println!("ponte em http://127.0.0.1:{porta}/");
    for s in l.incoming().flatten() {
        let ctl = ctl.clone();
        let ui = ui.clone();
        std::thread::spawn(move || {
            let _ = atender(s, &ctl, &ui);
        });
    }
}

fn atender(mut s: TcpStream, ctl: &Controller, ui: &std::path::Path) -> std::io::Result<()> {
    let mut r = BufReader::new(s.try_clone()?);
    let mut linha = String::new();
    r.read_line(&mut linha)?;
    let mut partes = linha.split_whitespace();
    let (metodo, alvo) = (partes.next().unwrap_or(""), partes.next().unwrap_or("/"));
    let mut tamanho = 0usize;
    loop {
        let mut h = String::new();
        r.read_line(&mut h)?;
        if h.trim().is_empty() {
            break;
        }
        if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
            tamanho = v.trim().parse().unwrap_or(0);
        }
    }
    if metodo == "POST" && alvo == "/__invoke" {
        let mut corpo = vec![0; tamanho.min(1 << 20)];
        r.read_exact(&mut corpo)?;
        let v: Value = serde_json::from_slice(&corpo).unwrap_or(Value::Null);
        let args = &v["args"];
        let res = match v["cmd"].as_str() {
            Some("estado") => {
                serde_json::to_value(ctl.snapshot(nuvra_core::now_ms())).map_err(|e| e.to_string())
            }
            Some("acao") => {
                let nome = args["nome"].as_str().unwrap_or("");
                if nome.starts_with("escolher_") {
                    Ok(json!({}))
                } else {
                    ctl.action(nome, &args["args"])
                }
            }
            _ => Err("comando desconhecido".into()),
        };
        let (st, corpo) = match res {
            Ok(v) => ("200 OK", json!({ "ok": v })),
            Err(e) => ("400 Bad Request", json!({ "erro": e })),
        };
        return responder(&mut s, st, "application/json", corpo.to_string().as_bytes());
    }
    let caminho = alvo.split('?').next().unwrap_or("/");
    if caminho == "/__ponte.js" {
        return responder(&mut s, "200 OK", "text/javascript", SHIM.as_bytes());
    }
    let rel = if caminho == "/" {
        "index.html"
    } else {
        caminho.trim_start_matches('/')
    };
    if rel.contains("..") {
        return responder(&mut s, "404 Not Found", "text/plain", b"");
    }
    match std::fs::read(ui.join(rel)) {
        Ok(mut b) => {
            if rel == "index.html" {
                let html = String::from_utf8_lossy(&b)
                    .replace("connect-src ipc:", "connect-src 'self' ipc:")
                    .replace(
                        "<script src=\"texts.js\">",
                        "<script src=\"/__ponte.js\"></script>\n  <script src=\"texts.js\">",
                    );
                b = html.into_bytes();
            }
            let tipo = match rel.rsplit('.').next() {
                Some("html") => "text/html; charset=utf-8",
                Some("js") => "text/javascript; charset=utf-8",
                Some("css") => "text/css; charset=utf-8",
                Some("svg") => "image/svg+xml",
                Some("ttf") => "font/ttf",
                _ => "application/octet-stream",
            };
            responder(&mut s, "200 OK", tipo, &b)
        }
        Err(_) => responder(&mut s, "404 Not Found", "text/plain", b""),
    }
}

fn responder(s: &mut TcpStream, st: &str, tipo: &str, corpo: &[u8]) -> std::io::Result<()> {
    write!(
        s,
        "HTTP/1.1 {st}\r\nContent-Type: {tipo}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        corpo.len()
    )?;
    s.write_all(corpo)
}
