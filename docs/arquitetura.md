# Arquitetura do Nuvra

Estado em 04/12/2026: serviço, conta Google, índice da nuvem, pasta montada em leitura e escrita,
fila de envio, liberação de espaço, pastas fora do backup e plugin do Dolphin (código). App de
bandeja e instalador vêm depois.

## Peças

| Crate | O que faz |
|---|---|
| `nuvra-core` | Estado em SQLite, migrações, caminhos privados, instância única, protocolo local (IPC), índice da nuvem, cache de conteúdo. Toda regra de dados mora aqui. |
| `nuvra-drive` | Login OAuth (PKCE + retorno em `127.0.0.1`), cliente da API do Drive v3, trava da pasta de testes e Drive simulado para testes. |
| `nuvra-fs` | Pasta montada (FUSE): metadados sem download, conteúdo ao abrir, `.desktop` para Documentos Google. |
| `nuvra-service` | Binário `nuvrad`: serviço do usuário (systemd) e comandos locais. |
| `nuvra-app` | Lado nativo do app sem interface gráfica: retrato da tela, ações repassadas ao serviço, lembretes, aviso de versão (GitHub), bandeja (StatusNotifierItem), início com o sistema. Não decide nada sobre arquivos. |
| `apps/desktop` | App Tauri (`nuvra`): tela em HTML/JS (`ui/`, textos só em `ui/texts.js`) e `src-tauri/` (fora do workspace; precisa de WebKitGTK 4.1 -dev para compilar). |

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

## Estado durável (esquema 1; 2 e 3 abaixo)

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
  Quem avisa na tela é o serviço (`alert.rs`), não o app, que pode estar fechado: notificação
  crítica na hora, de novo a cada 10 min, e some quando a conta volta.
- **Pasta**: Listar não baixa nada. Abrir baixa a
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

## Envio (esquema 2)

- **Pasta em leitura e escrita.** Gravação vai para a cópia de trabalho no cache (`dirty = 1`);
  `LocalFiles` (memória) conta quem está gravando e uma revisão por arquivo. Ordem de trava:
  sempre `LocalFiles` antes do banco.
- **Identidade antes do efeito.** Item novo recebe na hora um ID do Drive reservado
  (`files.generateIds`, tabela `id_pool`, mínimo 50, validade 7 dias). Repetir a criação
  devolve 409 e é tratada como "já existe" (confere MD5). Sem ID reservado e sem rede, criar
  falha com `ENETUNREACH`. `items.remote = 0` = ainda só nesta máquina.
- **Fila `ops`** (`create_folder`/`upload`/`move`/`trash`, uma por item, coalescida), gravada
  antes de qualquer efeito remoto. Estados `queued`, `awaiting_confirmation`, `failed`.
  Falha transitória espera `5 s·2^n` (até 15 min); sem rede não conta tentativa; 8 tentativas
  = `failed`, com evento `<tipo>_failed {name, reason}` e cópia local mantida.
- **Upload retomável.** Espera 2 s sem gravação (`settle_ms`), 4 envios em paralelo
  (`upload_parallel`), sem limite de velocidade (`upload_kbps = 0`). A sessão e o MD5/tamanho
  do instantâneo ficam no payload antes do primeiro byte; reinício pergunta à sessão quanto
  já chegou. Só marca limpo se tamanho+MD5 da nuvem baterem e o arquivo não mudou nem está
  aberto para gravação; MD5 divergente reenvia.
- **Ignorados (ficam só locais):** `.part`, `.crdownload`, `~$…`, `.~lock…`; links simbólicos e
  arquivos especiais são recusados (`EPERM`). Renomear temporário para nome normal começa o envio.
- **Renomear/mover** = só metadados. Salvar por cima (`rename` de temporário sobre o original)
  mantém o mesmo arquivo do Drive.
- **Conflito** (nuvem mudou desde a base local): a nuvem fica com o nome original, a versão
  local sobe como `nome (conflito <PC> <dd-mm>).ext` (` 2`, ` 3`… se repetir). Risco
  conhecido: o Drive não tem `If-Match`; entre a conferência e a gravação há uma janela
  pequena — a versão anterior continua no histórico de revisões do Drive.
