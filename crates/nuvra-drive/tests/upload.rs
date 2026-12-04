//! Envio pela fila contra o Drive simulado: nada se perde, nada duplica, nada é apagado de vez.

use nuvra_core::cache::Cache;
use nuvra_core::db::Db;
use nuvra_core::index::sync_once;
use nuvra_core::localtree::{LocalFiles, LocalTree};
use nuvra_core::model::{DeleteState, Presence};
use nuvra_core::ops::{self, OpKind, OpState};
use nuvra_core::provider::CloudProvider;
use nuvra_core::sync::{Engine, EngineConfig};
use nuvra_core::trash::Disposal;
use nuvra_drive::drive::DriveClient;
use nuvra_drive::testing::{FAKE_ROOT, FakeDrive, StaticToken, md5_hex};
use nuvra_drive::transport::{HttpRequest, HttpResponse, Method, Transport, TransportError};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Env {
    t: tempfile::TempDir,
    d: Arc<FakeDrive>,
    db: Arc<Db>,
    client: Arc<dyn CloudProvider>,
    cache: Arc<Cache>,
    tree: Arc<LocalTree>,
    engine: Engine,
    root: String,
}

fn disposal(t: &std::path::Path) -> Disposal {
    Disposal {
        trash_root: t.join("Trash"),
        recovery_dir: t.join("Recuperação"),
    }
}

fn cfg(t: &std::path::Path) -> EngineConfig {
    EngineConfig {
        parallel: 4,
        kbps: 0,
        settle_ms: 0,
        trash_threshold: 50,
        machine: "PC-Teste".into(),
        mount: t.join("Google Drive"),
        loose: Default::default(),
    }
}

fn env_with(d: Arc<FakeDrive>, transport: Arc<dyn Transport>) -> Env {
    let t = tempfile::tempdir().unwrap();
    let db = Arc::new(Db::open(&t.path().join("state.db")).unwrap());
    let client: Arc<dyn CloudProvider> = Arc::new(
        DriveClient::my_drive(transport, Arc::new(StaticToken)).with_sleeper(Arc::new(|_| {})),
    );
    sync_once(&db, &*client).unwrap();
    let cache = Cache::new(t.path().join("cache"), db.clone(), client.clone()).unwrap();
    let files = Arc::new(LocalFiles::default());
    let tree = LocalTree::new(
        db.clone(),
        cache.clone(),
        files.clone(),
        disposal(t.path()),
        t.path().join("Google Drive"),
        0,
    );
    let engine = Engine::new(
        db.clone(),
        client.clone(),
        cache.clone(),
        files,
        disposal(t.path()),
        cfg(t.path()),
    );
    engine.refill_ids().unwrap();
    let root = db.meta_get("root_id").unwrap().unwrap();
    Env {
        t,
        d,
        db,
        client,
        cache,
        tree,
        engine,
        root,
    }
}

fn env(build: impl FnOnce(&FakeDrive)) -> Env {
    let d = Arc::new(FakeDrive::new());
    build(&d);
    let tr = d.transport();
    env_with(d, tr)
}

fn content(n: usize, seed: u8) -> Vec<u8> {
    (0..n)
        .map(|i| (i as u32).wrapping_mul(2_654_435_761).to_le_bytes()[2] ^ seed)
        .collect()
}

/// Cria arquivo pela árvore local (como a pasta montada faria) e fecha.
fn put(e: &Env, parent: &str, name: &str, data: &[u8]) -> String {
    let it = e.tree.create_file(parent, name).unwrap();
    e.tree.write(&it.id, 0, data).unwrap();
    e.tree.release_write(&it.id).unwrap();
    it.id
}

fn edit(e: &Env, id: &str, data: &[u8]) {
    e.tree.open_write(id, true).unwrap();
    e.tree.write(id, 0, data).unwrap();
    e.tree.release_write(id).unwrap();
}

/// Tira esperas de backoff e de agrupamento da lixeira (o relógio do teste anda).
fn age_queue(e: &Env) {
    e.db.conn()
        .execute(
            "UPDATE ops SET next_try_ms = 0, created_ms = created_ms - 60000",
            [],
        )
        .unwrap();
}

