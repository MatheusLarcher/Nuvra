//! Pastas fora do backup: nada delas sai da máquina até a escolha "enviar mesmo assim".

use nuvra_core::cache::Cache;
use nuvra_core::db::Db;
use nuvra_core::index::sync_once;
use nuvra_core::localtree::{LocalFiles, LocalTree};
use nuvra_core::loose::{self, Admission, Decision, LoosePolicy, Reason};
use nuvra_core::model::ItemKind;
use nuvra_core::ops::{self, OpState};
use nuvra_core::provider::CloudProvider;
use nuvra_core::release::{Mode, Releaser, Skip};
use nuvra_core::sync::{Engine, EngineConfig};
use nuvra_core::trash::Disposal;
use nuvra_drive::drive::DriveClient;
use nuvra_drive::testing::{FAKE_ROOT, FakeDrive, StaticToken};
use nuvra_drive::transport::Method;
use std::sync::Arc;

struct Env {
    t: tempfile::TempDir,
    d: Arc<FakeDrive>,
    db: Arc<Db>,
    cache: Arc<Cache>,
    tree: Arc<LocalTree>,
    engine: Engine,
    rel: Releaser,
    policy: LoosePolicy,
    root: String,
}

fn env(limit: u64, build: impl FnOnce(&FakeDrive)) -> Env {
    let d = Arc::new(FakeDrive::new());
    build(&d);
    let t = tempfile::tempdir().unwrap();
    let db = Arc::new(Db::open(&t.path().join("state.db")).unwrap());
    let client: Arc<dyn CloudProvider> = Arc::new(
        DriveClient::my_drive(d.transport(), Arc::new(StaticToken)).with_sleeper(Arc::new(|_| {})),
    );
    sync_once(&db, &*client).unwrap();
    let cache = Cache::new(t.path().join("cache"), db.clone(), client.clone()).unwrap();
    let files = Arc::new(LocalFiles::default());
    let disposal = Disposal {
        trash_root: t.path().join("Trash"),
        recovery_dir: t.path().join("Rec"),
    };
    let policy = LoosePolicy {
        limit,
        ..LoosePolicy::default()
    };
    let tree = LocalTree::new(
        db.clone(),
        cache.clone(),
        files.clone(),
        disposal.clone(),
        t.path().join("Google Drive"),
        0,
    );
    let engine = Engine::new(
        db.clone(),
        client.clone(),
        cache.clone(),
        files.clone(),
        disposal,
        EngineConfig {
            parallel: 4,
            kbps: 0,
            settle_ms: 0,
            trash_threshold: 50,
            machine: "PC".into(),
            mount: t.path().join("Google Drive"),
            loose: policy.clone(),
        },
    );
    engine.refill_ids().unwrap();
    let p2 = policy.clone();
    let rel = Releaser::new(
        db.clone(),
        client,
        cache.clone(),
        files,
        Arc::new(|| Ok(())),
        Arc::new(move |c, it| p2.is_excluded(c, it)),
    );
    let root = db.meta_get("root_id").unwrap().unwrap();
    Env {
        t,
        d,
        db,
        cache,
        tree,
        engine,
        rel,
        policy,
        root,
    }
}

fn put(e: &Env, parent: &str, name: &str, data: &[u8]) -> String {
    let it = e.tree.create_file(parent, name).unwrap();
    e.tree.write(&it.id, 0, data).unwrap();
    e.tree.release_write(&it.id).unwrap();
    it.id
}

fn fill(e: &Env, parent: &str, n: usize) {
    for i in 0..n {
        put(e, parent, &format!("f{i:05}.txt"), b"x");
    }
}

/// Roda a fila até não haver nada pronto (as paradas por pasta fora ficam para depois).
fn drain(e: &Env) {
    for _ in 0..20 {
        e.db.conn()
            .execute(
                "UPDATE ops SET created_ms = created_ms - 60000 WHERE next_try_ms < ?1",
                [nuvra_core::now_ms() + 1000],
            )
            .unwrap();
        e.engine.run_once().unwrap();
        let ready = ops::ready(&e.db.conn(), nuvra_core::now_ms(), 10).unwrap();
        if ready.is_empty() {
            return;
        }
    }
    panic!("fila não parou");
}

fn upload_requests(e: &Env) -> usize {
    e.d.requests_to_server()
        .iter()
        .filter(|r| {
            r.url.contains("/upload/") || (r.method == Method::Post && r.url.contains("/files?"))
        })
        .count()
}

fn events(e: &Env, kind: &str) -> Vec<nuvra_core::db::Event> {
    e.db.events_since(0, 100_000)
        .unwrap()
        .into_iter()
        .filter(|ev| ev.kind == kind)
        .collect()
}