- **Apagar** = lixeira do Drive, nunca exclusão definitiva. Apagamentos esperam 3 s de calma;
  lote acima de 50 (`trash_confirm_threshold`) fica em `awaiting_confirmation` até
  `trash_confirm` ou `trash_undo` (desfaz e devolve os nomes).
- **Sumiu da nuvem:** cópia limpa → lixeira do computador (freedesktop, restaurável pelo
  Dolphin); alteração não enviada → `~/Nuvra/Recuperação/<data>/` com evento
  `recovered`. Mover falhou (disco cheio, lixeira indisponível) = arquivo fica
  onde está, evento `preserve_failed`.
- Arquivo criado nesta máquina continua local depois de enviado (`created_locally`).

IPC novo: `{"cmd":"queue"}` (resumo + itens com atenção), `{"cmd":"trash_confirm"}`,
`{"cmd":"trash_undo"}`, `{"cmd":"retry_failed"}`. CLI: `nuvrad queue | trash-confirm |
trash-undo | retry`.

## Manter, só na nuvem e liberar espaço

- Escolha por arquivo ou pasta (`local_state.pin`): `keep` baixa tudo e nunca libera sozinho;
  `cloud_only` libera depois de conferir. Numa pasta, vale para tudo dentro (escolhas anteriores
  dos itens de dentro são substituídas) e para o que chegar depois (vale a pasta mais próxima
  com escolha). "Baixar agora" baixa sem fixar.
- **Cada remoção** (`release::Releaser::release_one`) confere, nesta ordem: item já na nuvem,
  sem alteração, sem operação pendente/falha, fora de pasta ignorada, não fixado; cópia local
  com MD5 e tamanho iguais aos conferidos; **consulta ao Drive na hora** (existe, fora da
  lixeira, mesmo tamanho e MD5); pausa/conta; e, com a trava de `LocalFiles`, ninguém gravando
  e revisão igual à do início. Qualquer falha = não apaga, com motivo (`Skip`).
- A remoção grava "só na nuvem" no banco e só depois apaga o arquivo do cache. Queda entre os
  dois: `Releaser::recover()` (ao iniciar) apaga só o que o banco já registra como só nuvem,
  sem partes e sem alteração.
- **Automática** (a cada 10 min, nunca pausada/desconectada): arquivos baixados ao abrir após
  `auto_release_days` (30; 0 desliga) sem uso; arquivos "só na nuvem" 10 min depois do último
  uso. Nunca: criados/copiados nesta máquina, fixados, fora do backup, pendentes ou com erro.
  O mesmo laço baixa o que está fixado e ainda não chegou.
- Arquivo só aberto para leitura pode ser liberado; a próxima leitura baixa de novo.

IPC: `{"cmd":"pin","path":...,"pin":"keep|cloud_only|none"}`, `{"cmd":"download_now","path":...}`,
`{"cmd":"free_space","path":...,"confirm":false}` (prévia `{files, bytes}`; com `true` libera
em segundo plano). Resultado item a item nos eventos `download_report` / `release_report`
(`{done, bytes, not_done, items:[{id, name, reason}]}`, até 200 itens). Eventos: `released`,
`auto_released`, `pin_changed`. CLI: `nuvrad keep|cloud-only|unpin|download <caminho>`,
`nuvrad free <caminho> [--confirm]`.

## Pastas fora do backup (esquema 3)

- Fora do que sai da máquina: pasta com **mais** de `loose_files_limit` (2.000) arquivos
  criados/copiados aqui **diretamente** dentro dela (subpastas não contam), ou com nome de
  `excluded_folder_names` (`node_modules`, `.git`, `venv`, `.venv`, `__pycache__`, `.cache`,
  `target`, `.gradle`, `.tox`). Vale para tudo abaixo dela. Sem zip.
- Decidido na **admissão da fila** (`loose::LoosePolicy::admit`): envio e criação de pasta
  parados (reconferidos a cada 10 min); nenhum pedido sai para o Drive. Erro ao contar =
  fora (`Admission::Unknown`). Renomear, mover e lixeira do que já está na nuvem seguem.
- Aviso uma vez por pasta (evento `folder_excluded {name, reason, files}`); escolha gravada
  em `folder_policy` pelo ID da pasta: `keep_out` ou `send` (acorda a fila). Voltou para
  baixo do limite sem escolha: aviso some (`folder_included`).