fn drain(e: &Env) {
    for _ in 0..30 {
        age_queue(e);
        e.engine.run_once().unwrap();
        if ops::count(&e.db.conn(), None, Some(OpState::Queued)).unwrap() == 0 {
            return;
        }
    }
    panic!(
        "fila não esvaziou: {:?}",
        ops::list(&e.db.conn(), None, 20).unwrap()
    );
}

fn events(e: &Env, kind: &str) -> usize {
    e.db.events_since(0, 10_000)
        .unwrap()
        .iter()
        .filter(|ev| ev.kind == kind)
        .count()
}

#[test]
fn new_and_edited_files_upload_only_after_checksum() {
    let mut old = String::new();
    let e = env(|d| old = d.add_file(FAKE_ROOT, "velho.txt", b"v1"));
    let data = content(9 * 1024 * 1024 + 17, 1); // 3 partes de envio
    let id = put(&e, &e.root, "novo.bin", &data);
    assert!(id.starts_with('g'), "ID reservado do Drive");
    // Enquanto não foi conferido, continua com alteração pendente.
    assert!(e.db.local_state(&id).unwrap().unwrap().dirty);
    edit(&e, &old, b"v2 editado");
    drain(&e);
    assert_eq!(e.d.content_of(&id).unwrap(), data);
    assert_eq!(e.d.content_of(&old).unwrap(), b"v2 editado");
    for (i, want) in [(&id, md5_hex(&data)), (&old, md5_hex(b"v2 editado"))] {
        let s = e.db.local_state(i).unwrap().unwrap();
        assert!(!s.dirty);
        assert_eq!(s.confirmed_md5.as_deref(), Some(want.as_str()));
        assert_eq!(s.presence, Presence::Local, "enviado continua na máquina");
        assert!(e.db.item(i).unwrap().unwrap().remote);
    }
    // A consulta de mudanças depois do envio não estraga a cópia (mesma versão).
    sync_once(&e.db, &*e.client).unwrap();
    let it = e.db.item(&id).unwrap().unwrap();
    assert!(e.cache.is_local(&it));
    assert_eq!(e.cache.read(&it, 0, 10).unwrap(), data[..10]);
}

/// Transporte que derruba a rede depois de N partes de envio (simula queda no meio).
struct CutAfter {
    inner: Arc<dyn Transport>,
    data_puts: AtomicUsize,
    cut_after: usize,
    down: std::sync::atomic::AtomicBool,
}