#[test]
fn limit_is_strictly_more_than_the_configured_count() {
    let e = env(2000, |_| {});
    let mut dirs = Vec::new();
    for n in [1999usize, 2000, 2001] {
        let dir = e.tree.mkdir(&e.root, &format!("n{n}")).unwrap();
        fill(&e, &dir.id, n);
        dirs.push((n, dir));
    }
    let c = e.db.conn();
    for (n, dir) in &dirs {
        let file = nuvra_core::db::item(&c, &dir.id).unwrap().unwrap();
        let a = e.policy.admit(&c, &file);
        if *n > 2000 {
            assert_eq!(
                a,
                Admission::Excluded {
                    folder_id: dir.id.clone(),
                    reason: Reason::Count,
                    files: 2001
                }
            );
        } else {
            assert!(a.allowed(), "{n}: {a:?}");
        }
    }
}

#[test]
fn excluded_folder_sends_nothing_and_warns_once() {
    let e = env(2000, |_| {});
    let dir = e.tree.mkdir(&e.root, "Fotos soltas").unwrap();
    drain(&e); // a pasta em si sobe enquanto está vazia
    let before = upload_requests(&e);
    fill(&e, &dir.id, 2001);
    drain(&e);
    drain(&e);
    assert_eq!(upload_requests(&e), before, "nenhum envio da pasta fora");
    assert_eq!(e.d.children(&dir.id).len(), 0);
    let ev = events(&e, "folder_excluded");
    assert_eq!(ev.len(), 1, "um aviso por pasta");
    let detail: serde_json::Value = serde_json::from_str(ev[0].detail.as_ref().unwrap()).unwrap();
    assert_eq!(detail["files"], 2001);
    assert_eq!(detail["reason"], "count");
    let l = loose::list(&e.db.conn()).unwrap();
    assert_eq!(l.len(), 1);
    assert_eq!((l[0].decision, l[0].files), (Decision::Pending, 2001));
    // Tudo continua na máquina, com alteração pendente.
    assert_eq!(
        ops::count(&e.db.conn(), None, Some(OpState::Queued)).unwrap(),
        2001
    );
}

#[test]
fn nesting_counts_only_direct_files_but_exclusion_covers_subfolders() {
    let e = env(5, |_| {});
    let a = e.tree.mkdir(&e.root, "A").unwrap();
    let b = e.tree.mkdir(&a.id, "B").unwrap();
    fill(&e, &a.id, 4);
    fill(&e, &b.id, 4); // 4 + 4: nenhuma passa de 5 sozinha
    drain(&e);
    assert_eq!(e.d.children(&b.id).len(), 4);
    // A passa do limite: B, dentro dela, também fica fora.
    put(&e, &a.id, "extra1", b"1");
    put(&e, &a.id, "extra2", b"2");
    let deep = put(&e, &b.id, "novo-em-B", b"3");
    let sent = upload_requests(&e);
    drain(&e);
    assert_eq!(upload_requests(&e), sent);
    assert!(!e.db.item(&deep).unwrap().unwrap().remote);
    // O que já tinha subido continua na nuvem.
    assert_eq!(e.d.children(&a.id).len(), 5); // 4 arquivos + pasta B
    assert_eq!(e.d.deletes_received(), 0);
}

#[test]
fn programming_folders_are_caught_by_name() {
    let e = env(2000, |_| {});
    let nm = e.tree.mkdir(&e.root, "node_modules").unwrap();
    let git = e.tree.mkdir(&e.root, ".git").unwrap();
    let build = e.tree.mkdir(&e.root, "build").unwrap();
    let pkg = e.tree.mkdir(&nm.id, "react").unwrap();
    put(&e, &pkg.id, "index.js", b"x");
    put(&e, &git.id, "HEAD", b"ref");
    put(&e, &build.id, "saida.txt", b"y");
    drain(&e);
    assert!(
        !e.d.exists(&nm.id),
        "pasta node_modules não é criada no Drive"
    );
    assert!(!e.d.exists(&git.id));
    assert!(
        e.d.exists(&build.id),
        "'build' sozinho não é nome de exclusão"
    );
    assert_eq!(e.d.children(&build.id).len(), 1);
    let reasons: Vec<_> = loose::list(&e.db.conn())
        .unwrap()
        .into_iter()
        .map(|f| (f.name, f.reason))
        .collect();
    assert!(reasons.contains(&("node_modules".into(), Reason::Name)));
    assert!(reasons.contains(&(".git".into(), Reason::Name)));
}

