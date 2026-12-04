//! Ícone na bandeja pelo padrão do KDE (StatusNotifierItem), em Rust puro sobre D-Bus.
//! O clique esquerdo chega como `activate` (abre a janela); o menu do botão direito tem
//! "Abrir Nuvra" também, para nunca deixar a janela inacessível.

use std::sync::mpsc::Sender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    Open,
    Pause(u32),
    Resume,
    OpenFolder,
    OpenDrive,
    Quit,
}

const SVG_OK: &str = include_str!("../../../apps/desktop/icons/nuvra-tray-ok.svg");
const SVG_SINC: &str = include_str!("../../../apps/desktop/icons/nuvra-tray-sinc.svg");
const SVG_PAUSA: &str = include_str!("../../../apps/desktop/icons/nuvra-tray-pausa.svg");
const SVG_ERRO: &str = include_str!("../../../apps/desktop/icons/nuvra-tray-erro.svg");

/// Ícone (nome instalado e SVG embutido) e texto para cada estado da tela.
pub fn look(estado: &str) -> (&'static str, &'static str, &'static str) {
    match estado {
        "em_dia" => ("nuvra-tray-ok", SVG_OK, "Tudo em dia"),
        "sincronizando" => ("nuvra-tray-sinc", SVG_SINC, "Sincronizando"),
        "pausado" => ("nuvra-tray-pausa", SVG_PAUSA, "Pausado"),
        "desconectado" => ("nuvra-tray-erro", SVG_ERRO, "Conta desconectada"),
        "sem_servico" => ("nuvra-tray-erro", SVG_ERRO, "Serviço parado"),
        _ => ("nuvra-tray-erro", SVG_ERRO, "Algo não foi enviado"),
    }
}

/// SVG → pixels ARGB (ordem de rede), como o StatusNotifierItem espera.
pub fn argb(svg: &str, size: u32) -> Option<ksni::Icon> {
    let tree = resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default()).ok()?;
    let mut pm = resvg::tiny_skia::Pixmap::new(size, size)?;
    let s = size as f32 / tree.size().width().max(tree.size().height());
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(s, s),
        &mut pm.as_mut(),
    );
    let mut data = Vec::with_capacity((size * size * 4) as usize);
    for px in pm.pixels() {
        let c = px.demultiply();
        data.extend_from_slice(&[c.alpha(), c.red(), c.green(), c.blue()]);
    }
    Some(ksni::Icon {
        width: size as i32,
        height: size as i32,
        data,
    })
}

pub struct NuvraTray {
    pub estado: String,
    pub tx: Sender<TrayEvent>,
}

impl NuvraTray {
    fn send(&self, e: TrayEvent) {
        let _ = self.tx.send(e);
    }
}

impl ksni::Tray for NuvraTray {
    fn id(&self) -> String {
        "nuvra".into()
    }
    fn title(&self) -> String {
        format!("Nuvra — {}", look(&self.estado).2)
    }
    fn category(&self) -> ksni::Category {
        ksni::Category::ApplicationStatus
    }
    fn status(&self) -> ksni::Status {
        match self.estado.as_str() {
            "em_dia" | "sincronizando" | "pausado" => ksni::Status::Active,
            _ => ksni::Status::NeedsAttention,
        }
    }
    fn icon_name(&self) -> String {
        look(&self.estado).0.into()
    }
    fn attention_icon_name(&self) -> String {
        look(&self.estado).0.into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let svg = look(&self.estado).1;
        [22, 32, 44, 64]
            .iter()
            .filter_map(|s| argb(svg, *s))
            .collect()
    }
    fn attention_icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icon_pixmap()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Nuvra".into(),
            description: look(&self.estado).2.into(),
            ..Default::default()
        }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(TrayEvent::Open);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{StandardItem, SubMenu};
        let item = |label: &str, e: TrayEvent| -> ksni::MenuItem<Self> {
            StandardItem {
                label: label.into(),
                activate: Box::new(move |t: &mut Self| t.send(e)),
                ..Default::default()
            }
            .into()
        };
        let mut m = vec![
            item("Abrir Nuvra", TrayEvent::Open),
            ksni::MenuItem::Separator,
        ];
        if self.estado == "pausado" {
            m.push(item("Retomar agora", TrayEvent::Resume));
        } else {
            m.push(
                SubMenu {
                    label: "Pausar".into(),
                    enabled: !matches!(self.estado.as_str(), "desconectado" | "sem_servico"),
                    submenu: vec![
                        item("2 horas", TrayEvent::Pause(2)),
                        item("8 horas", TrayEvent::Pause(8)),
                        item("24 horas", TrayEvent::Pause(24)),
                    ],
                    ..Default::default()
                }
                .into(),
            );
        }
        m.push(item("Abrir pasta", TrayEvent::OpenFolder));
        m.push(item("Drive na web", TrayEvent::OpenDrive));
        m.push(ksni::MenuItem::Separator);
        m.push(item("Fechar o app (o serviço continua)", TrayEvent::Quit));
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_state_has_an_icon_that_renders() {
        for e in [
            "em_dia",
            "sincronizando",
            "pausado",
            "erro",
            "desconectado",
            "sem_servico",
        ] {
            let (_, svg, _) = look(e);
            let icon = argb(svg, 22).expect("renderiza");
            assert_eq!(icon.data.len(), 22 * 22 * 4);
            // tem pixel visível (traço colorido)
            assert!(icon.data.chunks(4).any(|p| p[0] > 200));
        }
    }

    #[test]
    fn menu_switches_pause_and_resume() {
        use ksni::Tray;
        let (tx, _rx) = std::sync::mpsc::channel();
        let t = NuvraTray {
            estado: "pausado".into(),
            tx: tx.clone(),
        };
        let labels = |t: &NuvraTray| {
            t.menu()
                .iter()
                .filter_map(|m| match m {
                    ksni::MenuItem::Standard(s) => Some(s.label.clone()),
                    ksni::MenuItem::SubMenu(s) => Some(s.label.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(labels(&t).contains(&"Retomar agora".to_owned()));
        let t2 = NuvraTray {
            estado: "em_dia".into(),
            tx,
        };
        assert!(labels(&t2).contains(&"Pausar".to_owned()));
        assert_eq!(labels(&t2)[0], "Abrir Nuvra");
        assert_eq!(t2.status(), ksni::Status::Active);
    }
}
