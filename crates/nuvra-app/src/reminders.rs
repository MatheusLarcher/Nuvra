//! Quando notificar falha de envio: na hora, e de novo a cada 1 hora até resolver. Várias falhas
//! viram um aviso só; falha nova avisa na hora. Conta desconectada quem avisa é o serviço.

use std::collections::BTreeSet;

pub const REPEAT_MS: i64 = 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    /// Aviso que a tela deve destacar ao clicar na notificação.
    pub focus: String,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Reminders {
    last_ms: Option<i64>,
    seen: BTreeSet<String>,
}

impl Reminders {
    /// Falhas atuais (id do aviso, nome do arquivo) → notificação a mostrar agora.
    pub fn due(&mut self, failures: &[(String, String)], now_ms: i64) -> Option<Notice> {
        let ids: BTreeSet<String> = failures.iter().map(|(id, _)| id.clone()).collect();
        let new = !ids.is_subset(&self.seen);
        self.seen = ids;
        let Some((id, name)) = failures.first() else {
            // Resolvido: esquece, para avisar na hora se voltar.
            self.last_ms = None;
            return None;
        };
        if !new && self.last_ms.is_some_and(|t| now_ms - t < REPEAT_MS) {
            return None;
        }
        self.last_ms = Some(now_ms);
        Some(Notice {
            focus: id.clone(),
            text: if failures.len() == 1 {
                format!("Nuvra: {name} não foi enviado. Clique para ver o motivo.")
            } else {
                format!(
                    "Nuvra: {} arquivos não foram enviados. Clique para ver.",
                    failures.len()
                )
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fail(ids: &[&str]) -> Vec<(String, String)> {
        ids.iter()
            .map(|i| (i.to_string(), format!("{i}.txt")))
            .collect()
    }

    #[test]
    fn hourly_until_resolved_without_duplicates() {
        let mut r = Reminders::default();
        let m = 60_000;
        assert!(r.due(&fail(&["a"]), 0).is_some());
        // a cada checagem (ex.: 2 s) não repete
        for t in (1..59).map(|x| x * m) {
            assert!(r.due(&fail(&["a"]), t).is_none());
        }
        assert!(r.due(&fail(&["a"]), 60 * m).is_some());
        // resolveu e voltou: avisa na hora
        assert!(r.due(&[], 61 * m).is_none());
        assert!(r.due(&fail(&["a"]), 62 * m).is_some());
    }

    #[test]
    fn failures_grouped_and_new_one_notifies_now() {
        let mut r = Reminders::default();
        let n = r.due(&fail(&["a"]), 0).unwrap();
        assert_eq!(n.focus, "a");
        assert!(n.text.contains("a.txt"));
        assert!(r.due(&fail(&["a"]), 10_000).is_none());
        let n = r.due(&fail(&["a", "b"]), 20_000).unwrap();
        assert!(n.text.contains("2 arquivos"));
        // uma resolvida, sem nova: espera a hora
        assert!(r.due(&fail(&["b"]), 30_000).is_none());
        assert!(r.due(&fail(&["b"]), 20_000 + REPEAT_MS).is_some());
    }
}
