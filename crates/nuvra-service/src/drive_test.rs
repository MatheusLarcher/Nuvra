//! Arnês de teste no Drive real. Tudo fica preso, por ID, à pasta `Nuvra-Teste`
//! (`DriveClient::test_folder` liga a trava; não há como apontar para o "Meu Drive").
//! O índice de teste vai para um banco separado; a configuração normal não é usada.
//!
//! ```text
//! nuvrad drive-test bootstrap        cria (ou acha) a pasta Nuvra-Teste e mostra o ID
//! nuvrad drive-test index <ID>       indexa só essa pasta, sem baixar conteúdo
//! ```

use crate::workers::AccountTokens;
use nuvra_core::config::Config;
use nuvra_core::db::Db;
use nuvra_core::paths::Paths;
use nuvra_drive::drive::{DriveClient, valid_id};
use std::process::ExitCode;
use std::sync::Arc;

pub fn main(paths: &Paths, args: &[String]) -> ExitCode {
    match run(paths, args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("nuvrad drive-test: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(paths: &Paths, args: &[String]) -> Result<(), String> {
    let config = Config::load(&paths.config()).map_err(|e| e.to_string())?;
    // Banco próprio do arnês: nunca o estado normal do serviço.
    let test_dir = paths.data_dir.join("drive-test");
    nuvra_core::paths::ensure_private_dir(&test_dir).map_err(|e| e.to_string())?;
    let db = Arc::new(Db::open(&test_dir.join("state.db")).map_err(|e| e.to_string())?);
    let acc = crate::account::Account::from_config(paths, &config, db.clone())
        .ok_or("identificador OAuth não configurado")?;
    if !acc.auth.has_credential() {
        return Err("conecte a conta primeiro (nuvrad login)".into());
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
            let id = args
                .get(1)
                .filter(|i| valid_id(i))
                .ok_or("informe o ID da pasta Nuvra-Teste")?;
            if db
                .meta_get("root_id")
                .map_err(|e| e.to_string())?
                .is_some_and(|r| &r != id)
            {
                return Err("o banco do arnês pertence a outra pasta de testes".into());
            }
            let client = DriveClient::test_folder(acc.transport.clone(), tokens, id);
            db.meta_set("account_state", "connected")
                .map_err(|e| e.to_string())?;
            let r = nuvra_core::index::sync_once(&db, &client).map_err(|e| e.to_string())?;
            println!(
                "índice da pasta de testes: {} itens (carga completa: {}, mudanças: {})",
                db.item_count().map_err(|e| e.to_string())?,
                r.full_listing,
                r.changes
            );
            Ok(())
        }
        _ => Err("uso: nuvrad drive-test bootstrap | index <ID>".into()),
    }
}
