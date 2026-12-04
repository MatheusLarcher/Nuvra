use super::*;
use nuvra_drive::testing::{FAKE_ROOT, FakeDrive, StaticToken};

fn device(drive: &FakeDrive, root: &str, dir: &Path, name: &'static str) -> Device {
    let db = Arc::new(Db::open(&dir.join("state.db")).unwrap());
    db.meta_set("account_state", "connected").unwrap();
    let client = Arc::new(
        DriveClient::test_folder(drive.transport(), Arc::new(StaticToken), root)
            .with_sleeper(Arc::new(|_| {})),
    );
    let gate = crate::workers::release_gate(db.clone());
    Device::open(db, client, dir, name, gate).unwrap()
}

#[test]
fn login_dispatch_never_enters_cloud_or_service_path() {
    let args = ["login".to_string()];
    let called = std::cell::Cell::new(false);
    dispatch(
        &args,
        || {
            called.set(true);
            Ok(())
        },
        || panic!("login entrou no caminho Drive"),
    )
    .unwrap();
    assert!(called.get());
    let denied = dispatch(
        &args,
        || Err("login recusado".into()),
        || panic!("falha de login iniciou Drive"),
    );
    assert_eq!(denied.unwrap_err(), "login recusado");
}

#[test]
fn guard_rejects_outside_and_remote_deletion() {
    let drive = FakeDrive::new();
    let root = drive.add_folder(FAKE_ROOT, "Nuvra-Teste");
    let outside = drive.add_file(FAKE_ROOT, "outside.txt", b"untouched");
    let dir = tempfile::tempdir().unwrap();
    let a = device(&drive, &root, dir.path(), "A");
    assert!(a.client.download(&outside, 0, 9).is_err());
    assert!(a.client.trash(&outside).is_err());
    assert!(a.client.trash(&root).is_err());
    assert_eq!(drive.deletes_received(), 0);
    assert_eq!(drive.content_of(&outside).unwrap(), b"untouched");
}

fn put(a: &Device) -> String {
    let it = a.tree.create_file(&a.root, "pending.txt").unwrap();
    a.tree.write(&it.id, 0, b"local bytes").unwrap();
    a.tree.release_write(&it.id).unwrap();
    it.id
}

#[test]
fn drain_preserves_retry_deadline_and_local_data() {
    let drive = FakeDrive::new();
    let root = drive.add_folder(FAKE_ROOT, "Nuvra-Teste");
    let dir = tempfile::tempdir().unwrap();
    let a = device(&drive, &root, dir.path(), "A");
    let id = put(&a);
    let deadline = nuvra_core::now_ms() + 60_000;
    a.db.conn()
        .execute("UPDATE ops SET next_try_ms = ?1", [deadline])
        .unwrap();
    assert!(a.drain().is_err());
    let op = ops::list(&a.db.conn(), None, 1).unwrap().remove(0);
    assert_eq!(op.next_try_ms, deadline);
    assert_eq!(op.attempts, 0);
    assert_eq!(drive.uploads_completed(), 0);
    assert!(a.db.local_state(&id).unwrap().unwrap().dirty);
    assert!(a.cache.path(&id).unwrap().exists());
}

#[test]
fn scenario_refuses_previous_pending_work_before_creating_another_file() {
    let drive = FakeDrive::new();
    let root = drive.add_folder(FAKE_ROOT, "Nuvra-Teste");
    let ta = tempfile::tempdir().unwrap();
    let tb = tempfile::tempdir().unwrap();
    let a = device(&drive, &root, ta.path(), "A");
    let b = device(&drive, &root, tb.path(), "B");
    put(&a);
    assert!(cenario(&a, &b).is_err());
    assert_eq!(drive.uploads_completed(), 0);
    assert_eq!(ops::count(&a.db.conn(), None, None).unwrap(), 1);
}

#[test]
fn paused_release_keeps_local_copy() {
    let drive = FakeDrive::new();
    let root = drive.add_folder(FAKE_ROOT, "Nuvra-Teste");
    let dir = tempfile::tempdir().unwrap();
    let a = device(&drive, &root, dir.path(), "A");
    let id = put(&a);
    a.drain().unwrap();
    a.db.meta_set(
        "paused_until_ms",
        &(nuvra_core::now_ms() + 60_000).to_string(),
    )
    .unwrap();
    assert!(a.releaser.release_one(&id, Mode::Manual).is_err());
    assert!(a.cache.path(&id).unwrap().exists());
}

