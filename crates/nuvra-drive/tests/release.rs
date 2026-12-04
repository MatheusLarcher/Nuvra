//! Liberar espaço contra o Drive simulado: toda dúvida termina em "não apagou".

#![allow(clippy::type_complexity)]

use nuvra_core::cache::Cache;
use nuvra_core::db::Db;
use nuvra_core::index::sync_once;
use nuvra_core::localtree::{LocalFiles, LocalTree};
use nuvra_core::model::{Pin, Presence};
use nuvra_core::ops::{self, OpState};
use nuvra_core::provider::CloudProvider;
use nuvra_core::release::{Excluded, Mode, Releaser, Skip, Stage, no_exclusions};
use nuvra_core::sync::{Engine, EngineConfig};
use nuvra_core::trash::Disposal;
use nuvra_drive::drive::DriveClient;
use nuvra_drive::testing::{FAKE_ROOT, FakeDrive, StaticToken};
use nuvra_drive::transport::Method;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

const DAY: i64 = 24 * 60 * 60 * 1000;

struct Env {
    _t: tempfile::TempDir,
    d: Arc<FakeDrive>,
    db: Arc<Db>,
    client: Arc<dyn CloudProvider>,
    cache: Arc<Cache>,
    files: Arc<LocalFiles>,
    tree: Arc<LocalTree>,
    engine: Engine,
    rel: Releaser,
    /// 0 = liberado, 1 = pausado, 2 = conta desconectada.
    gate: Arc<AtomicU8>,
    root: String,
}

fn env_ex(build: impl FnOnce(&FakeDrive), excluded: Excluded) -> Env {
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
            parallel: 2,
            kbps: 0,
            settle_ms: 0,
            trash_threshold: 50,
            machine: "PC".into(),
            mount: t.path().join("Google Drive"),
            loose: Default::default(),
        },
    );
    engine.refill_ids().unwrap();
    let gate = Arc::new(AtomicU8::new(0));
    let g = gate.clone();
    let rel = Releaser::new(
        db.clone(),
        client.clone(),
        cache.clone(),
        files.clone(),
        Arc::new(move || match g.load(Ordering::SeqCst) {
            0 => Ok(()),
            1 => Err("sincronização pausada".into()),
            _ => Err("conta desconectada".into()),
        }),
        excluded,
    );
    let root = db.meta_get("root_id").unwrap().unwrap();
    Env {
        _t: t,
        d,
        db,
        client,
        cache,
        files,
        tree,
        engine,
        rel,
        gate,
        root,
    }
}

fn env(build: impl FnOnce(&FakeDrive)) -> Env {
    env_ex(build, no_exclusions())
}

/// Abre (baixa e confere) como a pasta montada faria.
fn open(e: &Env, id: &str) {
    let it = e.db.item(id).unwrap().unwrap();
    e.cache.download_all(&it).unwrap();
    e.cache.touch(id);
}

fn age(e: &Env, id: &str, ms: i64) {
    e.db.conn()
        .execute(
            "UPDATE local_state SET last_access_ms = ?2 WHERE item_id = ?1",
            rusqlite::params![id, nuvra_core::now_ms() - ms],
        )
        .unwrap();
}

fn cache_file(e: &Env, id: &str) -> std::path::PathBuf {
    e.cache.path(id).unwrap()
}

/// A cópia continua inteira e marcada como local.
fn kept(e: &Env, id: &str, data: &[u8]) {
    assert_eq!(std::fs::read(cache_file(e, id)).unwrap(), data, "{id}");
    let it = e.db.item(id).unwrap().unwrap();
    assert!(e.cache.is_local(&it), "{id} deveria continuar na máquina");
}

fn gone(e: &Env, id: &str) {
    assert!(
        !cache_file(e, id).exists(),
        "{id} deveria ter sido liberado"
    );
    let s = e.db.local_state(id).unwrap().unwrap();
    assert_eq!(s.presence, Presence::Cloud);
}

fn live_checks(e: &Env, id: &str) -> usize {
    e.d.requests_to_server()
        .iter()
        .filter(|r| {
            r.method == Method::Get
                && r.url.contains(&format!("/files/{id}?"))
                && !r.url.contains("alt=media")
        })
        .count()
}

