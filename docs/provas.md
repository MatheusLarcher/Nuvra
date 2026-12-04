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

## O que NÃO está provado ainda

- **Google Drive de verdade.** Exige o projeto no Google Cloud e a conta escolhida pelo usuário,
  depois mostrar a pasta `Nuvra-Teste` com o ID e esperar o "pode". Comandos prontos:
  `nuvrad drive-test bootstrap` e `nuvrad drive-test index <ID>`.
- **Dolphin de verdade** (cenário 8 com o próprio Dolphin e o plugin carregado): o plugin não foi
  compilado nesta máquina (faltam os pacotes de desenvolvimento do KDE). A prova acima é na
  montagem FUSE, que é por onde o Dolphin lê.
- **Queda de energia física** (cache de disco perdido). O SQLite roda com WAL e `fsync` nos
  pontos de decisão; o teste mata o processo, não desliga a máquina.

Nenhuma prova garante comportamento de sistema distribuído em todos os casos (ex.: o Drive não
tem gravação condicional; ver `docs/arquitetura.md`). O que é garantido é o lado desta máquina:
na dúvida, o arquivo local **não** é apagado.
