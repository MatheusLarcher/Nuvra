//! Índice da nuvem contra o Drive simulado (mesma API REST). Nenhum conteúdo é baixado.

use nuvra_core::db::{Db, NewItem};
use nuvra_core::index::{local_path, sync_once};
use nuvra_core::model::{DeleteState, ItemKind, LocalState, Pin, Presence};
use nuvra_core::provider::{ChangesPage, CloudProvider, ListPage, ProviderError, Quota};
use nuvra_drive::drive::DriveClient;
use nuvra_drive::testing::{FAKE_ROOT, FakeDrive, StaticToken};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

fn client(d: &FakeDrive) -> DriveClient {
    DriveClient::my_drive(d.transport(), Arc::new(StaticToken)).with_sleeper(Arc::new(|_| {}))
}

fn db(t: &tempfile::TempDir) -> Db {
    Db::open(&t.path().join("state.db")).unwrap()
}

fn names(db: &Db, parent: &str) -> Vec<String> {
    let mut v: Vec<String> = db
        .children(parent)
        .unwrap()
        .into_iter()
        .map(|i| i.local_name)
        .collect();
    v.sort();
    v
}

#[test]
fn paginated_listing_without_content_and_offline_reopen() {
    let d = FakeDrive::new();
    d.set_page_size(3);
    let mut ids = Vec::new();
    for f in 0..4 {
        let folder = d.add_folder(FAKE_ROOT, &format!("Pasta {f}"));
        for i in 0..5 {
            ids.push(d.add_file(&folder, &format!("arquivo {i}.bin"), &vec![b'x'; 1000 + i]));
        }
    }
    let t = tempfile::tempdir().unwrap();
    {
        let db = db(&t);
        let r = sync_once(&db, &client(&d)).unwrap();
        assert!(r.full_listing);
        assert_eq!(r.listed, 25); // raiz + 4 pastas + 20 arquivos
        assert_eq!(d.content_requests(), 0, "listar não baixa conteúdo");
    }
    // Sem rede: o índice reabre e mostra tudo.
    d.set_offline(true);
    let db = db(&t);
    assert_eq!(db.item_count().unwrap(), 25);
    let pasta = db.lookup(FAKE_ROOT, "Pasta 2").unwrap().unwrap();
    assert_eq!(db.children(&pasta.id).unwrap().len(), 5);
    let f = db.lookup(&pasta.id, "arquivo 3.bin").unwrap().unwrap();
    assert_eq!((f.size, f.kind), (1003, ItemKind::File));
    assert!(f.md5.is_some() && f.mtime_ms > 0);
    assert_eq!(
        local_path(&db, &f.id).unwrap().unwrap(),
        vec!["Pasta 2", "arquivo 3.bin"]
    );
    assert!(sync_once(&db, &client(&d)).is_err());
    assert_eq!(
        db.item_count().unwrap(),
        25,
        "erro de rede não esvazia o índice"
    );
}