fn drain(e: &Env) {
    for _ in 0..20 {
        e.db.conn()
            .execute(
                "UPDATE ops SET next_try_ms = 0, created_ms = created_ms - 60000",
                [],
            )
            .unwrap();
        e.engine.run_once().unwrap();
        if ops::count(&e.db.conn(), None, Some(OpState::Queued)).unwrap() == 0 {
            return;
        }
    }
    panic!("fila não esvaziou");
}

#[test]
fn release_queries_drive_right_before_removing_and_reopen_downloads_again() {
    let mut id = String::new();
    let e = env(|d| id = d.add_file(FAKE_ROOT, "a.pdf", b"conteudo"));
    open(&e, &id);
    let before = live_checks(&e, &id);
    assert_eq!(e.rel.release_one(&id, Mode::Manual), Ok(8));
    assert_eq!(
        live_checks(&e, &id),
        before + 1,
        "consulta ao Drive na hora"
    );
    gone(&e, &id);
    let it = e.db.item(&id).unwrap().unwrap();
    assert_eq!(e.cache.read(&it, 0, 8).unwrap(), b"conteudo");
    // Liberar de novo algo já só na nuvem não faz nada.
    assert_eq!(e.rel.release_one(&id, Mode::Manual), Err(Skip::NotLocal));
}

/// Cada situação de dúvida, uma por vez: o arquivo fica e o motivo aparece.
#[test]
fn every_doubt_keeps_the_local_copy() {
    type Setup = fn(&Env, &str) -> Option<Box<dyn FnOnce(&Env)>>;
    let cases: Vec<(&str, Setup, fn(&Skip) -> bool)> = vec![
        (
            "sem internet",
            |e, _| {
                e.d.set_offline(true);
                Some(Box::new(|e: &Env| e.d.set_offline(false)))
            },
            |s| *s == Skip::Offline,
        ),
        (
            "na lixeira do Drive",
            |e, id| {
                e.d.trash(id);
                None
            },
            |s| *s == Skip::RemoteTrashed,
        ),
        (
            "removido no Drive",
            |e, id| {
                e.d.remove_by_other_client(id);
                None
            },
            |s| *s == Skip::RemoteMissing,
        ),
        (
            "nuvem com outra versão",
            |e, id| {
                e.d.set_content(id, b"outro conteudo");
                None
            },
            |s| *s == Skip::RemoteDiffers,
        ),
        (
            "erro do Google",
            |e, _| {
                e.d.fail_next(&[400]);
                None
            },
            |s| matches!(s, Skip::Error(_)),
        ),
        (
            "pausado",
            |e, _| {
                e.gate.store(1, Ordering::SeqCst);
                None
            },
            |s| matches!(s, Skip::Blocked(m) if m.contains("pausada")),
        ),
        (
            "conta desconectada",
            |e, _| {
                e.gate.store(2, Ordering::SeqCst);
                None
            },
            |s| matches!(s, Skip::Blocked(m) if m.contains("desconectada")),
        ),
        (
            "aberto para gravação",
            |e, id| {
                e.tree.open_write(id, false).unwrap();
                None
            },
            // Abrir para gravar já marca alteração pendente: os dois motivos barram.
            |s| matches!(s, Skip::Open | Skip::Dirty),
        ),
        (
            "marcado para manter",
            |e, id| {
                e.rel.set_pin(id, Pin::Keep).unwrap();
                None
            },
            |s| *s == Skip::Pinned,
        ),
        (
            "envio pendente",
            |e, id| {
                e.db.tx(|tx| {
                    ops::enqueue(tx, ops::OpKind::Upload, id, None, 0)?;
                    Ok(())
                })
                .unwrap();
                None
            },
            |s| *s == Skip::Pending,
        ),
        (
            "envio com falha",
            |e, id| {
                e.db.tx(|tx| {
                    ops::enqueue(tx, ops::OpKind::Upload, id, None, 0)?;
                    let seq = ops::get(tx, ops::OpKind::Upload, id)?.unwrap().seq;
                    ops::fail(tx, seq, "x")?;
                    Ok(())
                })
                .unwrap();
                None
            },
            |s| *s == Skip::Failed,
        ),
        (
            "alteração não enviada",
            |e, id| {
                e.db.conn()
                    .execute("UPDATE local_state SET dirty = 1 WHERE item_id = ?1", [id])
                    .unwrap();
                None
            },
            |s| *s == Skip::Dirty,
        ),
    ];
    for (name, setup, expect) in cases {
        let mut id = String::new();
        let e = env(|d| id = d.add_file(FAKE_ROOT, "doc.txt", b"dado precioso"));
        open(&e, &id);
        let undo = setup(&e, &id);
        let got = e.rel.release_one(&id, Mode::Manual);
        assert!(
            matches!(&got, Err(s) if expect(s)),
            "{name}: resultado {got:?}"
        );
        if let Err(s) = &got {
            assert!(!s.reason().is_empty());
        }
        assert_eq!(
            std::fs::read(cache_file(&e, &id)).unwrap(),
            b"dado precioso",
            "{name}"
        );
        if let Some(u) = undo {
            u(&e);
        }
    }
}

