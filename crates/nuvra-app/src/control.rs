//! Controlador do app: fala com o serviço pelo socket, monta o retrato da tela e executa as
//! ações pedidas. Toda decisão sobre arquivos é do serviço; aqui só se repassa o pedido ou se
//! abre algo no sistema (pasta, navegador).

use crate::prefs::AppPrefs;
use crate::reminders::{Notice, Problem, Reminders};
use crate::snapshot::{self, Raw, Snapshot};
use crate::update::{self, UpdateInfo};
use nuvra_core::config::PrefsPatch;
use nuvra_core::ipc::{Request, Response};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// O que o app pede ao sistema (trocável nos testes).
pub trait System: Send + Sync {
    /// Abre pasta ou endereço com o programa padrão (`xdg-open`).
    fn open(&self, target: &str) -> Result<(), String>;
    /// Roda um comando sem shell (ex.: `systemctl --user ...`).
    fn run(&self, program: &str, args: &[&str]) -> Result<(), String>;
    fn home(&self) -> PathBuf;
}

pub struct RealSystem;

impl System for RealSystem {
    fn open(&self, target: &str) -> Result<(), String> {
        std::process::Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("não deu para abrir: {e}"))
    }
    fn run(&self, program: &str, args: &[&str]) -> Result<(), String> {
        let st = std::process::Command::new(program)
            .args(args)
            .status()
            .map_err(|e| e.to_string())?;
        if st.success() {
            Ok(())
        } else {
            Err(format!("{program} terminou com erro"))
        }
    }
    fn home(&self) -> PathBuf {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| "/".into())
    }
}

pub const DRIVE_WEB: &str = "https://drive.google.com/drive/my-drive";
pub const SERVICE_UNIT: &str = "nuvra.service";

pub struct Controller {
    socket: PathBuf,
    prefs_path: PathBuf,
    sys: Arc<dyn System>,
    version: String,
    app: Mutex<AppPrefs>,
    update: Mutex<Option<UpdateInfo>>,
    reminders: Mutex<Reminders>,
}

impl Controller {
    pub fn new(socket: PathBuf, config_dir: &Path, sys: Arc<dyn System>, version: &str) -> Self {
        let prefs_path = AppPrefs::path(config_dir);
        Self {
            app: Mutex::new(AppPrefs::load(&prefs_path)),
            socket,
            prefs_path,
            sys,
            version: version.to_owned(),
            update: Mutex::new(None),
            reminders: Mutex::new(Reminders::default()),
        }
    }

    /// Pedido ao serviço com prazo curto (a tela nunca trava esperando).
    pub fn call(&self, req: &Request) -> Result<Value, String> {
        let s = UnixStream::connect(&self.socket).map_err(|_| "serviço parado".to_owned())?;
        s.set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        s.set_write_timeout(Some(Duration::from_secs(2)))
            .map_err(|e| e.to_string())?;
        let mut w = s.try_clone().map_err(|e| e.to_string())?;
        let mut line = serde_json::to_vec(req).map_err(|e| e.to_string())?;
        line.push(b'\n');
        w.write_all(&line)
            .map_err(|_| "serviço não respondeu".to_owned())?;
        let mut r = BufReader::new(s);
        let mut out = String::new();
        r.read_line(&mut out)
            .map_err(|_| "serviço não respondeu".to_owned())?;
        match serde_json::from_str::<Response>(&out).map_err(|e| e.to_string())? {
            Response::Ok { data } => Ok(data),
            Response::Error { message, .. } => Err(message),
        }
    }

    fn app(&self) -> std::sync::MutexGuard<'_, AppPrefs> {
        self.app.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn save_app(&self, f: impl FnOnce(&mut AppPrefs)) -> Result<(), String> {
        let mut a = self.app();
        f(&mut a);
        a.save(&self.prefs_path).map_err(|e| e.to_string())
    }

    pub fn app_prefs(&self) -> AppPrefs {
        self.app().clone()
    }

    pub fn snapshot(&self, now_ms: i64) -> Snapshot {
        let status = self.call(&Request::Status);
        let mut raw = Raw {
            servico: status.is_ok(),
            status: status.unwrap_or(Value::Null),
            ..Default::default()
        };
        if raw.servico {
            raw.queue = self.call(&Request::Queue).unwrap_or(Value::Null);
            raw.transfers = self.call(&Request::Transfers).unwrap_or(Value::Null);
            raw.history = self
                .call(&Request::History { limit: Some(300) })
                .unwrap_or(Value::Null);
            raw.excluded = self.call(&Request::ExcludedFolders).unwrap_or(Value::Null);
            raw.prefs = self.call(&Request::Prefs).unwrap_or(Value::Null);
        }
        let app = self.app().clone();
        let upd = self
            .update
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        snapshot::build(&raw, &app, upd.as_ref(), now_ms, &self.version)
    }