#[test]
fn changes_rename_move_trash_docs_and_names() {
    let d = FakeDrive::new();
    let a = d.add_folder(FAKE_ROOT, "A");
    let f1 = d.add_file(&a, "rel.pdf", b"um");
    let t = tempfile::tempdir().unwrap();
    let db = db(&t);
    let c = client(&d);
    sync_once(&db, &c).unwrap();

    let f2 = d.add_file(&a, "rel.pdf", b"dois"); // nome repetido na mesma pasta
    let slash = d.add_file(FAKE_ROOT, "2026/12 notas.txt", b"x");
    let doc = d.add_doc(FAKE_ROOT, "Planilha de custos");
    let sc = d.add_shortcut(FAKE_ROOT, "Atalho", &f1);
    let b = d.add_folder(FAKE_ROOT, "B");
    d.move_to(&f1, &b);
    d.rename(&f1, "relatorio.pdf");
    let r = sync_once(&db, &c).unwrap();
    assert!(!r.full_listing && r.changes > 0);
    assert_eq!(names(&db, &a), vec!["rel.pdf"]);
    assert_eq!(db.item(&f2).unwrap().unwrap().local_name, "rel.pdf");
    assert_eq!(names(&db, &b), vec!["relatorio.pdf"]);
    assert_eq!(
        db.item(&slash).unwrap().unwrap().local_name,
        "2026∕12 notas.txt"
    );
    let di = db.item(&doc).unwrap().unwrap();
    assert_eq!(
        (di.kind, di.local_name.as_str(), di.link_target.as_deref()),
        (
            ItemKind::Link,
            "Planilha de custos.desktop",
            Some(doc.as_str())
        )
    );
    assert_eq!(
        db.item(&sc).unwrap().unwrap().link_target.as_deref(),
        Some(f1.as_str())
    );

    // Dois com o mesmo nome: o segundo ganha sufixo estável, nada muda na nuvem.
    let f3 = d.add_file(&a, "rel.pdf", b"tres");
    sync_once(&db, &c).unwrap();
    assert_eq!(db.item(&f3).unwrap().unwrap().local_name, "rel (2).pdf");
    sync_once(&db, &c).unwrap();
    assert_eq!(db.item(&f3).unwrap().unwrap().local_name, "rel (2).pdf");

    // Lixeira some da pasta.
    d.trash(&f2);
    sync_once(&db, &c).unwrap();
    assert!(db.item(&f2).unwrap().is_none());
    assert_eq!(names(&db, &a), vec!["rel (2).pdf"]);

    // Pasta de fora entrando já com conteúdo: o conteúdo aparece.
    let sub = d.add_folder(FAKE_ROOT, "temporaria");
    let inner = d.add_file(&sub, "dentro.txt", b"i");
    sync_once(&db, &c).unwrap();
    assert!(db.item(&inner).unwrap().is_some());
    assert_eq!(d.content_requests(), 0);
}

#[test]
fn change_during_listing_is_not_lost() {
    // Provedor que cria um arquivo na nuvem entre páginas da carga completa.
    struct Racy<'a> {
        inner: DriveClient,
        d: &'a FakeDrive,
        pages: AtomicUsize,
        created: std::sync::Mutex<Option<String>>,
    }
    impl CloudProvider for Racy<'_> {
        fn root(&self) -> Result<NewItem, ProviderError> {
            self.inner.root()
        }
        fn start_cursor(&self) -> Result<String, ProviderError> {
            self.inner.start_cursor()
        }
        fn list_page(&self, t: Option<&str>) -> Result<ListPage, ProviderError> {
            if self.pages.fetch_add(1, Ordering::SeqCst) == 1 {
                *self.created.lock().unwrap() =
                    Some(self.d.add_file(FAKE_ROOT, "zz-novo.txt", b"n"));
            }
            self.inner.list_page(t)
        }
        fn list_subtree(&self, f: &str) -> Result<Vec<NewItem>, ProviderError> {
            self.inner.list_subtree(f)
        }
        fn changes(&self, p: &str) -> Result<ChangesPage, ProviderError> {
            self.inner.changes(p)
        }
        fn download(&self, id: &str, a: u64, b: u64) -> Result<Vec<u8>, ProviderError> {
            self.inner.download(id, a, b)
        }
        fn quota(&self) -> Result<Quota, ProviderError> {
            self.inner.quota()
        }
    }
    let d = FakeDrive::new();
    d.set_page_size(2);
    for i in 0..6 {
        d.add_file(FAKE_ROOT, &format!("a{i}"), b"x");
    }
    let t = tempfile::tempdir().unwrap();
    let db = db(&t);
    let p = Racy {
        inner: client(&d),
        d: &d,
        pages: AtomicUsize::new(0),
        created: Default::default(),
    };
    sync_once(&db, &p).unwrap();
    let id = p.created.lock().unwrap().clone().unwrap();
    assert!(
        db.item(&id).unwrap().is_some(),
        "mudança feita durante a listagem entrou pelo cursor"
    );
}

