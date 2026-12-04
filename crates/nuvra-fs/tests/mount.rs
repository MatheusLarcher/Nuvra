//! Montagem FUSE real em diretório temporário, com o Drive simulado.

use nuvra_core::cache::Cache;
use nuvra_core::db::Db;
use nuvra_core::index::sync_once;
use nuvra_core::localtree::{LocalFiles, LocalTree};
use nuvra_core::model::Presence;
use nuvra_core::provider::CloudProvider;
use nuvra_core::sync::{Engine, EngineConfig};
use nuvra_core::trash::Disposal;
use nuvra_drive::drive::DriveClient;
use nuvra_drive::testing::{FAKE_ROOT, FakeDrive, StaticToken, md5_hex};
use nuvra_fs::{MountError, NuvraFs, is_nuvra_mount, mount};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Env {
    _t: tempfile::TempDir,
    d: Arc<FakeDrive>,
    db: Arc<Db>,
    cache: Arc<Cache>,
    tree: Arc<LocalTree>,
    engine: Engine,
    mnt: PathBuf,
}

fn content(n: usize, seed: u8) -> Vec<u8> {
    (0..n)
        .map(|i| (i as u32).wrapping_mul(2_654_435_761).to_le_bytes()[1] ^ seed)
        .collect()
}

fn env(build: impl FnOnce(&FakeDrive)) -> Env {
    let t = tempfile::tempdir().unwrap();
    let d = Arc::new(FakeDrive::new());
    d.set_page_size(1000);
    build(&d);
    let db = Arc::new(Db::open(&t.path().join("state.db")).unwrap());
    let client: Arc<dyn CloudProvider> = Arc::new(
        DriveClient::my_drive(d.transport(), Arc::new(StaticToken)).with_sleeper(Arc::new(|_| {})),
    );
    sync_once(&db, &*client).unwrap();
    let cache = Cache::new(t.path().join("cache"), db.clone(), client.clone()).unwrap();
    let mnt = t.path().join("Google Drive");
    let files = Arc::new(LocalFiles::default());
    let disposal = Disposal {
        trash_root: t.path().join("Trash"),
        recovery_dir: t.path().join("Recuperação"),
    };
    let tree = LocalTree::new(
        db.clone(),
        cache.clone(),
        files.clone(),
        disposal.clone(),
        mnt.clone(),
        0,
    );
    let engine = Engine::new(
        db.clone(),
        client,
        cache.clone(),
        files,
        disposal,
        EngineConfig {
            parallel: 4,
            kbps: 0,
            settle_ms: 0,
            trash_threshold: 50,
            machine: "PC-Teste".into(),
            mount: mnt.clone(),
            loose: Default::default(),
        },
    );
    engine.refill_ids().unwrap();
    Env {
        _t: t,
        d,
        db,
        cache,
        tree,
        engine,
        mnt,
    }
}

/// Este ambiente consegue montar FUSE? Sem permissão (ex.: processo com NoNewPrivs, onde o
/// fusermount3 setuid não funciona), o teste é pulado com aviso — a não ser que
/// `NUVRA_REQUIRE_FUSE=1`. Para rodar sem setuid: `unshare -Urm cargo test -p nuvra-fs`.
fn fuse_available() -> bool {
    static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OK.get_or_init(|| {
        let e = env(|_| {});
        let ok = mount(fs(&e), &e.mnt).is_ok();
        if !ok {
            assert!(
                std::env::var("NUVRA_REQUIRE_FUSE").as_deref() != Ok("1"),
                "FUSE indisponível e NUVRA_REQUIRE_FUSE=1"
            );
            eprintln!(
                "AVISO: montagem FUSE não permitida neste ambiente; testes de montagem PULADOS"
            );
        }
        ok
    })
}

macro_rules! require_fuse {
    () => {
        if !fuse_available() {
            return;
        }
    };
}

fn fs(e: &Env) -> NuvraFs {
    NuvraFs::new(e.tree.clone())
}

