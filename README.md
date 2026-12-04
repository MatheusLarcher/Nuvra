# Nuvra

Sincronização do Google Drive para Linux, no estilo do OneDrive: uma pasta no computador que mostra todos os arquivos da nuvem sem baixar tudo, envia o que você coloca nela e nunca apaga uma cópia local antes de confirmar que ela está salva na nuvem.

> Em desenvolvimento — ainda não use como cópia principal dos seus arquivos. Já existem o serviço, o login Google, o índice da nuvem e a pasta montada (só leitura); envio, liberação de espaço, ícones no Dolphin, app de bandeja e instalador vêm a seguir. Arquitetura, comandos e testes em [`docs/arquitetura.md`](docs/arquitetura.md).

## Compilar e testar

```bash
cargo build --release
cargo test --workspace
```

O Nuvra fala direto do seu computador com o Google: nenhum arquivo, nome de arquivo ou credencial passa por servidor da LarcherTech.

## Licença

[MIT](LICENSE) — Copyright (c) 2026 LarcherTech. Pode usar, modificar e vender, desde que mantenha o aviso de copyright e a licença.