#[test]
fn listing_resumes_after_failure_without_wiping_index() {
    let d = FakeDrive::new();
    d.set_page_size(2);
    for i in 0..9 {
        d.add_file(FAKE_ROOT, &format!("f{i}"), b"x");
    }
    let t = tempfile::tempdir().unwrap();
    let db = db(&t);
    let c = client(&d);
    sync_once(&db, &c).unwrap();
    assert_eq!(db.item_count().unwrap(), 10);

    // Cursor expira: nova carga completa. Cai no meio (servidor fora do ar).
    d.expire_cursors();
    // Deixa passar o cursor (404) e a 1ª página, e derruba a rede na 2ª.
    struct Flaky<'a> {
        inner: &'a DriveClient,
        d: &'a FakeDrive,
        n: AtomicUsize,
    }
    impl CloudProvider for Flaky<'_> {
        fn root(&self) -> Result<NewItem, ProviderError> {
            self.inner.root()
        }
        fn start_cursor(&self) -> Result<String, ProviderError> {
            self.inner.start_cursor()
        }
        fn list_page(&self, t: Option<&str>) -> Result<ListPage, ProviderError> {
            if self.n.fetch_add(1, Ordering::SeqCst) == 1 {
                self.d.set_offline(true);
            }
            self.inner.list_page(t)
        }
        fn list_subtree(&self, f: &str) -> Result<Vec<NewItem>, ProviderError> {
            self.inner.list_subtree(f)
        }
        fn changes(&self, p: &str) -> Result<ChangesPage, ProviderError> {
            self.inner.changes(p)
        }
        fn download(&self, id: &str, a: u64, b: u64) -> Result<Vec<u8>, ProviderError> {
            self.inner.download(id, a, b)
        }
        fn quota(&self) -> Result<Quota, ProviderError> {
            self.inner.quota()
        }
    }
    let f = Flaky {
        inner: &c,
        d: &d,
        n: AtomicUsize::new(0),
    };
    assert_eq!(
        sync_once(&db, &f).unwrap_err().to_string(),
        ProviderError::Offline.to_string()
    );
    assert_eq!(
        db.item_count().unwrap(),
        10,
        "carga interrompida não apaga o índice"
    );
    assert_eq!(
        db.meta_get("index_state").unwrap().as_deref(),
        Some("listing")
    );
    let page_saved = db.meta_get("listing_page").unwrap();
    assert!(
        page_saved.is_some_and(|p| !p.is_empty()),
        "página retomável gravada"
    );

    // Reinício: abre de novo e retoma da página salva.
    d.set_offline(false);
    drop(db);
    let db = Db::open(&t.path().join("state.db")).unwrap();
    let first_page_requests = |reqs: &[nuvra_drive::transport::HttpRequest]| {
        reqs.iter()
            .filter(|r| r.url.contains("/files?") && !r.url.contains("pageToken"))
            .count()
    };
    let n0 = first_page_requests(&d.requests_to_server());
    sync_once(&db, &c).unwrap();
    assert_eq!(
        first_page_requests(&d.requests_to_server()),
        n0,
        "não recomeçou da primeira página"
    );
    assert_eq!(db.item_count().unwrap(), 10);
    assert_eq!(
        db.meta_get("index_state").unwrap().as_deref(),
        Some("ready")
    );
}

#[test]
fn rate_limits_and_server_errors_retry_then_fail_safely() {
    let d = FakeDrive::new();
    d.add_file(FAKE_ROOT, "a", b"x");
    let t = tempfile::tempdir().unwrap();
    let db = db(&t);
    let waits = Arc::new(std::sync::Mutex::new(Vec::new()));
    let w = waits.clone();
    let c = DriveClient::my_drive(d.transport(), Arc::new(StaticToken))
        .with_sleeper(Arc::new(move |dur| w.lock().unwrap().push(dur)));
    d.fail_next(&[429, 503, 403]);
    sync_once(&db, &c).unwrap();
    assert_eq!(db.item_count().unwrap(), 2);
    let w = waits.lock().unwrap().clone();
    assert_eq!(w.len(), 3);
    assert!(w[0] >= std::time::Duration::from_secs(1) && w[1] >= std::time::Duration::from_secs(2));
    assert!(w.iter().all(|d| *d <= std::time::Duration::from_secs(64)));

    // Limite persistente: desiste sem tocar no índice.
    d.add_file(FAKE_ROOT, "b", b"y");
    d.fail_next(&[429; 10]);
    assert!(matches!(
        sync_once(&db, &c),
        Err(nuvra_core::index::IndexError::Provider(
            ProviderError::RateLimited
        ))
    ));
    assert_eq!(db.item_count().unwrap(), 2);
    d.fail_next(&[]);
    sync_once(&db, &c).unwrap();
    assert_eq!(db.item_count().unwrap(), 3);
}

