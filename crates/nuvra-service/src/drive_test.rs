//! Arnês de teste no Drive real. Tudo fica preso, por ID, à pasta `Nuvra-Teste`
//! (`DriveClient::test_folder` liga a trava; não há como apontar para o "Meu Drive").
//! O índice de teste vai para um banco separado; a configuração normal não é usada.
//!
//! ```text
//! nuvrad drive-test login            conecta a conta SEM iniciar o serviço (nada é indexado)
//! nuvrad drive-test bootstrap        cria (ou acha) a pasta Nuvra-Teste e mostra o ID
//! nuvrad drive-test index <ID>       indexa só essa pasta, sem baixar conteúdo
//! nuvrad drive-test cenario <ID>     envio, edição, liberação de espaço e conflito dentro dela
//! ```
//!
//! O cenário usa dois "aparelhos" (A e B), cada um com banco e cache próprios, para que o
//! conflito venha de uma mudança feita por outro aparelho, como na vida real. Lixeira e
//! pasta de recuperação dos dois ficam dentro da pasta do arnês, nunca na lixeira do usuário.
//! Nada é apagado no Drive: os arquivos criados ficam na `Nuvra-Teste`.

use crate::workers::AccountTokens;
use nuvra_core::cache::Cache;
use nuvra_core::config::Config;
use nuvra_core::db::Db;
use nuvra_core::index::sync_once;
use nuvra_core::localtree::{LocalFiles, LocalTree};
use nuvra_core::model::{AccountState, Item};
use nuvra_core::ops::{self, OpKind, OpState};
use nuvra_core::paths::Paths;
use nuvra_core::provider::CloudProvider;
use nuvra_core::release::{Gate, Mode, Releaser, no_exclusions};
use nuvra_core::sync::{Engine, EngineConfig};
use nuvra_core::trash::Disposal;
use nuvra_drive::drive::{DriveClient, valid_id};
use nuvra_drive::oauth::PendingLogin;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

pub fn main(paths: &Paths, args: &[String]) -> ExitCode {
    match run(paths, args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("nuvrad drive-test: {e}");
            ExitCode::FAILURE
        }
    }
}

fn err<E: std::fmt::Debug>(e: E) -> String {
    format!("{e:?}")
}

fn run(paths: &Paths, args: &[String]) -> Result<(), String> {
    let config = Config::load(&paths.config()).map_err(|e| e.to_string())?;
    // Banco próprio do arnês: nunca o estado normal do serviço.
    let test_dir = paths.data_dir.join("drive-test");
    nuvra_core::paths::ensure_private_dir(&test_dir).map_err(|e| e.to_string())?;
    let db = Arc::new(Db::open(&test_dir.join("state.db")).map_err(|e| e.to_string())?);
    let acc = crate::account::Account::from_config(paths, &config, db.clone())
        .ok_or("identificador OAuth não configurado")?;
    dispatch(
        args,
        || login(&acc),
        || run_cloud(args, &test_dir, &db, &acc),
    )
}

/// Login não alcança nem a verificação de credenciais nem a construção dos clientes Drive.
fn dispatch(
    args: &[String],
    login: impl FnOnce() -> Result<(), String>,
    cloud: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if args.first().map(String::as_str) == Some("login") {
        login()
    } else {
        cloud()
    }
}

fn run_cloud(
    args: &[String],
    test_dir: &Path,
    db: &Arc<Db>,
    acc: &Arc<crate::account::Account>,
) -> Result<(), String> {
    if !acc.auth.has_credential() {
        return Err("conecte a conta primeiro (nuvrad drive-test login)".into());
    }
    let tokens = Arc::new(AccountTokens(acc.clone()));
    match args.first().map(String::as_str) {
        Some("bootstrap") => {
            let id = DriveClient::bootstrap_test_folder(acc.transport.clone(), tokens)
                .map_err(|e| e.to_string())?;
            println!("Pasta de testes: Nuvra-Teste (na raiz do Meu Drive)\nID: {id}");
            println!("Nenhum outro item foi lido, alterado ou movido.");
            Ok(())
        }
        Some("index") => {
            let id = test_id(args)?;
            check_root(db, id)?;
            let client = DriveClient::test_folder(acc.transport.clone(), tokens, id);
            let r = sync_once(db, &client).map_err(|e| e.to_string())?;
            println!(
                "índice da pasta de testes: {} itens (carga completa: {}, mudanças: {})",
                db.item_count().map_err(|e| e.to_string())?,
                r.full_listing,
                r.changes
            );
            Ok(())
        }
        Some("cenario") => {
            let id = test_id(args)?;
            check_root(db, id)?;
            let client = |acc: &Arc<crate::account::Account>| -> Arc<dyn CloudProvider> {
                Arc::new(DriveClient::test_folder(
                    acc.transport.clone(),
                    Arc::new(AccountTokens(acc.clone())),
                    id,
                ))
            };
            confirm_account(db, acc.state(), || {
                acc.auth
                    .access_token()
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            })?;
            let gate = crate::workers::release_gate(db.clone());
            let a = Device::open(
                db.clone(),
                client(acc),
                test_dir,
                "Nuvra-Teste-A",
                gate.clone(),
            )?;
            let dir_b = test_dir.join("outro");
            nuvra_core::paths::ensure_private_dir(&dir_b).map_err(|e| e.to_string())?;
            let db_b = Arc::new(Db::open(&dir_b.join("state.db")).map_err(|e| e.to_string())?);
            check_root(&db_b, id)?;
            let b = Device::open(db_b, client(acc), &dir_b, "Nuvra-Teste-B", gate)?;
            cenario(&a, &b)
        }
        _ => Err("uso: nuvrad drive-test login | bootstrap | index <ID> | cenario <ID>".into()),
    }
}

