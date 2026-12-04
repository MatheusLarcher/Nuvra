//! Quando avisar por notificação: conta desconectada e falha de envio avisam na hora e repetem
//! a cada 1 hora até resolver. Várias falhas viram um aviso só; falha nova avisa na hora.

use std::collections::{BTreeSet, HashMap};

pub const REPEAT_MS: i64 = 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    Disconnected,
    /// Falhas de envio: (id do aviso, nome do arquivo).
    Failures(Vec<(String, String)>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Aviso que a tela deve destacar ao clicar na notificação.
    pub focus: String,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Reminders {
    last: HashMap<&'static str, i64>,
    seen_failures: BTreeSet<String>,
}

impl Reminders {
    /// Problemas atuais → notificações a mostrar agora (no máximo uma por tipo).
    pub fn due(&mut self, problems: &[Problem], now_ms: i64) -> Vec<Notice> {
        let mut out = Vec::new();
        let mut active = Vec::new();
        for p in problems {
            match p {
                Problem::Disconnected => {
                    active.push("conta");
                    if self.should("conta", now_ms, false) {
                        out.push(Notice {
                            focus: "conta".into(),
                            text: "Nuvra: conta do Google desconectada. Clique para conectar."
                                .into(),
                        });
                    }
                }
                Problem::Failures(list) if !list.is_empty() => {
                    active.push("falhas");
                    let ids: BTreeSet<String> = list.iter().map(|(id, _)| id.clone()).collect();
                    let new = ids.difference(&self.seen_failures).next().is_some();
                    self.seen_failures = ids;
                    if self.should("falhas", now_ms, new) {
                        let (id, name) = &list[0];
                        let text = if list.len() == 1 {
                            format!("Nuvra: {name} não foi enviado. Clique para ver o motivo.")
                        } else {
                            format!(
                                "Nuvra: {} arquivos não foram enviados. Clique para ver.",
                                list.len()
                            )
                        };
                        out.push(Notice {
                            focus: id.clone(),
                            text,
                        });
                    }
                }
                Problem::Failures(_) => {}
            }
        }
        // Resolvido: esquece, para avisar na hora se voltar.
        self.last.retain(|k, _| active.contains(k));
        if !active.contains(&"falhas") {
            self.seen_failures.clear();
        }
        out
    }

    fn should(&mut self, key: &'static str, now: i64, force: bool) -> bool {
        let due = force
            || match self.last.get(key) {
                None => true,
                Some(t) => now - t >= REPEAT_MS,
            };
        if due {
            self.last.insert(key, now);
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fail(ids: &[&str]) -> Problem {
        Problem::Failures(
            ids.iter()
                .map(|i| (i.to_string(), format!("{i}.txt")))
                .collect(),
        )
    }

    #[test]
    fn hourly_until_resolved_without_duplicates() {
        let mut r = Reminders::default();
        let m = 60_000;
        assert_eq!(r.due(&[Problem::Disconnected], 0).len(), 1);
        // a cada checagem (ex.: 2 s) não repete
        for t in (1..59).map(|x| x * m) {
            assert!(r.due(&[Problem::Disconnected], t).is_empty());
        }
        assert_eq!(r.due(&[Problem::Disconnected], 60 * m).len(), 1);
        // resolveu e voltou: avisa na hora
        assert!(r.due(&[], 61 * m).is_empty());
        assert_eq!(r.due(&[Problem::Disconnected], 62 * m).len(), 1);
    }

    #[test]
    fn failures_grouped_and_new_one_notifies_now() {
        let mut r = Reminders::default();
        let n = r.due(&[fail(&["a"])], 0);
        assert_eq!(n[0].focus, "a");
        assert!(n[0].text.contains("a.txt"));
        assert!(r.due(&[fail(&["a"])], 10_000).is_empty());
        let n = r.due(&[fail(&["a", "b"])], 20_000);
        assert_eq!(n.len(), 1);
        assert!(n[0].text.contains("2 arquivos"));
        // uma resolvida, sem nova: espera a hora
        assert!(r.due(&[fail(&["b"])], 30_000).is_empty());
        assert_eq!(r.due(&[fail(&["b"])], 20_000 + REPEAT_MS).len(), 1);
    }

    #[test]
    fn both_problems_one_notice_each() {
        let mut r = Reminders::default();
        assert_eq!(r.due(&[Problem::Disconnected, fail(&["x"])], 0).len(), 2);
    }
}