#[test]
fn send_anyway_and_keep_out_survive_restart() {
    let e = env(3, |_| {});
    let send = e.tree.mkdir(&e.root, "Enviar").unwrap();
    let out = e.tree.mkdir(&e.root, "Fora").unwrap();
    drain(&e);
    fill(&e, &send.id, 4);
    fill(&e, &out.id, 4);
    drain(&e);
    assert_eq!(e.d.children(&send.id).len(), 0);

    loose::decide(&e.db.conn(), &send.id, Decision::Send).unwrap();
    loose::decide(&e.db.conn(), &out.id, Decision::KeepOut).unwrap();
    // Escolha vale só para pasta.
    let f = put(&e, &e.root, "solto.txt", b"z");
    assert!(loose::decide(&e.db.conn(), &f, Decision::Send).is_err());
    drain(&e);
    assert_eq!(e.d.children(&send.id).len(), 4);
    assert_eq!(e.d.children(&out.id).len(), 0);

    // Reinício: a escolha é lida do banco (outra conexão, mesmo arquivo).
    let reopened = Db::open(&e.t.path().join("state.db")).unwrap();
    let l = loose::list(&reopened.conn()).unwrap();
    assert_eq!(l.len(), 1);
    assert_eq!(
        (l[0].id.as_str(), l[0].decision),
        (out.id.as_str(), Decision::KeepOut)
    );
    // "Manter fora" continua mesmo voltando para baixo do limite; aviso não repete.
    let it = reopened.item(&out.id).unwrap().unwrap();
    assert!(e.policy.is_excluded(&reopened.conn(), &it));
    assert_eq!(events(&e, "folder_excluded").len(), 2);
    assert_eq!(events(&e, "folder_decision").len(), 2);
}

#[test]
fn excluded_folders_are_never_released() {
    let mut nm = String::new();
    let mut lib = String::new();
    let e = env(2000, |d| {
        nm = d.add_folder(FAKE_ROOT, "node_modules");
        lib = d.add_file(&nm, "lib.js", b"codigo");
    });
    let it = e.db.item(&lib).unwrap().unwrap();
    assert_eq!(it.kind, ItemKind::File);
    e.cache.download_all(&it).unwrap();
    assert_eq!(e.rel.release_one(&lib, Mode::Manual), Err(Skip::Excluded));
    assert!(e.cache.is_local(&it));
}

#[test]
fn undecidable_count_does_not_assume_upload_is_allowed() {
    let e = env(2000, |_| {});
    let dir = e.tree.mkdir(&e.root, "Pasta").unwrap();
    drain(&e);
    put(&e, &dir.id, "a.txt", b"a");
    e.db.conn()
        .execute_batch("DROP TABLE folder_policy")
        .unwrap();
    let sent = upload_requests(&e);
    drain(&e);
    assert_eq!(upload_requests(&e), sent);
    let it = e.db.item(&dir.id).unwrap().unwrap();
    assert_eq!(e.policy.admit(&e.db.conn(), &it), Admission::Unknown);
}

/// Ícone de estado: arquivo e resumo de pasta (erro > sincronizando > nuvem > check).
#[test]
fn badges_follow_the_folder_priority() {
    use nuvra_core::badge::{Badge, badge};
    use nuvra_core::model::Pin;
    let (mut dir, mut a, mut b) = Default::default();
    let e = env(2000, |d| {
        dir = d.add_folder(FAKE_ROOT, "Docs");
        a = d.add_file(&dir, "a.txt", b"a");
        b = d.add_file(&dir, "b.txt", b"b");
    });
    let get = |id: &str| {
        let c = e.db.conn();
        let it = nuvra_core::db::item(&c, id).unwrap().unwrap();
        let pin = nuvra_core::release::effective_pin(&c, &it).unwrap();
        badge(&c, &e.policy, pin, &it).unwrap()
    };
    assert_eq!(get(&a), Badge::Cloud);
    assert_eq!(get(&dir), Badge::Cloud);
    for id in [&a, &b] {
        e.cache
            .download_all(&e.db.item(id).unwrap().unwrap())
            .unwrap();
    }
    assert_eq!(get(&a), Badge::Local);
    assert_eq!(get(&dir), Badge::Local);
    e.rel.set_pin(&dir, Pin::Keep).unwrap();
    assert_eq!(get(&a), Badge::Pinned);
    assert_eq!(get(&dir), Badge::Pinned);
    // Novo arquivo esperando envio: pasta sincronizando.
    let n = put(&e, &dir, "novo.txt", b"n");
    assert_eq!(get(&n), Badge::Syncing);
    assert_eq!(get(&dir), Badge::Syncing);
    // Falha vence tudo.
    e.db.tx(|tx| {
        let seq = ops::get(tx, ops::OpKind::Upload, &n)?.unwrap().seq;
        ops::fail(tx, seq, "x")?;
        Ok(())
    })
    .unwrap();
    assert_eq!(get(&n), Badge::Error);
    assert_eq!(get(&dir), Badge::Error);
    // Pasta de programação: fora do backup.
    let nm = e.tree.mkdir(&e.root, "node_modules").unwrap();
    let js = put(&e, &nm.id, "x.js", b"x");
    assert_eq!(get(&nm.id), Badge::Excluded);
    assert_eq!(get(&js), Badge::Excluded);
}
