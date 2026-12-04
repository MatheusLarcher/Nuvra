//! Nomes locais. O Drive aceita o que o Linux não aceita (nomes repetidos na mesma pasta,
//! `/`, `.` e `..`). O nome local é só apresentação: nada é renomeado na nuvem.

use crate::model::ItemKind;

/// Barra divisória (U+2215), visualmente parecida com `/`.
pub const SLASH_SUBSTITUTE: char = '\u{2215}';
/// Limite de nome do Linux, em bytes.
const NAME_MAX: usize = 255;
/// Extensão dos atalhos que abrem no navegador.
pub const LINK_EXT: &str = ".desktop";

pub fn sanitize(remote: &str) -> String {
    let mut s: String = remote
        .chars()
        .map(|c| match c {
            '/' => SLASH_SUBSTITUTE,
            '\0' => '_',
            c => c,
        })
        .collect();
    if s.is_empty() || s == "." || s == ".." {
        s = s.replace('.', "․"); // ponto de uma posição (U+2024)
        if s.is_empty() {
            s.push('_');
        }
    }
    truncate_bytes(&s, NAME_MAX - 16)
}

/// Nome local base (antes de desempatar repetidos).
pub fn local_base(remote: &str, kind: ItemKind) -> String {
    let s = sanitize(remote);
    match kind {
        ItemKind::Link => format!("{s}{LINK_EXT}"),
        _ => s,
    }
}

/// `relatorio.pdf` + 2 → `relatorio (2).pdf`; pastas e nomes sem extensão ganham no fim.
pub fn with_suffix(base: &str, n: u32) -> String {
    let (stem, ext) = split_ext(base);
    format!("{stem} ({n}){ext}")
}

fn split_ext(name: &str) -> (&str, &str) {
    if let Some(stem) = name.strip_suffix(LINK_EXT) {
        let (s, e) = split_ext(stem);
        // mantém ".pdf.desktop" junto
        let e_len = e.len() + LINK_EXT.len();
        return (s, &name[name.len() - e_len..]);
    }
    match name.rfind('.') {
        Some(i) if i > 0 && name.len() - i <= 10 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

fn truncate_bytes(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_without_touching_remote() {
        assert_eq!(sanitize("a/b"), "a∕b");
        assert_eq!(sanitize(".."), "․․");
        assert_eq!(sanitize(""), "_");
        assert_eq!(local_base("Planilha", ItemKind::Link), "Planilha.desktop");
        assert!(sanitize(&"é".repeat(300)).len() <= 239);
    }

    #[test]
    fn suffix_goes_before_extension() {
        assert_eq!(with_suffix("rel.pdf", 2), "rel (2).pdf");
        assert_eq!(with_suffix("Fotos", 3), "Fotos (3)");
        assert_eq!(with_suffix("Doc.desktop", 2), "Doc (2).desktop");
        assert_eq!(with_suffix(".bashrc", 2), ".bashrc (2)");
    }
}
