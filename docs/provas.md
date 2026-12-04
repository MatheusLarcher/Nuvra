# Provas de segurança dos dados

Como rodar tudo, na ordem certa (trava da pasta de teste primeiro):

```bash
scripts/provas.sh          # Rust, quedas reais, FUSE, núcleo do plugin e tela
SEM_FUSE=1 scripts/provas.sh   # sem /dev/fuse
```

Nada do script fala com o Google: tudo roda contra o **Drive simulado** local
(`crates/nuvra-drive/src/testing.rs`), que injeta rede caída, erro do servidor, resposta
perdida, envio corrompido, sessão expirada e exclusão por outro aparelho.

"Queda real" = o processo que envia ou libera é morto com SIGKILL (sem chance de arrumar nada)
enquanto o Drive simulado continua vivo em outro processo, como o Google continuaria
(`crates/nuvra-drive/tests/provas_queda.rs`).

## Os 9 cenários

| # | Cenário | Como foi provado | Teste |
|---|---|---|---|
| 1 | Rede cai no meio do envio → arquivo fica na máquina e o envio retoma | simulado | `upload::interrupted_upload_resumes_after_restart_without_resending_everything`, `upload::offline_and_paused_lose_nothing_and_queue_survives_reopen` |
| 2 | Processo morto antes, no meio e depois do envio (antes de o app saber) e no meio da liberação | **queda real (SIGKILL)** | `provas_queda::kill_before_during_and_after_upload_never_loses_the_file`, `provas_queda::kill_at_each_release_step_never_deletes_unconfirmed_and_reopens_intact`; além de `release::crash_at_each_boundary_is_recoverable` e `nuvra-service/tests/smoke.rs::killed_service_restarts_without_losing_state` |
| 3 | Checksum diferente → não libera, reenvia | simulado | `upload::checksum_mismatch_resends_and_never_marks_clean`, `release::every_doubt_keeps_the_local_copy` |
| 4 | Arquivo alterado depois do envio → não libera | simulado | `release::local_copy_different_from_confirmed_is_never_removed`, `release::changes_between_checks_abort` (inclui escritor local aberto) |
| 5 | Desconectado, sem internet ou pausado → nenhuma liberação | simulado | `release::every_doubt_keeps_the_local_copy` (pausa e conta conferidas de novo sob trava, logo antes de apagar) |
| 6 | Apagado na nuvem com alteração local pendente → cópia vai para Recuperação | simulado | `upload::remote_deletion_keeps_local_changes_in_recovery_and_clean_copies_in_trash`, `index::remote_removal_preserves_local_state` |
| 7 | Pasta fora do backup e arquivo com erro nunca entram em "liberar espaço" | simulado | `release::temporary_unsent_and_excluded_files_are_never_released`, `loose::excluded_folders_are_never_released` |
| 8 | Abrir pasta com 1.000 arquivos só na nuvem → zero downloads | **montagem FUSE real** + Drive simulado (contador de pedidos de conteúdo) | `nuvra-fs/tests/mount.rs::browsing_1000_cloud_only_items_downloads_nothing`, `thumbnailers_and_indexers_get_no_cloud_content` |
| 9 | Conflito → as duas versões existem no fim | simulado | `upload::conflict_keeps_both_versions` |

Extras pedidos:

- **Trava da pasta de teste** (recusa escrita, movimento e exclusão fora de `Nuvra-Teste`,
  conferindo origem, destino e ancestrais pelo ID; nunca exclui de vez):
  `guard::refuses_everything_outside_and_never_deletes`, `guard::changes_outside_root_are_filtered`,
  `guard::query_parser_is_strict`, `index::test_folder_mode_sees_only_its_subtree`,
  `index::bootstrap_creates_only_the_test_folder_and_reuses_it`,
  `upload::test_folder_mode_uploads_only_inside_and_guard_refuses_unknown_sessions`.
- **Disco cheio** durante download (limite de tamanho de arquivo no processo filho):
  `provas_queda::full_disk_while_downloading_keeps_state_consistent_and_retries_clean`.
- **Falha da lixeira local**: `upload::failing_local_trash_keeps_the_copy_and_reports`.
- **Lote grande de exclusões** espera confirmação e pode ser desfeito:
  `upload::big_delete_batch_waits_for_confirmation_and_can_be_undone`.

## Google Drive de verdade (04/12/2026)

Projeto Google Cloud próprio do Nuvra (modo "Testando", só a conta do dono como usuário de teste),
cliente "app para computador", instância isolada (`NUVRA_HOME`, sem montagem).

