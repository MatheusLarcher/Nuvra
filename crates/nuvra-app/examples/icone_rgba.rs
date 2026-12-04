//! Gera pixels RGBA crus de um SVG (para montar os PNG do ícone do app sem ferramenta externa).
//! Uso: icone_rgba <arquivo.svg> <tamanho> <saida.rgba>
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let svg = std::fs::read_to_string(&a[1]).expect("svg");
    let size: u32 = a[2].parse().expect("tamanho");
    let icon = nuvra_app::tray::argb(&svg, size).expect("render");
    let rgba: Vec<u8> = icon
        .data
        .chunks(4)
        .flat_map(|p| [p[1], p[2], p[3], p[0]])
        .collect();
    std::fs::write(&a[3], rgba).expect("gravar");
}