#[test]
fn local_copy_different_from_confirmed_is_never_removed() {
    let mut id = String::new();
    let e = env(|d| id = d.add_file(FAKE_ROOT, "a.txt", b"original"));
    open(&e, &id);
    // Alguém mexeu no arquivo do cache por fora (ou o disco corrompeu).
    std::fs::write(cache_file(&e, &id), b"0riginal").unwrap();
    assert_eq!(
        e.rel.release_one(&id, Mode::Manual),
        Err(Skip::LocalDiffers)
    );
    assert_eq!(std::fs::read(cache_file(&e, &id)).unwrap(), b"0riginal");
}

#[test]
fn temporary_unsent_and_excluded_files_are_never_released() {
    let mut keep_out = String::new();
    let excluded: Excluded = Arc::new(|_, it| it.local_name == "fora.txt");
    let e = env_ex(
        |d| keep_out = d.add_file(FAKE_ROOT, "fora.txt", b"ignorado"),
        excluded,
    );
    open(&e, &keep_out);
    assert_eq!(
        e.rel.release_one(&keep_out, Mode::Manual),
        Err(Skip::Excluded)
    );
    // Temporário de programa e arquivo que ainda não subiu.
    let tmp = e.tree.create_file(&e.root, "x.part").unwrap();
    e.tree.release_write(&tmp.id).unwrap();
    let new = e.tree.create_file(&e.root, "novo.txt").unwrap();
    e.tree.write(&new.id, 0, b"novo").unwrap();
    e.tree.release_write(&new.id).unwrap();
    for id in [&tmp.id, &new.id] {
        let r = e.rel.release_one(id, Mode::Manual);
        assert!(
            matches!(r, Err(Skip::NotUploaded | Skip::LocalOnly | Skip::Dirty)),
            "{r:?}"
        );
    }
    // Depois de enviado e conferido, o pedido manual libera; o automático nunca.
    drain(&e);
    age(&e, &new.id, 400 * DAY);
    assert_eq!(
        e.rel.release_one(&new.id, Mode::Auto { days: 30 }),
        Err(Skip::CreatedHere)
    );
    assert_eq!(e.rel.release_one(&new.id, Mode::Manual), Ok(4));
}