fn walk(p: &Path, out: &mut Vec<(PathBuf, std::fs::Metadata)>) {
    for e in std::fs::read_dir(p).unwrap() {
        let e = e.unwrap();
        let m = std::fs::metadata(e.path()).unwrap();
        out.push((e.path(), m.clone()));
        if m.is_dir() {
            walk(&e.path(), out);
        }
    }
}

fn wait_local(db: &Db, id: &str) {
    let t = Instant::now();
    while db.local_state(id).unwrap().map(|s| s.presence) != Some(Presence::Local) {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "download completo não terminou"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn browsing_1000_cloud_only_items_downloads_nothing() {
    require_fuse!();
    let e = env(|d| {
        for f in 0..10 {
            let folder = d.add_folder(FAKE_ROOT, &format!("Pasta {f:02}"));
            for i in 0..99 {
                d.add_file(
                    &folder,
                    &format!("foto {i:03}.jpg"),
                    &content(1000 + i, f as u8),
                );
            }
        }
    });
    assert_eq!(e.db.item_count().unwrap(), 1001);
    let _s = mount(fs(&e), &e.mnt).unwrap();
    let mut all = Vec::new();
    walk(&e.mnt, &mut all);
    assert_eq!(all.len(), 1000);
    let f = all
        .iter()
        .find(|(p, _)| p.ends_with("Pasta 03/foto 007.jpg"))
        .unwrap();
    use std::os::unix::fs::MetadataExt;
    assert_eq!(f.1.len(), 1007, "tamanho real sem baixar");
    assert_eq!(f.1.blocks(), 0, "só na nuvem não ocupa disco");
    assert!(f.1.mtime() > 1_796_000_000);
    assert_eq!(
        (e.d.content_requests(), e.d.content_bytes()),
        (0, 0),
        "navegar baixou conteúdo"
    );
}

#[test]
fn opening_downloads_correct_bytes_and_cache_serves_offline() {
    require_fuse!();
    let big = content(10 * 1024 * 1024 + 123, 7); // 3 partes
    let small = content(5000, 9);
    let mut ids = (String::new(), String::new(), String::new());
    let e = env(|d| {
        ids.0 = d.add_file(FAKE_ROOT, "video.mp4", &big);
        ids.1 = d.add_file(FAKE_ROOT, "nunca aberto.pdf", &small);
        ids.2 = d.add_doc(FAKE_ROOT, "Planilha de custos");
    });
    let _s = mount(fs(&e), &e.mnt).unwrap();
    // Leitura parcial no meio do arquivo: chega antes do download completo.
    let mut f = std::fs::File::open(e.mnt.join("video.mp4")).unwrap();
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).unwrap();
    assert_eq!(md5_hex(&buf), md5_hex(&big));
    assert_eq!(buf, big);
    wait_local(&e.db, &ids.0);
    let s = e.db.local_state(&ids.0).unwrap().unwrap();
    assert_eq!(s.confirmed_md5.as_deref(), Some(md5_hex(&big).as_str()));
    assert!(s.last_access_ms.is_some());
    assert_eq!(
        s.pin,
        nuvra_core::model::Pin::None,
        "baixado ao abrir não é fixado"
    );

    // Sem rede: o baixado abre; o só na nuvem falha com erro claro (sem arquivo vazio).
    e.d.set_offline(true);
    let requests = e.d.content_requests();
    assert_eq!(std::fs::read(e.mnt.join("video.mp4")).unwrap(), big);
    assert_eq!(e.d.content_requests(), requests);
    let err = std::fs::read(e.mnt.join("nunca aberto.pdf")).unwrap_err();
    assert_eq!(err.raw_os_error(), Some(libc::ENETUNREACH), "{err}");
    e.d.set_offline(false);

    // Documento do Google: atalho que abre no navegador, sem conteúdo baixado.
    let desk = std::fs::read_to_string(e.mnt.join("Planilha de custos.desktop")).unwrap();
    assert!(desk.contains("Type=Link"));
    assert!(desk.contains(&format!("URL=https://drive.google.com/open?id={}", ids.2)));
    assert!(!desk.contains("Exec="));
}

#[test]
fn thumbnailers_and_indexers_get_no_cloud_content() {
    require_fuse!();
    let pic = content(70_000, 3);
    let mut id = String::new();
    let e = env(|d| id = d.add_file(FAKE_ROOT, "foto.jpg", &pic));
    let _s = mount(fs(&e).with_reader_policy(|_| true), &e.mnt).unwrap();
    let err = std::fs::read(e.mnt.join("foto.jpg")).unwrap_err();
    assert_eq!(err.raw_os_error(), Some(libc::EACCES));
    assert_eq!(e.d.content_requests(), 0);
    // Depois de baixado (por quem abriu de verdade), a miniatura funciona normal.
    e.cache
        .download_all(&e.db.item(&id).unwrap().unwrap())
        .unwrap();
    assert_eq!(std::fs::read(e.mnt.join("foto.jpg")).unwrap(), pic);
}

#[test]
fn process_detection_matches_thumbnail_workers() {
    // O próprio processo de teste não é miniaturizador.
    assert!(!nuvra_fs::is_background_reader(std::process::id()));
}

/// Roda a fila até esvaziar (ou desistir).
fn drain(e: &Env) {
    for _ in 0..50 {
        // Sem esperar backoff nem o agrupamento de 3 s da lixeira.
        e.db.conn()
            .execute(
                "UPDATE ops SET next_try_ms = 0, created_ms = created_ms - 60000",
                [],
            )
            .unwrap();
        e.engine.run_once().unwrap();
        let c = e.db.conn();
        let n = nuvra_core::ops::count(&c, None, None).unwrap();
        drop(c);
        if n == 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    panic!(
        "fila não esvaziou: {:?}",
        nuvra_core::ops::list(&e.db.conn(), None, 50).unwrap()
    );
}

#[test]
fn writing_through_the_mount_uploads_moves_and_trashes() {
    require_fuse!();
    let mut id = String::new();
    let e = env(|d| id = d.add_file(FAKE_ROOT, "a.txt", b"original"));
    let _s = mount(fs(&e), &e.mnt).unwrap();
    // Arquivo novo: grava, fecha, sobe com o ID reservado.
    let novo = content(9_000_000, 4);
    std::fs::write(e.mnt.join("novo.bin"), &novo).unwrap();
    assert_eq!(
        std::fs::metadata(e.mnt.join("novo.bin")).unwrap().len(),
        9_000_000
    );
    std::fs::create_dir(e.mnt.join("Pasta nova")).unwrap();
    std::fs::write(e.mnt.join("Pasta nova/dentro.txt"), b"oi").unwrap();
    // Editar o existente (abre, baixa e grava por cima).
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(e.mnt.join("a.txt"))
        .unwrap();
    f.write_all(b" + editado").unwrap();
    drop(f);
    assert_eq!(
        std::fs::read(e.mnt.join("a.txt")).unwrap(),
        b"original + editado"
    );
    // Temporário de programa: fica só na máquina.
    std::fs::write(e.mnt.join("baixando.crdownload"), b"meio").unwrap();
    // Atalho simbólico: recusado.
    let r = std::os::unix::fs::symlink("/etc/passwd", e.mnt.join("link"));
    assert_eq!(r.unwrap_err().raw_os_error(), Some(libc::EPERM));
    drain(&e);
    let up = e.d.find(FAKE_ROOT, "novo.bin");
    assert_eq!(up.len(), 1);
    assert_eq!(up[0].content.as_deref(), Some(&novo[..]));
    assert_eq!(e.d.content_of(&id).unwrap(), b"original + editado");
    let pasta = e.d.find(FAKE_ROOT, "Pasta nova");
    assert_eq!(pasta.len(), 1);
    assert_eq!(
        e.d.find(&pasta[0].id, "dentro.txt")[0].content.as_deref(),
        Some(&b"oi"[..])
    );
    assert!(e.d.find(FAKE_ROOT, "baixando.crdownload").is_empty());
    let s = e.db.local_state(&up[0].id).unwrap().unwrap();
    assert!(!s.dirty && s.created_locally, "enviado continua na máquina");
    assert_eq!(s.confirmed_md5.as_deref(), Some(md5_hex(&novo).as_str()));

    // Renomear e mover: só metadados, sem reenviar conteúdo.
    let bytes_before = e.d.upload_bytes();
    std::fs::rename(
        e.mnt.join("novo.bin"),
        e.mnt.join("Pasta nova/renomeado.bin"),
    )
    .unwrap();
    drain(&e);
    let f = e.d.file(&up[0].id).unwrap();
    assert_eq!(
        (f.name.as_str(), f.parents[0].as_str()),
        ("renomeado.bin", pasta[0].id.as_str())
    );
    assert_eq!(
        e.d.upload_bytes(),
        bytes_before,
        "mover não reenvia conteúdo"
    );

    // Apagar: vai para a lixeira do Drive (recuperável), nunca exclusão definitiva.
    std::fs::remove_file(e.mnt.join("a.txt")).unwrap();
    assert!(!e.mnt.join("a.txt").exists());
    drain(&e);
    assert!(e.d.file(&id).unwrap().trashed);
    assert_eq!(e.d.deletes_received(), 0);
    // A cópia local limpa foi para a lixeira do computador.
    assert!(e._t.path().join("Trash/files/a.txt").exists());
}

#[test]
fn never_mounts_over_existing_files() {
    let e = env(|d| {
        d.add_file(FAKE_ROOT, "x", b"x");
    });
    std::fs::create_dir_all(&e.mnt).unwrap();
    let mut f = std::fs::File::create(e.mnt.join("meu arquivo.txt")).unwrap();
    f.write_all(b"importante").unwrap();
    drop(f);
    match mount(fs(&e), &e.mnt) {
        Err(MountError::NotEmpty(p)) => assert_eq!(p, e.mnt),
        Err(other) => panic!("erro inesperado: {other}"),
        Ok(_) => panic!("montou por cima de arquivos"),
    }
    assert_eq!(
        std::fs::read(e.mnt.join("meu arquivo.txt")).unwrap(),
        b"importante"
    );
}

#[test]
fn unmount_remount_and_stale_mount_recovery() {
    require_fuse!();
    let data = content(300_000, 5);
    let mut id = String::new();
    let e = env(|d| id = d.add_file(FAKE_ROOT, "doc.bin", &data));
    let s = mount(fs(&e), &e.mnt).unwrap();
    assert!(is_nuvra_mount(&e.mnt));
    assert_eq!(std::fs::read(e.mnt.join("doc.bin")).unwrap(), data);
    wait_local(&e.db, &id);
    drop(s);
    // Desmontado: pasta vazia; o cache continua guardado fora dela.
    assert!(!is_nuvra_mount(&e.mnt));
    assert_eq!(std::fs::read_dir(&e.mnt).unwrap().count(), 0);
    assert!(e.cache.path(&id).unwrap().exists());

    let before = e.d.content_requests();
    let s = mount(fs(&e), &e.mnt).unwrap();
    assert_eq!(std::fs::read(e.mnt.join("doc.bin")).unwrap(), data);
    assert_eq!(e.d.content_requests(), before, "remontar não baixa de novo");

    // Montagem velha (processo anterior caiu): é desfeita, não bloqueia nem esconde nada.
    std::mem::forget(s);
    assert!(is_nuvra_mount(&e.mnt));
    let _s2 = mount(fs(&e), &e.mnt).unwrap();
    assert_eq!(std::fs::read(e.mnt.join("doc.bin")).unwrap(), data);
}