impl Transport for CutAfter {
    fn send(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError> {
        if self.down.load(Ordering::SeqCst) {
            return Err(TransportError("sem rede".into()));
        }
        if req.method == Method::Put && req.body.as_ref().is_some_and(|b| !b.is_empty()) {
            let n = self.data_puts.fetch_add(1, Ordering::SeqCst);
            if n == self.cut_after {
                self.down.store(true, Ordering::SeqCst);
                return Err(TransportError("queda de rede".into()));
            }
        }
        self.inner.send(req)
    }
}

#[test]
fn interrupted_upload_resumes_after_restart_without_resending_everything() {
    let d = Arc::new(FakeDrive::new());
    let cut = Arc::new(CutAfter {
        inner: d.transport(),
        data_puts: AtomicUsize::new(0),
        cut_after: 2,
        down: Default::default(),
    });
    let e = env_with(d.clone(), cut.clone());
    let data = content(14 * 1024 * 1024, 3); // 4 partes
    let id = put(&e, &e.root, "grande.iso", &data);
    age_queue(&e);
    e.engine.run_once().unwrap();
    // Caiu no meio: nada conferido, a fila guarda a sessão.
    let op = ops::get(&e.db.conn(), OpKind::Upload, &id)
        .unwrap()
        .unwrap();
    assert!(op.payload.get("session").is_some());
    assert_eq!(op.attempts, 0, "falta de rede não conta tentativa");
    assert!(e.db.local_state(&id).unwrap().unwrap().dirty);
    assert!(d.file(&id).is_none());

    // "Reinicia": outro motor, outro estado em memória, mesmo banco e cache.
    cut.down.store(false, Ordering::SeqCst);
    let engine2 = Engine::new(
        e.db.clone(),
        e.client.clone(),
        e.cache.clone(),
        Arc::new(LocalFiles::default()),
        disposal(e.t.path()),
        cfg(e.t.path()),
    );
    age_queue(&e);
    engine2.run_once().unwrap();
    assert_eq!(d.content_of(&id).unwrap(), data);
    // Retomou: enviou só o que faltava (4 partes no total, não 4 + 2).
    assert!(
        d.upload_bytes() <= data.len() as u64 + 4 * 1024 * 1024,
        "reenviou demais: {}",
        d.upload_bytes()
    );
    assert!(!e.db.local_state(&id).unwrap().unwrap().dirty);
}

#[test]
fn lost_response_after_server_commit_does_not_duplicate() {
    let e = env(|_| {});
    let data = content(100_000, 5);
    let id = put(&e, &e.root, "relatorio.pdf", &data);
    // O servidor grava o arquivo, mas a resposta da última parte se perde.
    e.d.drop_next_upload_completion();
    drain(&e);
    assert_eq!(
        e.d.uploads_completed(),
        1,
        "não reenviou: conferiu o que já estava lá"
    );
    let copies = e.d.find(FAKE_ROOT, "relatorio.pdf");
    assert_eq!(copies.len(), 1, "nenhuma duplicata");
    assert_eq!(copies[0].id, id);
    assert_eq!(copies[0].content.as_deref(), Some(&data[..]));
    assert!(!e.db.local_state(&id).unwrap().unwrap().dirty);
}

#[test]
fn checksum_mismatch_resends_and_never_marks_clean() {
    let e = env(|_| {});
    let data = content(50_000, 8);
    let id = put(&e, &e.root, "planilha.ods", &data);
    e.d.corrupt_next_upload();
    age_queue(&e);
    e.engine.run_once().unwrap();
    let s = e.db.local_state(&id).unwrap().unwrap();
    assert!(s.dirty, "sem check enquanto não confere");
    assert_eq!(events(&e, "upload_checksum_mismatch"), 1);
    drain(&e);
    assert_eq!(e.d.content_of(&id).unwrap(), data);
    let s = e.db.local_state(&id).unwrap().unwrap();
    assert!(!s.dirty);
    assert_eq!(s.confirmed_md5.as_deref(), Some(md5_hex(&data).as_str()));
}

#[test]
fn conflict_keeps_both_versions() {
    let mut id = String::new();
    let e = env(|d| id = d.add_file(FAKE_ROOT, "orcamento.xlsx", b"base"));
    let it = e.db.item(&id).unwrap().unwrap();
    e.cache.download_all(&it).unwrap();
    edit(&e, &id, b"versao do computador");
    // Outro aparelho mudou a nuvem antes do envio.
    e.d.set_content(&id, b"versao da nuvem");
    sync_once(&e.db, &*e.client).unwrap();
    drain(&e);
    assert_eq!(
        e.d.content_of(&id).unwrap(),
        b"versao da nuvem",
        "nuvem intacta"
    );
    let day = nuvra_core::trash::local_timestamp();
    let dm = format!("{}-{}", &day[8..10], &day[5..7]);
    let name = format!("orcamento (conflito PC-Teste {dm}).xlsx");
    let copies = e.d.find(FAKE_ROOT, &name);
    assert_eq!(copies.len(), 1, "cópia de conflito enviada: {name}");
    assert_eq!(
        copies[0].content.as_deref(),
        Some(&b"versao do computador"[..])
    );
    // Localmente: as duas aparecem; o original volta à versão da nuvem.
    sync_once(&e.db, &*e.client).unwrap();
    let orig = e.db.lookup(&e.root, "orcamento.xlsx").unwrap().unwrap();
    assert_eq!(e.cache.read(&orig, 0, 100).unwrap(), b"versao da nuvem");
    let copy = e.db.lookup(&e.root, &name).unwrap().unwrap();
    assert_eq!(
        e.cache.read(&copy, 0, 100).unwrap(),
        b"versao do computador"
    );
    assert_eq!(events(&e, "conflict"), 1);

    // Segundo conflito no mesmo dia: desempata, não sobrescreve.
    e.cache.download_all(&orig).unwrap();
    edit(&e, &id, b"segunda edicao");
    e.d.set_content(&id, b"nuvem 2");
    sync_once(&e.db, &*e.client).unwrap();
    drain(&e);
    let second = format!("orcamento (conflito PC-Teste {dm} 2).xlsx");
    assert_eq!(
        e.d.find(FAKE_ROOT, &second)[0].content.as_deref(),
        Some(&b"segunda edicao"[..])
    );
    assert_eq!(
        e.d.find(FAKE_ROOT, &name)[0].content.as_deref(),
        Some(&b"versao do computador"[..])
    );
}

#[test]
fn rename_and_move_are_metadata_only_and_survive_index_refresh() {
    let mut ids = (String::new(), String::new());
    let e = env(|d| {
        ids.0 = d.add_file(FAKE_ROOT, "foto.jpg", &content(300_000, 2));
        ids.1 = d.add_folder(FAKE_ROOT, "Viagem");
    });
    e.tree
        .rename(&e.root, "foto.jpg", &e.root, "praia.jpg", false)
        .unwrap();
    e.tree
        .rename(&e.root, "praia.jpg", &ids.1, "praia 2026.jpg", false)
        .unwrap();
    // A consulta de mudanças antes do envio não desfaz o que o usuário fez.
    sync_once(&e.db, &*e.client).unwrap();
    let it = e.db.item(&ids.0).unwrap().unwrap();
    assert_eq!(
        (it.local_name.as_str(), it.parent_id.as_deref()),
        ("praia 2026.jpg", Some(ids.1.as_str()))
    );
    let patches_before =
        e.d.requests_to_server()
            .iter()
            .filter(|r| r.method == Method::Patch)
            .count();
    drain(&e);
    let f = e.d.file(&ids.0).unwrap();
    assert_eq!(
        (f.name.as_str(), f.parents[0].as_str()),
        ("praia 2026.jpg", ids.1.as_str())
    );
    let patches =
        e.d.requests_to_server()
            .iter()
            .filter(|r| r.method == Method::Patch)
            .count();
    assert_eq!(
        patches - patches_before,
        1,
        "duas renomeações viram uma operação"
    );
    assert_eq!(e.d.content_requests(), 0, "nada baixado");
    assert_eq!(e.d.upload_bytes(), 0, "nada reenviado");
}

#[test]
fn saving_over_original_keeps_the_same_drive_file() {
    let mut id = String::new();
    let e = env(|d| id = d.add_file(FAKE_ROOT, "texto.odt", b"v1"));
    // Programa salva num temporário e renomeia por cima do original.
    put(&e, &e.root, ".texto.odt.Xy12", b"v2 salvo");
    e.tree
        .rename(&e.root, ".texto.odt.Xy12", &e.root, "texto.odt", false)
        .unwrap();
    drain(&e);
    assert_eq!(e.d.content_of(&id).unwrap(), b"v2 salvo");
    assert_eq!(
        e.d.children(FAKE_ROOT).len(),
        1,
        "sem arquivo novo nem temporário na nuvem"
    );
    assert_eq!(e.db.lookup(&e.root, "texto.odt").unwrap().unwrap().id, id);
}

#[test]
fn temporary_files_stay_local_until_renamed() {
    let e = env(|_| {});
    let id = put(&e, &e.root, "video.mp4.crdownload", b"parcial");
    put(&e, &e.root, "~$relatorio.docx", b"trava");
    drain(&e);
    assert!(e.d.children(FAKE_ROOT).is_empty());
    e.tree
        .rename(&e.root, "video.mp4.crdownload", &e.root, "video.mp4", false)
        .unwrap();
    drain(&e);
    assert_eq!(e.d.content_of(&id).unwrap(), b"parcial");
    assert_eq!(e.d.find(FAKE_ROOT, "~$relatorio.docx").len(), 0);
}

#[test]
fn big_delete_batch_waits_for_confirmation_and_can_be_undone() {
    let mut ids = Vec::new();
    let e = env(|d| {
        for i in 0..60 {
            ids.push(d.add_file(FAKE_ROOT, &format!("f{i}.txt"), b"x"));
        }
    });
    for i in 0..60 {
        e.tree.remove(&e.root, &format!("f{i}.txt"), false).unwrap();
    }
    assert!(e.db.children(&e.root).unwrap().is_empty(), "somem da pasta");
    age_queue(&e);
    let rep = e.engine.run_once().unwrap();
    assert_eq!(rep.waiting_confirmation, 60);
    assert!(
        ids.iter().all(|i| !e.d.file(i).unwrap().trashed),
        "nada foi à lixeira"
    );
    assert_eq!(events(&e, "trash_confirmation_needed"), 1);
    // Desfazer: tudo volta, com os mesmos nomes.
    Engine::undo_trash(&e.db, false).unwrap();
    assert_eq!(e.db.children(&e.root).unwrap().len(), 60);
    assert!(e.db.lookup(&e.root, "f7.txt").unwrap().is_some());
    // Apagar de novo e confirmar.
    for i in 0..60 {
        e.tree.remove(&e.root, &format!("f{i}.txt"), false).unwrap();
    }
    age_queue(&e);
    e.engine.run_once().unwrap();
    Engine::confirm_trash(&e.db).unwrap();
    drain(&e);
    assert!(ids.iter().all(|i| e.d.file(i).unwrap().trashed));
    assert_eq!(e.d.deletes_received(), 0, "nunca exclusão definitiva");
    // Lote pequeno vai direto.
    let small = put(&e, &e.root, "um.txt", b"1");
    drain(&e);
    e.tree.remove(&e.root, "um.txt", false).unwrap();
    drain(&e);
    assert!(e.d.file(&small).unwrap().trashed);
}

#[test]
fn remote_deletion_keeps_local_changes_in_recovery_and_clean_copies_in_trash() {
    let mut ids = (String::new(), String::new(), String::new());
    let e = env(|d| {
        ids.0 = d.add_file(FAKE_ROOT, "limpo.txt", b"igual a nuvem");
        ids.1 = d.add_file(FAKE_ROOT, "editado.txt", b"base");
        ids.2 = d.add_folder(FAKE_ROOT, "Projeto");
    });
    let a = e.db.item(&ids.0).unwrap().unwrap();
    e.cache.download_all(&a).unwrap();
    let b = e.db.item(&ids.1).unwrap().unwrap();
    e.cache.download_all(&b).unwrap();
    edit(&e, &ids.1, b"alteracao nao enviada");
    // Arquivo criado aqui dentro de pasta que outro aparelho apagou.
    let novo = put(&e, &ids.2, "rascunho.txt", b"so aqui");
    e.d.trash(&ids.0);
    e.d.trash(&ids.1);
    e.d.trash(&ids.2);
    sync_once(&e.db, &*e.client).unwrap();
    e.engine.run_once().unwrap();
    let rec = e.t.path().join("Recuperação");
    let mut found = Vec::new();
    for day in std::fs::read_dir(&rec).unwrap() {
        for f in std::fs::read_dir(day.unwrap().path()).unwrap() {
            let p = f.unwrap().path();
            found.push((
                p.file_name().unwrap().to_string_lossy().into_owned(),
                std::fs::read(&p).unwrap(),
            ));
        }
    }
    found.sort();
    assert_eq!(
        found,
        vec![
            ("editado.txt".into(), b"alteracao nao enviada".to_vec()),
            ("rascunho.txt".into(), b"so aqui".to_vec()),
        ]
    );
    assert_eq!(
        std::fs::read(e.t.path().join("Trash/files/limpo.txt")).unwrap(),
        b"igual a nuvem"
    );
    assert!(events(&e, "recovered") >= 2);
    for i in [&ids.0, &ids.1, &novo] {
        assert!(e.db.item(i).unwrap().is_none());
    }
    assert!(
        e.d.find(&ids.2, "rascunho.txt").is_empty(),
        "não ressuscita pasta apagada"
    );
}

#[test]
fn failing_local_trash_keeps_the_copy_and_reports() {
    let mut id = String::new();
    let e = env(|d| id = d.add_file(FAKE_ROOT, "importante.txt", b"dado"));
    // Lixeira do computador indisponível (caminho é um arquivo).
    std::fs::write(e.t.path().join("Trash"), b"x").unwrap();
    let it = e.db.item(&id).unwrap().unwrap();
    e.cache.download_all(&it).unwrap();
    e.d.trash(&id);
    sync_once(&e.db, &*e.client).unwrap();
    e.engine.run_once().unwrap();
    let path = e.cache.path(&id).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"dado", "cópia preservada");
    let s = e.db.local_state(&id).unwrap().unwrap();
    assert_eq!(s.delete_state, DeleteState::RemoteGone);
    assert!(s.error.is_some());
    assert_eq!(events(&e, "preserve_failed"), 1);
    // Lixeira volta: a próxima rodada conclui.
    std::fs::remove_file(e.t.path().join("Trash")).unwrap();
    e.engine.run_once().unwrap();
    assert!(e.db.item(&id).unwrap().is_none());
    assert!(e.t.path().join("Trash/files/importante.txt").exists());
}