- O que já subiu continua na nuvem; itens em pasta fora nunca são liberados.
- Cópia grande que esgota os IDs reservados busca mais 1.000 na hora.

IPC: `{"cmd":"excluded_folders"}`, `{"cmd":"folder_policy","path":...,"decision":"send|keep_out"}`.
CLI: `nuvrad excluded`, `nuvrad send-anyway|keep-out <pasta>`.

## Estado por item e plugin do Dolphin

`item_state` devolve, além de `presence`/`pin`/`dirty`/`error`: `badge`
(`cloud|local|pinned|syncing|error|excluded`), `badge_label`, `pin` efetivo (com a escolha da
pasta acima), `own_pin`, `remote`, `folder_decision` e `web_url`. Regras em
`nuvra-core/src/badge.rs`. Plugin: `integrations/dolphin/` (ver o README de lá).

## Contratos para o app (bandeja)

O app só lê e pede; quem decide envio, exclusão e cache é o serviço.

- **Progresso e estado geral:** `status` (conta, pausa, índice, montagem) + `queue`
  (`summary` por tipo/estado e `attention` com falhas e lote aguardando confirmação).
- **Histórico:** `events {since, limit}` (sequência crescente; guardar o último `seq`).
  Tipos relevantes: `uploaded`, `upload_failed`/`create_folder_failed`/`move_failed`/
  `trash_failed {name, reason}`, `conflict`, `trash_confirmation_needed`, `trash_queued`,
  `trash_confirmed`, `trash_undone`, `trashed`, `recovered` (cópia guardada em
  `Recuperação`), `remote_gone_preserved`, `preserve_failed`, `released`, `auto_released`,
  `release_report`, `download_report`, `folder_excluded`, `folder_included`,
  `folder_decision`, `pin_changed`, `paused`, `resumed`, `sync_error`, `queue_error`.
- **Avisos que pedem ação:** lote de exclusão acima de 50 → `trash_confirm` / `trash_undo`;
  pasta fora do backup → `excluded_folders` + `folder_policy`; falha de envio →
  `retry_failed`; alteração salva em `Recuperação` → abrir a pasta.
- **Liberar espaço de pasta:** `free_space {confirm:false}` para a prévia (arquivos e bytes),
  depois `free_space {confirm:true}`; o resultado item a item chega em `release_report`.
- **Pedidos novos do app:** `transfers` (progresso medido: `feitos`/`total`, velocidade só com
  janela ≥ 800 ms, senão `null`), `history {limit}` (últimos 30 dias, poda em 31 dias ou 200 mil
  linhas), `prefs`, `set_prefs {prefs}` (`upload_kbps`, `download_kbps`, `auto_release_days`,
  `loose_files_limit`, `excluded_folder_names`, `root`; campo desconhecido = erro; limites valem na
  hora, pastas e raiz devolvem `restart_needed` e o app reinicia `nuvra.service`),
  `folder_decision {id, decision}`, `item_path {id}`.
- **Retrato da tela** (montado em `nuvra-app/src/snapshot.rs`): `servico`, `estado`
  (`em_dia|sincronizando|pausado|erro|desconectado|sem_servico`), `conta`, `pausa_ate`, `resumo`,
  `transferencias`, `avisos` (`conta|falha|fora|lixeira|recuperacao|conflito|versao`), `historico`,
  `prefs`, `fora`, `versao`.
- **Preferências** (`config.json`, lidas ao iniciar o serviço): `auto_release_days`,
  `upload_parallel`, `upload_kbps`, `trash_confirm_threshold`, `loose_files_limit`,
  `excluded_folder_names`, `machine_name`, `poll_seconds`, `root`.

`config.json` novo: `upload_parallel`, `upload_kbps`, `settle_ms`, `trash_confirm_threshold`,
`loose_files_limit`, `excluded_folder_names`, `machine_name`.

Teste da tela com o serviço real sem WebKitGTK: `crates/nuvra-app/examples/ponte_http.rs` serve
`apps/desktop/ui` em `127.0.0.1` e repassa as ações ao `nuvrad` pelo mesmo controlador do app.
Rodar os dois com `NUVRA_HOME` e `HOME` isolados; abrir pasta, navegador e `systemctl` só são
anotados em `<NUVRA_HOME>/ponte-sistema.log`, nunca executados.

