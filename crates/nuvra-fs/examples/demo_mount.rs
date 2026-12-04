//! Demonstração local (sem conta): monta um Drive simulado com 1.000 arquivos só na nuvem
//! e registra quantos pedidos de conteúdo o "servidor" recebeu. Serve para provar no
//! Dolphin que navegar e gerar miniaturas não baixa nada.
//!
//! `cargo run -p nuvra-fs --example demo_mount -- <pasta-de-trabalho>`

use nuvra_core::cache::Cache;
use nuvra_core::db::Db;
use nuvra_core::provider::CloudProvider;
use nuvra_drive::drive::DriveClient;
use nuvra_drive::testing::{FAKE_ROOT, FakeDrive, StaticToken};
use std::sync::Arc;

fn main() {
    let work = std::path::PathBuf::from(std::env::args().nth(1).expect("pasta de trabalho"));
    std::fs::create_dir_all(&work).unwrap();
    let d = Arc::new(FakeDrive::new());
    d.set_page_size(1000);
    let fotos = d.add_folder(FAKE_ROOT, "Fotos");
    let videos = d.add_folder(FAKE_ROOT, "Vídeos");
    for i in 0..900 {
        d.add_file(&fotos, &format!("IMG_{i:04}.jpg"), &vec![0xFF; 50_000 + i]);
    }
    for i in 0..97 {
        d.add_file(&videos, &format!("clipe {i:02}.mp4"), &vec![0; 2_000_000]);
    }
    d.add_doc(FAKE_ROOT, "Planilha de custos");
    let db = Arc::new(Db::open(&work.join("state.db")).unwrap());
    let client: Arc<dyn CloudProvider> = Arc::new(
        DriveClient::my_drive(d.transport(), Arc::new(StaticToken)).with_sleeper(Arc::new(|_| {})),
    );
    nuvra_core::index::sync_once(&db, &*client).unwrap();
    let cache = Cache::new(work.join("cache"), db.clone(), client).unwrap();
    let mnt = work.join("Google Drive");
    let tree = nuvra_core::localtree::LocalTree::new(
        db,
        cache,
        Default::default(),
        nuvra_core::trash::Disposal {
            trash_root: work.join("Trash"),
            recovery_dir: work.join("Recuperação"),
        },
        mnt.clone(),
        2_000,
    );
    let _s = nuvra_fs::mount(nuvra_fs::NuvraFs::new(tree), &mnt).unwrap();
    println!("MONTADO {}", mnt.display());
    loop {
        std::fs::write(
            work.join("contadores.txt"),
            format!(
                "pedidos_de_conteudo={} bytes_baixados={}\n",
                d.content_requests(),
                d.content_bytes()
            ),
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}
