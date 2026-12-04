# Arquitetura do Nuvra

Estado em 04/12/2026: fundação (serviço, conta Google, índice da nuvem, pasta montada só
leitura). Envio, liberação de espaço, plugin do Dolphin, app de bandeja e instalador vêm depois.

## Peças

| Crate | O que faz |
|---|---|
| `nuvra-core` | Estado em SQLite, migrações, caminhos privados, instância única, protocolo local (IPC), índice da nuvem, cache de conteúdo. Toda regra de dados mora aqui. |
| `nuvra-drive` | Login OAuth (PKCE + retorno em `127.0.0.1`), cliente da API do Drive v3, trava da pasta de testes e Drive simulado para testes. |
| `nuvra-fs` | Pasta montada (FUSE): metadados sem download, conteúdo ao abrir, `.desktop` para Documentos Google. |
| `nuvra-service` | Binário `nuvrad`: serviço do usuário (systemd) e comandos locais. |

O serviço fala direto com o Google. Nenhum servidor da LarcherTech recebe arquivo, nome,
credencial ou telemetria.

## Onde ficam os dados

| Caminho | Conteúdo | Permissão |
|---|---|---|
| `$XDG_DATA_HOME/nuvra/state.db` | índice, estado local, eventos | 600 (pasta 700) |
| `$XDG_DATA_HOME/nuvra/token.json` | credencial do Google | 600 |
| `$XDG_DATA_HOME/nuvra/cache/<id>` | cópias baixadas (fora da pasta montada) | 600 |
| `$XDG_CONFIG_HOME/nuvra/config.json` | configuração | pasta 700 |
| `$XDG_RUNTIME_DIR/nuvra/nuvra.sock` | socket local | 600 (pasta 700) |
| `~/Nuvra/Google Drive` | pasta montada (configurável em `root`) | — |

`NUVRA_HOME=<dir>` concentra tudo em `<dir>/{data,config,run}` (testes e instâncias isoladas).

`config.json` (todos opcionais): `root`, `google_client_id`, `google_client_secret`,
`poll_seconds` (30), `auto_release_days` (30), `mount` (true). O identificador OAuth oficial
entra no build (`NUVRA_GOOGLE_CLIENT_ID`/`NUVRA_GOOGLE_CLIENT_SECRET`) e não fica no
repositório; quem compila informa o próprio. O identificador de app desktop do Google é
público por natureza — não é segredo, e o binário não o esconde.

## Estado durável (esquema 1)

- `items`: índice da nuvem. `id` = ID do Drive (identidade). `local_name` é só apresentação:
  `/` vira `∕`, repetidos ganham ` (2)` antes da extensão, e o nome fica estável enquanto o
  nome remoto e a pasta não mudam. Nada é renomeado na nuvem. `ino` é estável e nunca reutilizado.
- `local_state`: estados **separados** para a próxima etapa:
  - `presence` (`cloud`/`partial`/`local`) — quanto do conteúdo está na máquina;
  - `pin` (`none`/`keep`/`cloud_only`) — escolha do usuário. `keep` é fixação durável, não
    simples download;
  - `created_locally` — arquivo novo desta máquina (continua aqui depois de enviado);
  - `dirty` — alteração local ainda não confirmada na nuvem;
  - `confirmed_md5`/`confirmed_at_ms` — envio ou download conferido;
  - `delete_state` (`none`/`local_pending`/`remote_gone`) — exclusão é estado, não ação;
  - `last_access_ms` — base da liberação automática (só para `pin = none`, sem `dirty`).
- `cache_chunks`: partes do cache gravadas e sincronizadas (`fdatasync`) antes de marcadas.
- `events`: fonte de eventos para app e plugin (últimos 10.000).
- `meta`: `index_state`, `changes_cursor`, `root_id`, `account_state`, `paused_until_ms`, `quota`…

Migrações sobem `PRAGMA user_version`. Antes de migrar um banco com dados é feita uma cópia
`state.db.bak-v<N>-<ms>` (`VACUUM INTO`). Banco de esquema mais novo é recusado.

## Regras já implementadas

