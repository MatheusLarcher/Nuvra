# Nuvra no Dolphin (KDE Plasma 6)

Dois plugins pequenos que só conversam com o serviço `nuvrad` pelo socket local:

- `nuvraoverlay` (`kf6/overlayicon`): ícone de estado no canto de arquivos e pastas.
- `nuvraactions` (`kf6/kfileitemaction`): submenu **Nuvra** no botão direito.

Nenhum dos dois apaga, baixa ou envia nada: o pedido vai para o serviço, que faz todas as
conferências. Fora da pasta do Nuvra, com o serviço parado ou com a pasta desmontada, não
aparece ícone nem menu, e o Dolphin não espera (prazo de 150 ms para ícone, 300 ms para o
menu; uma falha do serviço é lembrada por 5 s).

Em Plasma 5 e outros ambientes, a pasta e o app funcionam; ícones e menu não aparecem.

## Ícones

`icons/nuvra-*.svg` (16×16, traço sobre disco com halo branco). Significado e prévia em tema
claro e escuro: `icons/legenda.html`. Cada SVG tem `<title>`/`<desc>` em português, e o
submenu mostra o estado em texto ("Estado: Só na nuvem").

| Ícone | Estado do serviço (`badge`) |
|---|---|
| `nuvra-cloud` | `cloud` — só na nuvem |
| `nuvra-local` | `local` — na máquina |
| `nuvra-pinned` | `pinned` — sempre na máquina |
| `nuvra-syncing` | `syncing` — enviando, baixando ou na fila |
| `nuvra-error` | `error` — envio falhou |
| `nuvra-excluded` | `excluded` — fora do backup |

Pasta: fora do backup se ela está fora; senão erro > sincronizando > nuvem > check.

## Menu

Manter na máquina / Deixar só na nuvem (marcados conforme o estado), Baixar agora (há algo só
na nuvem), Liberar espaço (há algo baixado; mostra quantos arquivos e quanto espaço antes),
Enviar mesmo assim / Manter fora do backup (só em pasta fora do backup), Ver no Google Drive
(item já enviado, um só selecionado).

## Compilar e testar

```bash
cmake -S integrations/dolphin -B build-dolphin && cmake --build build-dolphin
ctest --test-dir build-dolphin --output-on-failure
```

Sem `extra-cmake-modules`, `libkf6kio-dev`, `libkf6coreaddons-dev` e `qt6-base-dev`, só o
núcleo e os testes são compilados. A instalação definitiva (plugins em
`/usr/lib/.../qt6/plugins/kf6/...` e ícones em `hicolor/scalable/emblems`) é feita pelo
pacote `.deb`; não copiar à mão para pastas do sistema.

Teste visual sem instalar: abrir um Dolphin separado com
`QT_PLUGIN_PATH=build-dolphin/bin XDG_DATA_DIRS=<pasta com icons/hicolor>:$XDG_DATA_DIRS dolphin --new-window`.
