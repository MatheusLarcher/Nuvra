#!/usr/bin/env bash
# Roda todas as provas de segurança dos dados, na ordem: a trava da pasta de teste primeiro.
# Nada aqui fala com o Google de verdade: tudo usa o Drive simulado local.
#
#   scripts/provas.sh            Rust + FUSE + núcleo C++ do plugin + tela
#   SEM_FUSE=1 scripts/provas.sh pula a montagem real (ambiente sem /dev/fuse)
set -euo pipefail
cd "$(dirname "$0")/.."

passo() { printf '\n== %s\n' "$*"; }

passo "1. Trava da pasta Nuvra-Teste (antes de tudo)"
cargo test -q -p nuvra-drive --lib guard::
cargo test -q -p nuvra-drive --test index -- test_folder_mode bootstrap_creates_only
cargo test -q -p nuvra-drive --test upload -- test_folder_mode

passo "2. Quedas reais (SIGKILL) no envio e na liberação, disco cheio"
cargo test -q -p nuvra-drive --test provas_queda

passo "3. Envio, conflito, exclusão, recuperação, pastas fora do backup, liberação"
cargo test -q --workspace

passo "4. Pasta montada de verdade (FUSE): 1.000 itens só na nuvem, nada baixado"
if [ "${SEM_FUSE:-0}" = 1 ]; then
  echo "pulado (SEM_FUSE=1)"
elif [ -n "${NUVRA_FUSE_DIRETO:-}" ]; then
  NUVRA_REQUIRE_FUSE=1 cargo test -q -p nuvra-fs
else
  # Ambientes sem permissão de montar (ex.: dentro de outro app) usam um namespace próprio.
  NUVRA_REQUIRE_FUSE=1 unshare -Urm cargo test -q -p nuvra-fs
fi

passo "5. Núcleo do plugin do Dolphin (C++)"
cmake -S integrations/dolphin -B target/dolphin-build -DCMAKE_BUILD_TYPE=Release >/dev/null
cmake --build target/dolphin-build -j >/dev/null
ctest --test-dir target/dolphin-build --output-on-failure

passo "6. Tela do app (formatação, textos)"
node --test apps/desktop/tests/format.test.js

passo "Tudo passou."