    /// Notificações devidas para o retrato atual (conta e falhas; repetem a cada 1 hora).
    pub fn due_notices(&self, s: &Snapshot, now_ms: i64) -> Vec<Notice> {
        let mut problems = Vec::new();
        // Lembrete de hora em hora só quando o Google recusou o acesso, não na instalação nova.
        if s.servico
            && s.avisos
                .iter()
                .any(|a| a["tipo"] == "conta" && a["revogada"] == true)
        {
            problems.push(Problem::Disconnected);
        }
        let fails: Vec<(String, String)> = s
            .avisos
            .iter()
            .filter(|a| a["tipo"] == "falha")
            .map(|a| {
                (
                    a["id"].as_str().unwrap_or_default().to_owned(),
                    a["nome"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        if !fails.is_empty() {
            problems.push(Problem::Failures(fails));
        }
        self.reminders
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .due(&problems, now_ms)
    }

    /// Consulta o GitHub se o usuário deixou ligado. Erro de rede = sem aviso.
    pub fn check_update(&self) -> Option<UpdateInfo> {
        if !self.app().avisar_versao {
            return None;
        }
        let found = update::check(&self.version).ok().flatten();
        *self.update.lock().unwrap_or_else(|p| p.into_inner()) = found.clone();
        found
    }

    /// "Atualizar agora": baixa o .deb oficial, confere o SHA-256 publicado e pede ao sistema
    /// para instalar (o polkit pede a senha de administrador quando o sistema exige). Depois
    /// reinicia o serviço; quem reabre a janela é o app (`reabrir` na resposta).
    fn install_update(&self, versao: Option<&str>) -> Result<Value, String> {
        let info = self
            .update
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or("Nenhuma versão nova encontrada agora. Procure de novo nas configurações.")?;
        if versao.is_some_and(|v| v != info.version) {
            return Err("O aviso era de outra versão. Procure de novo nas configurações.".into());
        }
        if !info.installable() {
            return Err(
                "Esta versão não tem instalador conferível. Baixe pela página do GitHub.".into(),
            );
        }
        let dir = self.sys.home().join(".cache/nuvra/atualizacao");
        let deb = update::download(&info, &dir, &self.version)
            .map_err(|e| format!("Não deu para baixar a versão {}: {e}", info.version))?;
        let deb_path = deb.to_str().ok_or("caminho do instalador inválido")?;
        let r = self
            .sys
            .run("pkexec", &["/usr/bin/apt-get", "install", "-y", deb_path]);
        let _ = std::fs::remove_file(&deb);
        r.map_err(|_| {
            "A instalação não terminou: a senha de administrador foi recusada ou outro \
             instalador está em uso. Nada mudou; tente de novo."
                .to_owned()
        })?;
        *self.update.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let _ = self
            .sys
            .run("systemctl", &["--user", "try-restart", SERVICE_UNIT]);
        Ok(json!({ "reabrir": true, "versao": info.version }))
    }

    fn status_path(&self, key: &str) -> Result<String, String> {
        self.call(&Request::Status)?
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| "serviço sem essa informação".into())
    }

    /// Liga/desliga início com o sistema: serviço (systemd do usuário) e app (autostart).
    pub fn set_autostart(&self, on: bool) -> Result<(), String> {
        let verb = if on { "enable" } else { "disable" };
        self.sys.run("systemctl", &["--user", verb, SERVICE_UNIT])?;
        let dir = self.sys.home().join(".config/autostart");
        let file = dir.join("nuvra-app.desktop");
        if on {
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            std::fs::write(&file, AUTOSTART_DESKTOP).map_err(|e| e.to_string())?;
        } else {
            match std::fs::remove_file(&file) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(())
    }

    /// Ao abrir o app. Na primeira vez (sem `app.json`) liga o início com o sistema, que é o
    /// padrão. Sempre: serviço parado = pede ao systemd do usuário para subir. O pacote nunca
    /// liga nada para todos os usuários; cada um liga o seu aqui.
    pub fn on_launch(&self) -> Result<(), String> {
        let first = !self.prefs_path.exists();
        if first {
            let on = self.app().iniciar_sistema;
            self.save_app(|_| {})?;
            if on {
                self.set_autostart(true)?;
            }
        }
        if self.call(&Request::Status).is_err() {
            self.sys
                .run("systemctl", &["--user", "start", SERVICE_UNIT])?;
        }
        Ok(())
    }

    /// Executa uma ação da tela. `escolher_*` e `alterar_pasta` sem caminho são do lado Tauri
    /// (diálogo de arquivos).
    pub fn action(&self, name: &str, args: &Value) -> Result<Value, String> {
        let s = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_owned);
        let path = |k: &str| -> Result<PathBuf, String> {
            s(k).map(PathBuf::from).ok_or_else(|| format!("falta {k}"))
        };
        match name {
            "pausar" => {
                let hours = args["horas"].as_u64().ok_or("falta horas")? as u32;
                self.call(&Request::Pause { hours })
            }
            "retomar" => self.call(&Request::Resume),
            "conectar" => {
                let r = self.call(&Request::LoginStart)?;
                let url = r["url"].as_str().ok_or("serviço não devolveu o endereço")?;
                if !url.starts_with("https://accounts.google.com/") {
                    return Err("endereço de login inesperado".into());
                }
                self.sys.open(url)?;
                Ok(json!({}))
            }
            "desconectar" => self.call(&Request::Logout),
            "tentar_de_novo" => self.call(&Request::RetryFailed),
            "decidir_pasta" => {
                let decision = serde_json::from_value(args["decisao"].clone())
                    .map_err(|_| "escolha inválida")?;
                self.call(&Request::FolderDecision {
                    id: s("id").ok_or("falta id")?,
                    decision,
                })
            }
            "lixeira_confirmar" => self.call(&Request::TrashConfirm),
            "lixeira_desfazer" => self.call(&Request::TrashUndo),
            "mostrar_na_pasta" => {
                let r = self.call(&Request::ItemPath {
                    id: s("item_id").ok_or("falta item_id")?,
                })?;
                let p = PathBuf::from(r["path"].as_str().ok_or("sem caminho")?);
                let dir = p.parent().map(Path::to_path_buf).unwrap_or(p);
                self.sys.open(&dir.to_string_lossy())?;
                Ok(json!({}))
            }
            "abrir_pasta" => {
                self.sys.open(&self.status_path("mount_path")?)?;
                Ok(json!({}))
            }
            "abrir_recuperacao" => {
                let p = self.status_path("recovery_path")?;
                self.sys.open(&p)?;
                Ok(json!({}))
            }
            "abrir_drive" => {
                self.sys.open(DRIVE_WEB)?;
                Ok(json!({}))
            }
            "baixar_instalador" => {
                let url = s("url").ok_or("falta url")?;
                if !update::trusted_url(&url) {
                    return Err("link fora do repositório oficial; nada foi aberto".into());
                }
                self.sys.open(&url)?;
                Ok(json!({}))
            }
            "previa_liberar" => {
                let r = self.call(&Request::FreeSpace {
                    path: path("caminho")?,
                    confirm: false,
                })?;
                Ok(json!({ "arquivos": r["files"], "bytes": r["bytes"], "pulados": Value::Null }))
            }
            "liberar" => self.call(&Request::FreeSpace {
                path: path("caminho")?,
                confirm: true,
            }),
            "baixar_agora" => self.call(&Request::DownloadNow {
                path: path("caminho")?,
            }),
            "alterar_pasta" => {
                let root = path("caminho")?;
                self.set_service_prefs(PrefsPatch {
                    root: Some(root),
                    ..Default::default()
                })
            }
            "salvar_prefs" => self.save_prefs(&args["prefs"]),
            "procurar_versao" => {
                let found = update::check(&self.version).map_err(|_| {
                    "Não deu para consultar o GitHub agora. Tente mais tarde.".to_owned()
                })?;
                *self.update.lock().unwrap_or_else(|p| p.into_inner()) = found.clone();
                Ok(json!({ "nova": found }))
            }
            "instalar_versao" => self.install_update(s("versao").as_deref()),
            "entendi" => {
                let seq = args["seq"].as_i64().ok_or("falta seq")?;
                self.save_app(|a| a.dismiss(seq))?;
                Ok(json!({}))
            }
            "versao_agora_nao" => {
                let v = s("versao").ok_or("falta versao")?;
                self.save_app(|a| a.versao_dispensada = Some(v))?;
                Ok(json!({}))
            }
            other => Err(format!("ação desconhecida: {other}")),
        }
    }

    fn save_prefs(&self, prefs: &Value) -> Result<Value, String> {
        let obj = prefs.as_object().ok_or("preferências inválidas")?;
        let mut service = serde_json::Map::new();
        for (k, v) in obj {
            match k.as_str() {
                "iniciar_sistema" => {
                    let on = v.as_bool().ok_or("valor inválido")?;
                    self.set_autostart(on)?;
                    self.save_app(|a| a.iniciar_sistema = on)?;
                }
                "avisar_versao" => {
                    let on = v.as_bool().ok_or("valor inválido")?;
                    self.save_app(|a| a.avisar_versao = on)?;
                    if !on {
                        *self.update.lock().unwrap_or_else(|p| p.into_inner()) = None;
                    }
                }
                _ => {
                    service.insert(k.clone(), v.clone());
                }
            }
        }
        if service.is_empty() {
            return Ok(json!({}));
        }
        let patch: PrefsPatch = serde_json::from_value(Value::Object(service))
            .map_err(|_| "preferência desconhecida ou valor inválido".to_owned())?;
        self.set_service_prefs(patch)
    }

    fn set_service_prefs(&self, patch: PrefsPatch) -> Result<Value, String> {
        let r = self.call(&Request::SetPrefs { prefs: patch })?;
        if r["restart_needed"].as_bool() == Some(true) {
            // Regras de pasta e caminho valem a partir do próximo início do serviço.
            self.sys
                .run("systemctl", &["--user", "restart", SERVICE_UNIT])?;
        }
        Ok(r)
    }
}

pub const AUTOSTART_DESKTOP: &str = "[Desktop Entry]
Type=Application
Name=Nuvra
Comment=Ícone do Nuvra na bandeja
Exec=nuvra --bandeja
Icon=nuvra
Terminal=false
X-GNOME-Autostart-enabled=true
";

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        home: PathBuf,
        runs: Mutex<Vec<String>>,
    }
    impl System for Fake {
        fn open(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn run(&self, p: &str, a: &[&str]) -> Result<(), String> {
            self.runs
                .lock()
                .unwrap()
                .push(format!("{p} {}", a.join(" ")));
            Ok(())
        }
        fn home(&self) -> PathBuf {
            self.home.clone()
        }
    }

    #[test]
    fn first_launch_turns_autostart_on_once_and_starts_the_service() {
        let t = tempfile::tempdir().unwrap();
        let sys = Arc::new(Fake {
            home: t.path().into(),
            ..Default::default()
        });
        let cfg = t.path().join(".config/nuvra");
        let ctl = Controller::new(t.path().join("sem.sock"), &cfg, sys.clone(), "0.1.0");
        ctl.on_launch().unwrap();
        assert!(cfg.join("app.json").exists());
        assert!(
            t.path()
                .join(".config/autostart/nuvra-app.desktop")
                .exists()
        );
        assert_eq!(
            *sys.runs.lock().unwrap(),
            [
                "systemctl --user enable nuvra.service",
                "systemctl --user start nuvra.service"
            ]
        );

        // Usuário desligou depois: abrir de novo não religa, só sobe o serviço parado.
        ctl.set_autostart(false).unwrap();
        sys.runs.lock().unwrap().clear();
        let ctl = Controller::new(t.path().join("sem.sock"), &cfg, sys.clone(), "0.1.0");
        ctl.on_launch().unwrap();
        assert_eq!(
            *sys.runs.lock().unwrap(),
            ["systemctl --user start nuvra.service"]
        );
        assert!(
            !t.path()
                .join(".config/autostart/nuvra-app.desktop")
                .exists()
        );
    }

    #[test]
    fn install_update_refuses_without_a_checkable_installer() {
        let t = tempfile::tempdir().unwrap();
        let sys = Arc::new(Fake {
            home: t.path().into(),
            ..Default::default()
        });
        let ctl = Controller::new(t.path().join("sem.sock"), t.path(), sys.clone(), "0.1.1");
        assert!(ctl.action("instalar_versao", &json!({})).is_err());
        *ctl.update.lock().unwrap() = Some(UpdateInfo {
            version: "0.1.3".into(),
            url: format!("https://github.com/{}/releases/tag/v0.1.3", update::REPO),
            sha256_url: None,
        });
        assert!(
            ctl.action("instalar_versao", &json!({ "versao": "0.1.2" }))
                .is_err()
        );
        assert!(
            ctl.action("instalar_versao", &json!({ "versao": "0.1.3" }))
                .is_err()
        );
        assert!(sys.runs.lock().unwrap().is_empty(), "nada é instalado");
    }

    #[test]
    fn hourly_account_reminder_only_when_google_refused() {
        let t = tempfile::tempdir().unwrap();
        let sys = Arc::new(Fake {
            home: t.path().into(),
            ..Default::default()
        });
        let ctl = Controller::new(t.path().join("sem.sock"), t.path(), sys, "0.1.0");
        let app = AppPrefs::default();
        let mut raw = Raw {
            servico: true,
            status: json!({ "account": "none" }),
            ..Default::default()
        };
        let nova = snapshot::build(&raw, &app, None, 0, "");
        assert!(ctl.due_notices(&nova, 0).is_empty());
        raw.status["account"] = json!("disconnected");
        let recusada = snapshot::build(&raw, &app, None, 0, "");
        assert_eq!(ctl.due_notices(&recusada, 0).len(), 1);
    }
}