/// OAuth direto, sem subir o serviço nem consultar arquivos do Drive.
fn login(acc: &Arc<crate::account::Account>) -> Result<(), String> {
    let pending = PendingLogin::start(acc.auth.config()).map_err(|e| e.to_string())?;
    println!("Abrindo o navegador para conectar a conta Google (sem iniciar o serviço).");
    std::process::Command::new("xdg-open")
        .arg(&pending.auth_url)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|_| "não foi possível abrir o navegador para o login".to_string())?;
    let code = pending
        .wait_code(Duration::from_secs(600))
        .map_err(|e| e.to_string())?;
    acc.auth
        .finish_login(&pending, &code)
        .map_err(|e| e.to_string())?;
    println!("Conta conectada. Nenhum arquivo do Drive foi lido.");
    Ok(())
}

/// O estado "conectada" é gravado por banco; o banco do arnês nasce sem ele mesmo com a
/// credencial válida. Só uma renovação bem-sucedida no Google grava "conectada" aqui;
/// "desconectada" (Google recusou antes) nunca é promovida sem novo login.
fn confirm_account(
    db: &Db,
    state: AccountState,
    verify: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    match state {
        AccountState::Connected => Ok(()),
        AccountState::Disconnected => {
            Err("conta desconectada: conecte de novo (nuvrad drive-test login)".into())
        }
        AccountState::None => {
            verify()?;
            db.meta_set("account_state", AccountState::Connected.as_str())
                .map_err(err)
        }
    }
}

fn test_id(args: &[String]) -> Result<&str, String> {
    args.get(1)
        .map(String::as_str)
        .filter(|i| valid_id(i))
        .ok_or_else(|| "informe o ID da pasta Nuvra-Teste".to_string())
}

fn check_root(db: &Db, id: &str) -> Result<(), String> {
    if db
        .meta_get("root_id")
        .map_err(|e| e.to_string())?
        .is_some_and(|r| r != id)
    {
        return Err("o banco do arnês pertence a outra pasta de testes".into());
    }
    Ok(())
}

/// Um "aparelho" do cenário: banco, cache, árvore local, fila e liberação próprios.
struct Device {
    name: &'static str,
    db: Arc<Db>,
    client: Arc<dyn CloudProvider>,
    cache: Arc<Cache>,
    tree: Arc<LocalTree>,
    engine: Engine,
    releaser: Releaser,
    gate: Gate,
    root: String,
}

impl Device {
    fn open(
        db: Arc<Db>,
        client: Arc<dyn CloudProvider>,
        dir: &Path,
        name: &'static str,
        gate: Gate,
    ) -> Result<Self, String> {
        gate()?;
        sync_once(&db, &*client).map_err(|e| e.to_string())?;
        let cache = Cache::new(dir.join("cache"), db.clone(), client.clone()).map_err(err)?;
        let files = Arc::new(LocalFiles::default());
        let disposal = Disposal {
            trash_root: dir.join("lixeira"),
            recovery_dir: dir.join("recuperacao"),
        };
        let mount = dir.join("montagem");
        let tree = LocalTree::new(
            db.clone(),
            cache.clone(),
            files.clone(),
            disposal.clone(),
            mount.clone(),
            0,
        );
        let engine = Engine::new(
            db.clone(),
            client.clone(),
            cache.clone(),
            files.clone(),
            disposal,
            EngineConfig {
                parallel: 2,
                kbps: 0,
                settle_ms: 0,
                trash_threshold: 50,
                machine: name.into(),
                mount,
                loose: Default::default(),
            },
        );
        engine.refill_ids().map_err(err)?;
        let releaser = Releaser::new(
            db.clone(),
            client.clone(),
            cache.clone(),
            files,
            gate.clone(),
            no_exclusions(),
        );
        let root = db
            .meta_get("root_id")
            .map_err(err)?
            .ok_or("índice sem raiz")?;
        Ok(Self {
            name,
            db,
            client,
            cache,
            tree,
            engine,
            releaser,
            gate,
            root,
        })
    }