- **Índice**: o cursor de mudanças é capturado antes da carga completa; a carga fica em staging
  (retomável por página) e troca o índice numa transação só. Erro de rede/limite nunca vira
  "nuvem vazia". Consulta a cada 30 s, suspensa na pausa e com a conta desconectada.
  Espera crescente `min(2^n s + até 1 s, 64 s)` para 429, 403 de limite e 5xx.
- **Remoção na nuvem**: item com estado local a preservar não é apagado — fica oculto como
  `remote_gone`. Lixeira não aparece na pasta.
- **Conta**: `invalid_grant` = desconectada (tudo suspenso, credencial mantida até novo login).
  Falha de rede/5xx é transitória. `nuvrad logout` revoga e apaga só a credencial.
- **Pasta**: só leitura neste estágio (`EROFS` para gravar). Listar não baixa nada. Abrir baixa a
  primeira parte na hora e o resto em segundo plano (partes de 4 MiB, 4 em paralelo), confere
  o MD5 e só então marca `local`. Sem rede: o baixado abre; o só-nuvem falha com
  `ENETUNREACH`. Miniaturizadores e indexadores (Baloo, KIO thumbnail, Tracker) recebem
  `EACCES` em arquivo só-nuvem; a pasta é excluída do Baloo. Nunca monta por cima de pasta
  com arquivos; montagem velha do próprio Nuvra é desfeita.
- **Testes no Drive real**: só com `DriveClient::test_folder`, que liga a trava
  (`GuardedTransport`): leitura, listagem, escrita e movimento só dentro da pasta
  `Nuvra-Teste` (por ID, conferindo ancestrais); DELETE e lixeira sempre recusados; mudanças
  filtradas. A recusa acontece antes de o pedido sair da máquina.

## Protocolo local (IPC)

Uma linha JSON por pedido e por resposta no socket. Conexões de outro UID são recusadas
(`SO_PEERCRED`); limite de 32 conexões; prazo de 30 s por leitura/escrita.

```json
{"cmd":"status"}
{"cmd":"events","since":0,"limit":200}
{"cmd":"pause","hours":8}          // 2, 8 ou 24
{"cmd":"resume"}
{"cmd":"item_state","path":"/home/u/Nuvra/Google Drive/a.pdf"}   // fora da raiz: outside_root
{"cmd":"login_start"}               // devolve {"url": ...}
{"cmd":"logout"}
```

Resposta: `{"status":"ok","data":...}` ou `{"status":"error","code":"...","message":"..."}`.

## Comandos

```bash
cargo build --release                       # binário em target/release/nuvrad
nuvrad run                                  # serviço (o systemd chama este)
nuvrad status | events [desde]
nuvrad login | logout
nuvrad pause 2|8|24 | resume
nuvrad state <caminho>
nuvrad drive-test bootstrap                 # cria/acha Nuvra-Teste e mostra o ID
nuvrad drive-test index <ID>                # indexa só essa pasta, banco separado
```

Serviço do usuário: copiar `target/release/nuvrad` para `~/.local/bin/` e
`packaging/systemd/nuvra.service` para `~/.config/systemd/user/`, depois
`systemctl --user daemon-reload && systemctl --user enable --now nuvra`.

## Testes

```bash
cargo fmt --check && cargo clippy --workspace --all-targets && cargo test --workspace
# Montagem FUSE de verdade sem fusermount3 setuid (ex.: processo com NoNewPrivs):
NUVRA_REQUIRE_FUSE=1 unshare -Urm cargo test -p nuvra-fs
# Demonstração com 1.000 arquivos só na nuvem (contador de downloads em contadores.txt):
cargo run -p nuvra-fs --example demo_mount -- /tmp/nuvra-demo
```

Sem permissão de montar, os testes de montagem são pulados com aviso, a não ser com
`NUVRA_REQUIRE_FUSE=1`.

## Para o próximo estágio (envio e liberação)

- Reutilizar `CloudProvider` (acrescentar envio retomável), `Cache` (partes + MD5),
  `LocalState` (campos já existem) e `GuardedTransport` (já cobre `/upload/drive/v3/files`).
- Liberar espaço só com `confirmed_md5` igual ao MD5 atual da nuvem; qualquer falha na
  conferência = não apagar.
- Passar a montagem para leitura e escrita junto com a fila de envio (gravações em arquivo de
  trabalho no cache, `dirty = 1`, `fsync` antes de responder).