- Trava testada antes: `cargo test -p nuvra-drive` (10 + 8 testes, incluindo
  `guard::tests::refuses_everything_outside_and_never_deletes`).
- Login pelo navegador com PKCE e retorno em `127.0.0.1`: token salvo em arquivo `600` dentro de
  diretório `700`; o log do serviço não contém token.
- `nuvrad drive-test bootstrap` criou a pasta `Nuvra-Teste` na raiz do Meu Drive e mostrou o ID;
  conferida no próprio Drive (vazia).
- `nuvrad drive-test index <ID>`: carga completa (1 item), segunda passada só por mudanças (0),
  e outro ID recusado ("o banco do arnês pertence a outra pasta de testes").
- Achado histórico: `nuvrad login` usa o serviço normal, que já indexa metadados do Meu Drive
  inteiro quando conectado. Não é o caminho apropriado para o teste restrito à `Nuvra-Teste`.
  O arnês agora tem `nuvrad drive-test login`, com OAuth direto e banco isolado, sem iniciar o
  serviço nem construir cliente Drive nessa rota. O teste de despacho cobre sucesso e falha de
  login sem alcançar o caminho de nuvem; o login isolado completo no navegador ainda não foi
  repetido como prova real. A URL OAuth não é impressa no terminal.

### Envio, edição, liberação e conflito no Drive real (04/12/2026)

`nuvrad drive-test cenario <ID>` com dois "aparelhos" (bancos e caches separados), preso à
`Nuvra-Teste` por ID, numa instância local nova (as anteriores ficaram intactas, nada apagado):

```
ok  arquivo novo enviado, conteúdo conferido byte a byte no Drive
ok  edição enviada para o MESMO arquivo do Drive (sem duplicar)
ok  espaço liberado (39 bytes) após conferência no Drive; reabrir baixou igual
ok  conflito: a nuvem manteve a versão de B e a edição de A virou "<nome> (conflito Nuvra-Teste-A 04-12).txt"
```

Nada foi apagado nem enviado à lixeira no Drive; os arquivos do cenário ficam na `Nuvra-Teste`.

O teste real achou dois defeitos que o Drive simulado escondia:

1. **Envio nunca saía (afetava o serviço, não só o arnês).** O envio retomável do Google responde
   `308 Resume Incomplete`; o ureq tratava 308 como redirecionamento e falhava (`RedirectFailed`)
   em toda parte com corpo. O Nuvra lia isso como "sem internet" e adiava o envio sem contar
   tentativa — a fila parada da primeira tentativa. Correção: `max_redirects(0)` no transporte
   (Drive e OAuth não redirecionam). Teste: `transport::tests::resumable_308_reaches_the_client_instead_of_failing_as_redirect`
   (falhava antes, passa depois).
2. **Trava recusava conteúdo novo de arquivo existente.** O Google devolve a sessão em
   `files/{id}`; a trava só aceitava partes em `files`. Agora cada sessão vale só no caminho exato
   que o Google devolveu. O Drive simulado passou a responder como o Google. Teste:
   `guard::tests::update_session_is_bound_to_the_path_google_returned`.

Também corrigido na trava: enviar à lixeira (`trashed=true`, inclusive em envio e em metadados
não inspecionáveis) é recusado antes de qualquer pedido sair da máquina.

Arnês: `drive-test login` conecta sem iniciar o serviço; o banco do arnês só vira "conectada"
depois de uma renovação de acesso aceita pelo Google (antes gravava à força); o dreno não força
nova tentativa e, sem progresso, para com contagens (sem nomes nem IDs); cenário recusa rodar
sobre trabalho pendente anterior; B espera o feed de mudanças do Google (alguns segundos) antes
de conferir a cópia de conflito.

## O que NÃO está provado ainda
- **Dolphin de verdade** (cenário 8 com o próprio Dolphin e o plugin carregado): o plugin não foi
  compilado nesta máquina (faltam os pacotes de desenvolvimento do KDE). A prova acima é na
  montagem FUSE, que é por onde o Dolphin lê.
- **Queda de energia física** (cache de disco perdido). O SQLite roda com WAL e `fsync` nos
  pontos de decisão; o teste mata o processo, não desliga a máquina.

Nenhuma prova garante comportamento de sistema distribuído em todos os casos (ex.: o Drive não
tem gravação condicional; ver `docs/arquitetura.md`). O que é garantido é o lado desta máquina:
na dúvida, o arquivo local **não** é apagado.
