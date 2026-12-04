#!/usr/bin/env bash
# Monta o pacote .deb do Nuvra (serviço + app + plugin do Dolphin) sem precisar de root.
#
#   packaging/deb/build-deb.sh                 # pacote completo (exige WebKitGTK/KF6 -dev)
#   packaging/deb/build-deb.sh --validacao     # só o serviço, para conferir a estrutura
#
# Saída: target/deb/nuvra_<versão>_<arq>.deb (+ .sha256). Binários vão para o GitHub Releases,
# nunca para o git. O identificador OAuth público entra por NUVRA_GOOGLE_CLIENT_ID no build;
# nenhum token nem dado pessoal é empacotado (o script confere antes de fechar o pacote).
set -euo pipefail

raiz="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$raiz"

validacao=0
for a in "$@"; do
  case "$a" in
    --validacao) validacao=1 ;;
    *) echo "opção desconhecida: $a" >&2; exit 2 ;;
  esac
done

versao="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
arq="$(dpkg --print-architecture)"
saida="$raiz/target/deb"
nome="nuvra_${versao}_${arq}"
[ "$validacao" = 1 ] && nome="${nome}_VALIDACAO-so-servico"
pkg="$saida/$nome"
rm -rf "$pkg"
mkdir -p "$pkg/DEBIAN" "$pkg/usr/bin" "$pkg/usr/lib/systemd/user" \
         "$pkg/usr/share/applications" "$pkg/usr/share/doc/nuvra" \
         "$pkg/usr/share/icons/hicolor/scalable/apps" "$pkg/usr/share/icons/hicolor/scalable/status"

# Caminhos desta máquina (ex.: pasta pessoal) não entram nos binários.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build --remap-path-prefix=$raiz=/src"

echo "== serviço"
cargo build --release --locked -p nuvra-service --bin nuvrad
install -m 755 target/release/nuvrad "$pkg/usr/bin/nuvrad"
install -m 644 packaging/deb/nuvra.service "$pkg/usr/lib/systemd/user/nuvra.service"