#[test]
fn remote_removal_preserves_local_state() {
    let d = FakeDrive::new();
    let folder = d.add_folder(FAKE_ROOT, "Trabalho");
    let kept = d.add_file(&folder, "manter.txt", b"k");
    let plain = d.add_file(&folder, "comum.txt", b"c");
    let t = tempfile::tempdir().unwrap();
    let db = db(&t);
    let c = client(&d);
    sync_once(&db, &c).unwrap();
    let mut s = LocalState::new(&kept);
    s.pin = Pin::Keep;
    s.presence = Presence::Local;
    db.put_local_state(&s).unwrap();

    d.trash(&folder);
    d.trash(&kept);
    d.trash(&plain);
    sync_once(&db, &c).unwrap();
    // Oculto da pasta, mas o estado local continua guardado.
    assert!(db.children(FAKE_ROOT).unwrap().is_empty());
    let ks = db.local_state(&kept).unwrap().unwrap();
    assert_eq!(
        (ks.delete_state, ks.pin, ks.presence),
        (DeleteState::RemoteGone, Pin::Keep, Presence::Local)
    );
    assert!(db.item(&kept).unwrap().is_some());
    assert!(db.item(&plain).unwrap().is_none());
}

#[test]
fn test_folder_mode_sees_only_its_subtree() {
    let d = FakeDrive::new();
    let test_root = d.add_folder(FAKE_ROOT, "Nuvra-Teste");
    let inside = d.add_file(&test_root, "dentro.txt", b"i");
    let personal = d.add_file(FAKE_ROOT, "pessoal.txt", b"p");
    let sub = d.add_folder(&test_root, "sub");
    let deep = d.add_file(&sub, "fundo.txt", b"f");
    let t = tempfile::tempdir().unwrap();
    let db = db(&t);
    let c = DriveClient::test_folder(d.transport(), Arc::new(StaticToken), &test_root)
        .with_sleeper(Arc::new(|_| {}));
    sync_once(&db, &c).unwrap();
    assert_eq!(
        db.meta_get("root_id").unwrap().as_deref(),
        Some(test_root.as_str())
    );
    assert!(db.item(&inside).unwrap().is_some() && db.item(&deep).unwrap().is_some());
    assert!(db.item(&personal).unwrap().is_none());
    // Mudança fora não entra; dentro entra.
    let p2 = d.add_file(FAKE_ROOT, "outro pessoal.txt", b"p");
    let i2 = d.add_file(&sub, "novo.txt", b"n");
    sync_once(&db, &c).unwrap();
    assert!(db.item(&p2).unwrap().is_none());
    assert!(db.item(&i2).unwrap().is_some());
    assert_eq!(d.content_requests(), 0);
    // Nenhum pedido de escrita ou exclusão chegou ao servidor.
    assert!(
        d.requests_to_server()
            .iter()
            .all(|r| r.method == nuvra_drive::transport::Method::Get)
    );
}

#[test]
fn bootstrap_creates_only_the_test_folder_and_reuses_it() {
    let d = FakeDrive::new();
    d.add_file(FAKE_ROOT, "pessoal.txt", b"p");
    let id = DriveClient::bootstrap_test_folder(d.transport(), Arc::new(StaticToken)).unwrap();
    let again = DriveClient::bootstrap_test_folder(d.transport(), Arc::new(StaticToken)).unwrap();
    assert_eq!(id, again);
    let writes: Vec<_> = d
        .requests_to_server()
        .into_iter()
        .filter(|r| r.method != nuvra_drive::transport::Method::Get)
        .collect();
    assert_eq!(writes.len(), 1, "uma única criação de pasta");
}