#[test]
fn disconnected_and_offline_release_keep_local_copy() {
    let drive = FakeDrive::new();
    let root = drive.add_folder(FAKE_ROOT, "Nuvra-Teste");
    let dir = tempfile::tempdir().unwrap();
    let a = device(&drive, &root, dir.path(), "A");
    let id = put(&a);
    a.drain().unwrap();
    a.db.meta_set("account_state", "disconnected").unwrap();
    assert!(a.releaser.release_one(&id, Mode::Manual).is_err());
    assert!(a.cache.path(&id).unwrap().exists());
    a.db.meta_set("account_state", "connected").unwrap();
    drive.set_offline(true);
    assert!(a.releaser.release_one(&id, Mode::Manual).is_err());
    assert!(a.cache.path(&id).unwrap().exists());
}

#[test]
fn open_writer_is_reported_without_retries() {
    let drive = FakeDrive::new();
    let root = drive.add_folder(FAKE_ROOT, "Nuvra-Teste");
    let dir = tempfile::tempdir().unwrap();
    let a = device(&drive, &root, dir.path(), "A");
    let it = a.tree.create_file(&a.root, "open.txt").unwrap();
    a.tree.write(&it.id, 0, b"unsent").unwrap();
    let failure = a.drain().unwrap_err();
    assert!(failure.contains("escritores=1"), "{failure}");
    assert_eq!(ops::list(&a.db.conn(), None, 1).unwrap()[0].attempts, 0);
    assert_eq!(drive.uploads_completed(), 0);
    a.tree.release_write(&it.id).unwrap();
}

#[test]
fn offline_upload_is_postponed_without_forcing_a_retry() {
    let drive = FakeDrive::new();
    let root = drive.add_folder(FAKE_ROOT, "Nuvra-Teste");
    let dir = tempfile::tempdir().unwrap();
    let a = device(&drive, &root, dir.path(), "A");
    let id = put(&a);
    drive.set_offline(true);
    assert!(a.drain().is_err());
    let op = ops::list(&a.db.conn(), None, 1).unwrap().remove(0);
    assert_eq!(op.attempts, 0);
    assert!(op.next_try_ms > nuvra_core::now_ms());
    assert!(a.db.local_state(&id).unwrap().unwrap().dirty);
    assert_eq!(drive.uploads_completed(), 0);
}

#[test]
fn drain_refuses_old_metadata_operations_before_any_remote_write() {
    let drive = FakeDrive::new();
    let root = drive.add_folder(FAKE_ROOT, "Nuvra-Teste");
    let dir = tempfile::tempdir().unwrap();
    let a = device(&drive, &root, dir.path(), "A");
    let id = put(&a);
    ops::enqueue(&a.db.conn(), OpKind::Trash, &root, None, 0).unwrap();
    assert!(a.drain().is_err());
    assert_eq!(drive.uploads_completed(), 0);
    assert!(a.db.local_state(&id).unwrap().unwrap().dirty);
    assert!(!drive.file(&root).unwrap().trashed);
}

#[test]
fn wrong_root_is_rejected_without_touching_provider() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("state.db")).unwrap();
    db.meta_set("root_id", "old-root").unwrap();
    assert!(check_root(&db, "different-root").is_err());
    assert!(check_root(&db, "old-root").is_ok());
}

#[test]
fn fresh_harness_db_is_connected_only_after_real_token_check() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::open(&dir.path().join("state.db")).unwrap();
    // Renovação recusada: nada é gravado e o cenário não começa.
    assert!(confirm_account(&db, AccountState::None, || Err("recusado".into())).is_err());
    assert_eq!(db.meta_get("account_state").unwrap(), None);
    // Desconectada antes: nem chega a tentar, exige novo login.
    let mut called = false;
    assert!(
        confirm_account(&db, AccountState::Disconnected, || {
            called = true;
            Ok(())
        })
        .is_err()
    );
    assert!(!called);
    // Renovação aceita: só então grava "conectada".
    confirm_account(&db, AccountState::None, || Ok(())).unwrap();
    assert_eq!(
        db.meta_get("account_state").unwrap().as_deref(),
        Some("connected")
    );
}

#[test]
fn scenario_with_guarded_fake_drive() {
    let drive = FakeDrive::new();
    let root = drive.add_folder(FAKE_ROOT, "Nuvra-Teste");
    let outside = drive.add_file(FAKE_ROOT, "outside.txt", b"untouched");
    let ta = tempfile::tempdir().unwrap();
    let tb = tempfile::tempdir().unwrap();
    let a = device(&drive, &root, ta.path(), "Nuvra-Teste-A");
    let b = device(&drive, &root, tb.path(), "Nuvra-Teste-B");
    let result = cenario(&a, &b);
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(drive.content_of(&outside).unwrap(), b"untouched");
    assert_eq!(drive.children(&root).len(), 2);
    assert_eq!(drive.uploads_completed(), 4);
    assert_eq!(drive.deletes_received(), 0);
    assert!(a.db.item(&outside).unwrap().is_none());
    assert!(b.db.item(&outside).unwrap().is_none());
}