#[test]
fn offline_and_paused_lose_nothing_and_queue_survives_reopen() {
    let e = env(|_| {});
    let id = put(&e, &e.root, "a.txt", b"conteudo");
    e.d.set_offline(true);
    age_queue(&e);
    let _ = e.engine.run_once();
    let op = ops::get(&e.db.conn(), OpKind::Upload, &id)
        .unwrap()
        .unwrap();
    assert_eq!(op.attempts, 0);
    assert_eq!(op.state, OpState::Queued);
    // Banco reaberto (reinício): a fila continua lá.
    let path = e.db.path().to_path_buf();
    let db2 = Db::open(&path).unwrap();
    assert!(
        ops::get(&db2.conn(), OpKind::Upload, &id)
            .unwrap()
            .is_some()
    );
    drop(db2);
    e.d.set_offline(false);
    drain(&e);
    assert_eq!(e.d.content_of(&id).unwrap(), b"conteudo");
}

#[test]
fn test_folder_mode_uploads_only_inside_and_guard_refuses_unknown_sessions() {
    let d = Arc::new(FakeDrive::new());
    let root = d.add_folder(FAKE_ROOT, "Nuvra-Teste");
    let outside = d.add_file(FAKE_ROOT, "pessoal.txt", b"privado");
    let t = tempfile::tempdir().unwrap();
    let db = Arc::new(Db::open(&t.path().join("s.db")).unwrap());
    let client: Arc<dyn CloudProvider> = Arc::new(
        DriveClient::test_folder(d.transport(), Arc::new(StaticToken), &root)
            .with_sleeper(Arc::new(|_| {})),
    );
    sync_once(&db, &*client).unwrap();
    let cache = Cache::new(t.path().join("cache"), db.clone(), client.clone()).unwrap();
    let files = Arc::new(LocalFiles::default());
    let tree = LocalTree::new(
        db.clone(),
        cache.clone(),
        files.clone(),
        disposal(t.path()),
        t.path().join("m"),
        0,
    );
    let engine = Engine::new(
        db.clone(),
        client.clone(),
        cache,
        files,
        disposal(t.path()),
        cfg(t.path()),
    );
    engine.refill_ids().unwrap();
    let it = tree.create_file(&root, "teste.txt").unwrap();
    tree.write(&it.id, 0, b"ok").unwrap();
    tree.release_write(&it.id).unwrap();
    db.conn()
        .execute("UPDATE ops SET next_try_ms = 0", [])
        .unwrap();
    engine.run_once().unwrap();
    assert_eq!(d.content_of(&it.id).unwrap(), b"ok");
    assert_eq!(d.file(&it.id).unwrap().parents[0], root);
    // Sessão que a trava não viu abrir: recusada sem sair da máquina.
    let r = client.upload_chunk(
        "https://www.googleapis.com/upload/drive/v3/files?uploadType=resumable&upload_id=S999",
        0,
        b"x",
        1,
    );
    assert!(r.is_err());
    // Nada fora da pasta de testes foi tocado.
    assert_eq!(d.content_of(&outside).unwrap(), b"privado");
    assert!(!d.file(&outside).unwrap().trashed);
    assert_eq!(d.deletes_received(), 0);
    let _ = PathBuf::new();
}