## Pacote .deb e início com o sistema

`packaging/deb/build-deb.sh` monta `target/deb/nuvra_<versão>_<arq>.deb` sem root
(`--validacao` = só o serviço, para conferir a estrutura). Conteúdo: `/usr/bin/nuvrad`,
`/usr/bin/nuvra`, `/usr/lib/systemd/user/nuvra.service`, atalho, ícones e os plugins do Dolphin
(opcionais: o pacote só recomenda o KDE). O identificador OAuth público entra por
`NUVRA_GOOGLE_CLIENT_ID` no build. O script recusa fechar o pacote se achar token, banco,
`config.json` ou o caminho da pasta pessoal de quem compilou.

A versão mínima de `libc6` em `Depends` é calculada dos símbolos `GLIBC_*` dos binários, então o
pacote só instala onde roda. Compilado no Ubuntu 26.04, exige glibc 2.43; para servir Kubuntu 25.04
e Debian 13 (glibc 2.41, já com KF6), o pacote de release precisa ser gerado numa dessas bases.

- O pacote não liga nada para todos os usuários. Na primeira abertura do app (sem `app.json`), o
  app liga o início com o sistema (`systemctl --user enable nuvra.service` + autostart da
  bandeja); serviço parado é iniciado. Desligar nas configurações desfaz os dois.
- Atualização: o serviço copia o banco antes de migrar (`state.db.v<N>.bak`). O app avisa versão
  nova do GitHub Releases (lista `releases`, não `releases/latest`, que ignora pré-lançamentos).
  "Atualizar agora" baixa o `.deb` oficial, confere o `.sha256` publicado, instala com
  `pkexec apt-get install`, reinicia o serviço e reabre o app; nada é instalado sem esse clique.
- Remover/expurgar nunca apaga `~/Nuvra`, `~/.local/share/nuvra` (inclui `token.json`) nem
  `~/.config/nuvra`; o `postrm` só informa onde ficaram.

## Página e política de privacidade

`site/` (PT e EN, estática) é publicada pelo GitHub Pages (`.github/workflows/pages.yml`) em
`https://nuvra.larchertech.com` (arquivo `site/CNAME`). A política descreve só o que o código faz:
escopo `drive`, dados guardados no computador, conexões com Google e GitHub (consulta de versão,
desligável), sem servidor da LarcherTech. Mudou o que o app acessa? Atualizar a política junto.
A seção `#android` cobre o app do celular (a Play exige o link também dentro do app).

## Android

`apps/android` (Kotlin + Compose, minSdk 26, pacote `com.larchertech.nuvra`). Não é cliente do
`nuvrad`: faz só backup de mão única, celular → Drive.

- Login: Google Identity `AuthorizationClient`, escopo `drive.file` (vê só o que o app criou). O
  token vem do Play Services a cada uso; nada é gravado em arquivo. 401 limpa o token e tenta uma vez.
- Pastas: seletor do Android (`OpenDocumentTree`) com permissão persistente; nomes começando com
  `.` são ignorados. Destino no Drive: `Nuvra - <nome do celular>/<pasta>/<subpastas>`.
- Envio: retomável em pedaços de 8 MiB, sessão guardada no SQLite; só conta como enviado se tamanho
  e MD5 do Drive baterem. Arquivo mudado sobe como nova revisão. Nenhuma chamada de apagar/lixeira.
  Pasta raiz ou subpasta mandada para a lixeira é recriada e tudo volta a subir.
- Agenda: WorkManager a cada 4 h + "Fazer backup agora"; padrão só Wi-Fi, opcional só carregando;
  cada rodada tem até 8 min e encadeia a continuação.
- Assinatura: chave de upload fora do repositório (`~/.config/nuvra-android/assinatura.properties`
  ou `NUVRA_ANDROID_ASSINATURA`); a Play reassina. O Google Cloud tem dois clientes OAuth Android
  (SHA-1 da chave de upload e SHA-1 da assinatura da Play). Build de debug usa sufixo `.dev`; o
  extra `demo` (só debug) mostra telas de exemplo para capturas da loja.