if [ "$validacao" = 0 ]; then
  echo "== app"
  cargo build --release --locked --manifest-path apps/desktop/src-tauri/Cargo.toml \
    --features tauri/custom-protocol
  install -m 755 apps/desktop/src-tauri/target/release/nuvra "$pkg/usr/bin/nuvra"
  install -m 644 packaging/deb/nuvra.desktop "$pkg/usr/share/applications/nuvra.desktop"

  echo "== plugin do Dolphin"
  b="$saida/build-dolphin"
  rm -rf "$b"
  cmake -S integrations/dolphin -B "$b" -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_INSTALL_PREFIX=/usr -DKDE_INSTALL_USE_QT_SYS_PATHS=ON -DBUILD_TESTING=OFF
  cmake --build "$b" -j"$(nproc)"
  DESTDIR="$pkg" cmake --install "$b"
  ls "$pkg"/usr/lib/*/qt6/plugins/kf6/overlayicon/*.so >/dev/null \
    || { echo "plugin não foi gerado (faltam pacotes KF6 -dev?)" >&2; exit 1; }
fi

install -m 644 apps/desktop/icons/nuvra.svg "$pkg/usr/share/icons/hicolor/scalable/apps/nuvra.svg"
for i in apps/desktop/icons/nuvra-tray-*.svg; do
  install -m 644 "$i" "$pkg/usr/share/icons/hicolor/scalable/status/"
done

cat > "$pkg/usr/share/doc/nuvra/copyright" <<'EOF'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: Nuvra
Source: https://github.com/MatheusLarcher/Nuvra

Files: *
Copyright: LarcherTech
License: MIT
 Ver o arquivo LICENSE do repositório.

Files: interface/fontes (IBM Plex, embutidas no app)
Copyright: IBM Corp.
License: OFL-1.1
EOF
cat > "$pkg/usr/share/doc/nuvra/LEIA-ME" <<'EOF'
Onde o Nuvra guarda as coisas (nunca apagadas ao remover o pacote):
  ~/Nuvra                 pasta do Google Drive e a pasta Recuperação
  ~/.local/share/nuvra    banco, cache e conexão com o Google (token.json, só seu usuário lê)
  ~/.config/nuvra         configurações
Início com o sistema: ligado na primeira abertura do app; desligue nas configurações do app.
Atualizações: o app avisa quando sai versão nova no GitHub e só instala quando você clica em
"Atualizar agora" (confere o SHA-256 publicado; o sistema pode pedir a senha de administrador).
EOF
chmod 644 "$pkg/usr/share/doc/nuvra/"*

for s in postinst postrm prerm; do
  install -m 755 "packaging/deb/$s" "$pkg/DEBIAN/$s"
done

# A glibc mínima sai dos símbolos que os binários realmente usam: um número fixo deixaria o apt
# instalar num sistema mais velho e o programa falharia ao abrir ("GLIBC_2.xx not found").
# Para alcançar distribuições mais antigas, gere o pacote numa base mais antiga.
glibc_min="$(find "$pkg/usr" -type f \( -perm -u+x -o -name '*.so' \) -exec objdump -T {} + 2>/dev/null \
  | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -1)"
[ -n "$glibc_min" ] || { echo "não deu para ler a versão da glibc dos binários" >&2; exit 1; }
if [ "$validacao" = 1 ]; then
  depends="fuse3, libc6 (>= $glibc_min)"
  descr="Nuvra (VALIDAÇÃO: só o serviço, sem app e sem plugin — não distribuir)"
else
  depends="fuse3, libc6 (>= $glibc_min), libwebkit2gtk-4.1-0, libgtk-3-0t64 | libgtk-3-0, libdbus-1-3, xdg-utils"
  descr="Google Drive no Linux com cópia segura e espaço livre no disco"
fi
tamanho="$(du -sk --exclude=DEBIAN "$pkg" | cut -f1)"
cat > "$pkg/DEBIAN/control" <<EOF
Package: nuvra
Version: $versao
Architecture: $arq
Maintainer: LarcherTech <https://github.com/MatheusLarcher/Nuvra/issues>
Installed-Size: $tamanho
Depends: $depends
Recommends: dolphin, libkf6kiowidgets6
Section: net
Priority: optional
Homepage: https://nuvra.larchertech.com
Description: $descr
 Mostra o Google Drive como uma pasta comum: os arquivos só da nuvem não
 ocupam disco e baixam quando abertos. Arquivos locais são enviados e só
 saem do disco depois que o Google confirma a cópia exata.
 .
 Inclui o serviço por usuário (systemd --user), o app com ícone na bandeja e,
 se o Dolphin (KDE) estiver instalado, ícones de estado e menu no botão direito.
 Remover o pacote nunca apaga arquivos, banco nem a conexão com a conta.
EOF

echo "== auditoria de vazamento"
problemas=0
if grep -rIl --exclude-dir=DEBIAN -e 'ya29\.' -e 'refresh_token"' -e '1//0' -e 'BEGIN .*PRIVATE KEY' "$pkg" 2>/dev/null; then
  problemas=1
fi
# Caminhos pessoais desta máquina não podem ir no pacote (texto e binários).
if grep -rl -a -e "/home/$USER" "$pkg" 2>/dev/null | grep -v '/build-dolphin/'; then
  problemas=1
fi
if find "$pkg" -name 'token.json' -o -name '*.db' -o -name 'config.json' | grep -q .; then
  find "$pkg" -name 'token.json' -o -name '*.db' -o -name 'config.json'
  problemas=1
fi
[ "$problemas" = 0 ] || { echo "auditoria falhou: veja acima" >&2; exit 1; }
echo "ok"

find "$pkg" -type d -exec chmod 755 {} +
deb="$saida/$nome.deb"
dpkg-deb --root-owner-group -Zxz --build "$pkg" "$deb" >/dev/null
(cd "$saida" && sha256sum "$nome.deb" > "$nome.deb.sha256")
echo
echo "pacote:  $deb"
echo "data:    $(date -r "$deb" '+%Y-%m-%d %H:%M')"
echo "tamanho: $(du -h "$deb" | cut -f1) ($(stat -c %s "$deb") bytes)"
echo "sha256:  $(cut -d' ' -f1 "$deb.sha256")"