    fn sync(&self) -> Result<(), String> {
        (self.gate)()?;
        sync_once(&self.db, &*self.client)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn item(&self, id: &str) -> Result<Item, String> {
        self.db
            .item(id)
            .map_err(err)?
            .ok_or_else(|| format!("{}: item {id} não está no índice", self.name))
    }

    /// Edita como a pasta montada faria (abrir, gravar, fechar).
    fn edit(&self, id: &str, data: &[u8]) -> Result<(), String> {
        self.tree.open_write(id, true).map_err(err)?;
        self.tree.write(id, 0, data).map_err(err)?;
        self.tree.release_write(id).map_err(err)
    }

    /// Só executa uploads já prontos. Nunca elimina backoff nem repete às cegas.
    fn drain(&self) -> Result<(), String> {
        for _ in 0..60 {
            (self.gate)()?;
            let pending = ops::list(&self.db.conn(), None, 100_000).map_err(err)?;
            expect(
                pending
                    .iter()
                    .all(|o| o.kind == OpKind::Upload && o.state == OpState::Queued),
                "fila contém falha, confirmação ou operação que não é envio; nada foi tentado",
            )?;
            if pending.is_empty() {
                return Ok(());
            }
            let rep = self.engine.run_once().map_err(err)?;
            let c = self.db.conn();
            let remaining = ops::list(&c, None, 100_000).map_err(err)?;
            drop(c);
            if remaining.is_empty() {
                return Ok(());
            }
            if rep.executed == 0
                || remaining
                    .iter()
                    .any(|o| o.attempts > 0 || o.state != OpState::Queued)
            {
                // Sem nomes, IDs, payload de sessão, URLs ou mensagens do provedor.
                let writers = remaining
                    .iter()
                    .filter(|o| self.engine.files.get(&o.item_id).writers > 0)
                    .count();
                let delayed = remaining
                    .iter()
                    .filter(|o| o.next_try_ms > nuvra_core::now_ms())
                    .count();
                let mut parents_not_ready = 0;
                for op in &remaining {
                    if let Some(item) = self.db.item(&op.item_id).map_err(err)? {
                        if !item.remote {
                            let parent = match item.parent_id {
                                Some(id) => self.db.item(&id).map_err(err)?,
                                None => None,
                            };
                            if parent.is_none_or(|p| !p.remote) {
                                parents_not_ready += 1;
                            }
                        }
                    }
                }
                return Err(format!(
                    "{}: fila sem progresso seguro: pendentes={}, excluídas={}, escritores={}, pais_indisponíveis={}, adiadas={}, tentativas={}; cópias locais preservadas",
                    self.name,
                    remaining.len(),
                    rep.excluded,
                    writers,
                    parents_not_ready,
                    delayed,
                    remaining.iter().map(|o| o.attempts).sum::<u32>(),
                ));
            }
        }
        Err(format!(
            "{}: limite de rodadas; cópias locais preservadas",
            self.name
        ))
    }

    fn ready_for_scenario(&self) -> Result<(), String> {
        (self.gate)()?;
        let c = self.db.conn();
        let dirty: i64 = c
            .query_row(
                "SELECT count(*) FROM local_state WHERE dirty = 1",
                [],
                |r| r.get(0),
            )
            .map_err(err)?;
        expect(
            ops::count(&c, None, None).map_err(err)? == 0 && dirty == 0,
            "há trabalho anterior pendente; preserve e confira o estado antes de outro cenário",
        )
    }

    /// Conteúdo que está no Drive agora (direto da nuvem, sem cache).
    fn remote(&self, id: &str) -> Result<Vec<u8>, String> {
        let f = self.client.get(id).map_err(|e| e.to_string())?;
        if f.trashed {
            return Err(format!("{id} está na lixeira do Drive"));
        }
        self.client
            .download(id, 0, f.item.size)
            .map_err(|e| e.to_string())
    }
}

fn ok(step: &str) {
    println!("  ok  {step}");
}

fn expect(cond: bool, what: &str) -> Result<(), String> {
    if cond { Ok(()) } else { Err(what.into()) }
}

#[cfg(test)]
mod tests;

fn cenario(a: &Device, b: &Device) -> Result<(), String> {
    a.ready_for_scenario()?;
    b.ready_for_scenario()?;
    expect(a.root == b.root, "aparelhos apontam para raízes diferentes")?;
    let stamp = nuvra_core::now_ms();
    let name = format!("cenario-{stamp}.txt");
    println!("Cenário na pasta de testes, arquivo {name}");

    // 1. Envio de arquivo novo.
    let it = a.tree.create_file(&a.root, &name).map_err(err)?;
    let v1 = format!("versao 1 do aparelho A ({stamp})\n").into_bytes();
    a.tree.write(&it.id, 0, &v1).map_err(err)?;
    a.tree.release_write(&it.id).map_err(err)?;
    a.drain()?;
    expect(
        a.remote(&it.id)? == v1,
        "conteúdo no Drive difere do enviado",
    )?;
    let parent = a.client.get(&it.id).map_err(|e| e.to_string())?;
    expect(
        parent.item.parent_id.as_deref() == Some(a.root.as_str()),
        "arquivo foi parar fora da Nuvra-Teste",
    )?;
    ok("arquivo novo enviado, conteúdo conferido byte a byte no Drive");

    // 2. Edição: mesmo arquivo no Drive, conteúdo novo.
    let v2 = format!("versao 2 do aparelho A ({stamp})\n").into_bytes();
    a.edit(&it.id, &v2)?;
    a.drain()?;
    expect(a.remote(&it.id)? == v2, "edição não chegou ao Drive")?;
    ok("edição enviada para o MESMO arquivo do Drive (sem duplicar)");

    // 3. Liberar espaço: só depois de conferir no Drive; reabrir baixa de novo.
    let freed = a
        .releaser
        .release_one(&it.id, Mode::Manual)
        .map_err(|s| format!("liberação recusada: {}", s.reason()))?;
    let path = a.cache.path(&it.id).map_err(err)?;
    expect(!path.exists(), "cópia local continuou no disco")?;
    let item = a.item(&it.id)?;
    let back = a.cache.read(&item, 0, v2.len() as u32).map_err(err)?;
    expect(
        back == v2,
        "reabrir depois de liberar trouxe outro conteúdo",
    )?;
    ok(&format!(
        "espaço liberado ({freed} bytes) após conferência no Drive; reabrir baixou igual"
    ));

    // 4. Conflito: A edita sem enviar; B muda a nuvem antes.
    let local_a = format!("edicao do aparelho A sem enviar ({stamp})\n").into_bytes();
    a.cache.download_all(&a.item(&it.id)?).map_err(err)?;
    a.edit(&it.id, &local_a)?;
    b.sync()?;
    b.cache.download_all(&b.item(&it.id)?).map_err(err)?;
    let cloud_b = format!("edicao do aparelho B na nuvem ({stamp})\n").into_bytes();
    b.edit(&it.id, &cloud_b)?;
    b.drain()?;
    expect(b.remote(&it.id)? == cloud_b, "B não conseguiu enviar")?;
    // A só envia depois de ver a mudança de B (o feed de mudanças pode atrasar segundos).
    let before = a.item(&it.id)?.md5;
    for _ in 0..20 {
        a.sync()?;
        if a.item(&it.id)?.md5 != before {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    expect(
        a.item(&it.id)?.md5 != before,
        "mudança de B ainda não apareceu no índice de A; envio de A não foi tentado",
    )?;
    a.drain()?;
    expect(
        a.remote(&it.id)? == cloud_b,
        "o conflito sobrescreveu a versão da nuvem",
    )?;
    // Nome da cópia segue a regra do motor: "<nome> (conflito <aparelho> dd-mm).ext".
    let day = nuvra_core::trash::local_timestamp();
    let copy_name = format!(
        "{} (conflito {} {}-{}).txt",
        name.trim_end_matches(".txt"),
        a.name,
        &day[8..10],
        &day[5..7]
    );
    // B vê a cópia pelo feed de mudanças do Google, que pode atrasar alguns segundos
    // (mesma espera usada acima para A ver a mudança de B).
    let mut copy = None;
    for _ in 0..20 {
        b.sync()?;
        copy = b.db.lookup(&b.root, &copy_name).map_err(err)?;
        if copy.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let copy =
        copy.ok_or_else(|| format!("cópia de conflito \"{copy_name}\" não apareceu no Drive"))?;
    expect(
        b.remote(&copy.id)? == local_a,
        "cópia de conflito sem a edição do aparelho A",
    )?;
    ok(&format!(
        "conflito: a nuvem manteve a versão de B e a edição de A virou \"{copy_name}\""
    ));

    println!("Nada foi apagado no Drive. Os arquivos do cenário ficam na Nuvra-Teste.");
    Ok(())
}
