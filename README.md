# Nuvra

Sincronização do Google Drive para Linux, no estilo do OneDrive: uma pasta no computador que mostra todos os arquivos da nuvem sem baixar tudo, envia o que você coloca nela e nunca apaga uma cópia local antes de confirmar que ela está salva na nuvem.

> Em desenvolvimento — ainda não use como cópia principal dos seus arquivos. Já existem o serviço, o login Google, o índice da nuvem, a pasta montada, o envio, a liberação de espaço, os ícones no Dolphin, o app de bandeja e o script do pacote .deb; falta testar no Google Drive de verdade e publicar a primeira versão. Arquitetura em [`docs/arquitetura.md`](docs/arquitetura.md), provas de segurança em [`docs/provas.md`](docs/provas.md), pacote com `packaging/deb/build-deb.sh`.

## Compilar e testar

```bash
cargo build --release
cargo test --workspace
```

O Nuvra fala direto do seu computador com o Google: nenhum arquivo, nome de arquivo ou credencial passa por servidor da LarcherTech.

## Android

`apps/android` é o Nuvra para celular: backup das pastas escolhidas para o Drive (escopo `drive.file`), sem apagar nada. Detalhes em [`docs/arquitetura.md`](docs/arquitetura.md#android).

```bash
cd apps/android && ./gradlew testDebugUnitTest bundleRelease
```

## Licença

[MIT](LICENSE) — Copyright (c) 2026 LarcherTech. Pode usar, modificar e vender, desde que mantenha o aviso de copyright e a licença.