/// Mudanças entre as conferências e a remoção cancelam a remoção.
#[test]
fn changes_between_checks_abort() {
    let cases: Vec<(Stage, fn(&Env, &str), Skip)> = vec![
        (
            Stage::LocalChecked,
            |e, id| {
                e.tree.open_write(id, false).unwrap();
                e.tree.write(id, 0, b"X").unwrap();
                e.tree.release_write(id).unwrap();
            },
            Skip::Changed,
        ),
        (
            Stage::RemoteChecked,
            |e, id| {
                e.tree.open_write(id, false).unwrap();
            },
            Skip::Open,
        ),
        (
            Stage::LocalChecked,
            |e, id| e.d.set_content(id, b"mudou na nuvem"),
            Skip::RemoteDiffers,
        ),
        (
            Stage::RemoteChecked,
            |e, _| e.gate.store(1, Ordering::SeqCst),
            Skip::Blocked("sincronização pausada".into()),
        ),
        (
            Stage::RemoteChecked,
            |e, id| {
                // Envio enfileirado no meio do caminho.
                e.db.tx(|tx| {
                    ops::enqueue(tx, ops::OpKind::Upload, id, None, 0)?;
                    Ok(())
                })
                .unwrap();
            },
            Skip::Pending,
        ),
    ];
    for (i, (stage, act, want)) in cases.into_iter().enumerate() {
        let mut id = String::new();
        let e = Arc::new(env(|d| id = d.add_file(FAKE_ROOT, "c.txt", b"conteudo")));
        open(&e, &id);
        let weak = Arc::downgrade(&e);
        e.rel.set_hook(Some(Box::new(move |s, item| {
            if s == stage {
                if let Some(e) = weak.upgrade() {
                    act(&e, item);
                }
            }
            true
        })));
        let got = e.rel.release_one(&id, Mode::Manual);
        assert!(
            got == Err(want.clone())
                || (want == Skip::Blocked("sincronização pausada".into())
                    && matches!(got, Err(Skip::Blocked(_)))),
            "caso {i}: {got:?}"
        );
        assert!(cache_file(&e, &id).exists(), "caso {i}");
        e.rel.set_hook(None);
    }
}

/// Queda do processo em cada fronteira: nunca fica "local" sem arquivo, nem some arquivo
/// que o banco ainda acha que está na máquina.
#[test]
fn crash_at_each_boundary_is_recoverable() {
    for stage in [Stage::LocalChecked, Stage::RemoteChecked, Stage::Committed] {
        let mut id = String::new();
        let e = env(|d| id = d.add_file(FAKE_ROOT, "c.bin", b"abcdef"));
        open(&e, &id);
        e.rel.set_hook(Some(Box::new(move |s, _| s != stage)));
        let _ = e.rel.release_one(&id, Mode::Manual);
        e.rel.set_hook(None);
        let it = e.db.item(&id).unwrap().unwrap();
        if stage == Stage::Committed {
            // Banco já diz "só na nuvem"; o arquivo sobrou e a recuperação o tira.
            assert!(!e.cache.is_local(&it));
            assert!(cache_file(&e, &id).exists());
            assert_eq!(e.rel.recover(), 1);
            assert!(!cache_file(&e, &id).exists());
            assert_eq!(e.cache.read(&it, 0, 6).unwrap(), b"abcdef");
        } else {
            kept(&e, &id, b"abcdef");
            assert_eq!(e.rel.recover(), 0, "{stage:?}");
            kept(&e, &id, b"abcdef");
        }
    }
}

#[test]
fn recover_never_touches_work_in_progress() {
    let e = env(|_| {});
    let it = e.tree.create_file(&e.root, "novo.txt").unwrap();
    e.tree.write(&it.id, 0, b"rascunho").unwrap();
    e.tree.release_write(&it.id).unwrap();
    assert_eq!(e.rel.recover(), 0);
    assert_eq!(std::fs::read(cache_file(&e, &it.id)).unwrap(), b"rascunho");
}

#[test]
fn automatic_release_only_for_opened_files_after_the_limit() {
    let (mut old, mut fresh, mut pinned, mut cloud) = Default::default();
    let e = env(|d| {
        old = d.add_file(FAKE_ROOT, "velho.txt", b"1");
        fresh = d.add_file(FAKE_ROOT, "recente.txt", b"2");
        pinned = d.add_file(FAKE_ROOT, "fixo.txt", b"3");
        cloud = d.add_file(FAKE_ROOT, "nuvem.txt", b"4");
    });
    for id in [&old, &fresh, &pinned, &cloud] {
        open(&e, id);
    }
    age(&e, &old, 31 * DAY);
    age(&e, &fresh, 29 * DAY);
    age(&e, &pinned, 300 * DAY);
    e.rel.set_pin(&pinned, Pin::Keep).unwrap();
    e.rel.set_pin(&cloud, Pin::CloudOnly).unwrap();
    age(&e, &cloud, 11 * 60 * 1000);

    // Desligado (0 dias): só o "só na nuvem" sai.
    let rep = e.rel.auto_pass(0);
    assert_eq!(rep.released, 1);
    gone(&e, &cloud);
    kept(&e, &old, b"1");

    // Pausado: nada sai.
    e.gate.store(1, Ordering::SeqCst);
    assert_eq!(e.rel.auto_pass(30).released, 0);
    kept(&e, &old, b"1");
    e.gate.store(0, Ordering::SeqCst);

    let rep = e.rel.auto_pass(30);
    assert_eq!(rep.released, 1, "{:?}", rep.items);
    gone(&e, &old);
    kept(&e, &fresh, b"2");
    kept(&e, &pinned, b"3");
}

#[test]
fn folder_choices_apply_inside_and_report_each_item() {
    let (mut dir, mut a, mut b, mut c) = Default::default();
    let e = env(|d| {
        dir = d.add_folder(FAKE_ROOT, "Fotos");
        a = d.add_file(&dir, "a.jpg", b"aaaa");
        let sub = d.add_folder(&dir, "2025");
        b = d.add_file(&sub, "b.jpg", b"bb");
        c = d.add_file(&sub, "c.jpg", b"c");
    });
    // Manter na máquina: tudo dentro passa a ser baixado.
    e.rel.set_pin(&dir, Pin::Keep).unwrap();
    assert_eq!(e.rel.pinned_missing().len(), 3);
    let rep = e.rel.download(&dir);
    assert_eq!(rep.released, 3);
    assert!(e.rel.pinned_missing().is_empty());
    // Liberar espaço respeita a escolha e diz por quê, item a item.
    let rep = e.rel.release(&dir, Mode::Manual);
    assert_eq!(rep.released, 0);
    assert_eq!(rep.items.len(), 3);
    assert!(rep.items.iter().all(|i| i.skip == Some(Skip::Pinned)));
    assert_eq!(e.rel.preview(&dir), (0, 0));

    // Deixar só na nuvem: vale para tudo dentro; uma alteração pendente fica.
    e.rel.set_pin(&dir, Pin::CloudOnly).unwrap();
    e.db.conn()
        .execute("UPDATE local_state SET dirty = 1 WHERE item_id = ?1", [&c])
        .unwrap();
    assert_eq!(e.rel.preview(&dir), (2, 6));
    let rep = e.rel.release(&dir, Mode::Manual);
    assert_eq!((rep.released, rep.bytes), (2, 6));
    gone(&e, &a);
    gone(&e, &b);
    let skipped: Vec<_> = rep.skipped().collect();
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0].id, c);
    assert_eq!(
        skipped[0].reason.as_deref(),
        Some("tem alteração ainda não enviada")
    );
    let _ = (&e.client, &e.files);
}

/// Gravação e liberação ao mesmo tempo, muitas vezes: o que foi gravado nunca se perde.
#[test]
fn concurrent_writes_never_lose_data() {
    let mut id = String::new();
    let e = Arc::new(env(|d| id = d.add_file(FAKE_ROOT, "c.txt", b"v0")));
    for round in 0..40 {
        let it = e.db.item(&id).unwrap().unwrap();
        if !e.cache.is_local(&it) {
            open(&e, &id);
        }
        let payload = format!("versão {round}");
        let (e2, id2, p2) = (e.clone(), id.clone(), payload.clone());
        let w = std::thread::spawn(move || {
            e2.tree.open_write(&id2, true).unwrap();
            e2.tree.write(&id2, 0, p2.as_bytes()).unwrap();
            e2.tree.release_write(&id2).unwrap();
        });
        let _ = e.rel.release_one(&id, Mode::Manual);
        w.join().unwrap();
        // O que foi gravado está na máquina (ainda não enviado) ou já foi para a nuvem.
        let it = e.db.item(&id).unwrap().unwrap();
        assert!(e.cache.is_local(&it), "rodada {round}");
        assert_eq!(e.cache.read(&it, 0, 64).unwrap(), payload.as_bytes());
        drain(&e);
        sync_once(&e.db, &*e.client).unwrap();
        assert_eq!(e.d.content_of(&id).unwrap(), payload.as_bytes());
    }
}
