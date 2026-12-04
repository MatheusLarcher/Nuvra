//! Manter na máquina, deixar só na nuvem, baixar agora e liberar espaço.
//!
//! Regra inegociável: a cópia local só sai quando, **na hora de apagar**,
//! 1. o arquivo já existe na nuvem (envio terminado, sem operação pendente nem falha);
//! 2. o Drive, consultado agora, diz que ele existe, não está na lixeira e tem o mesmo
//!    tamanho e MD5 da cópia local;
//! 3. a cópia local é a mesma que foi conferida (MD5 e tamanho iguais ao envio/download);
//! 4. ninguém está gravando nele, e nada mudou desde a conferência (revisão em `LocalFiles`).
//!
//! Qualquer dúvida (pausa, conta desconectada, sem internet, erro, divergência) = não apaga e
//! diz o motivo. A remoção é transacional: o banco passa a "só nuvem" primeiro e só depois o
//! arquivo some; se o processo cair entre os dois, [`Releaser::recover`] termina a limpeza.

use crate::cache::{Cache, md5_file};
use crate::db::{self, Db};
use crate::localtree::LocalFiles;
use crate::model::{DeleteState, Item, ItemKind, LocalState, Pin, Presence};
use crate::ops;
use crate::provider::{CloudProvider, ProviderError};
use rusqlite::{Connection, params};
use serde::Serialize;
use std::sync::{Arc, Mutex};

/// Arquivo "só na nuvem" aberto de novo volta a ser liberado depois deste tempo sem uso.
pub const CLOUD_ONLY_IDLE_MS: i64 = 10 * 60 * 1000;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// Por que a cópia local NÃO foi apagada.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "code", content = "detail", rename_all = "snake_case")]
pub enum Skip {
    /// Pausa ou conta desconectada.
    Blocked(String),
    NotFile,
    NotLocal,
    /// Marcado "manter na máquina".
    Pinned,
    /// Criado nesta máquina: só sai a pedido.
    CreatedHere,
    /// Usado há pouco (liberação automática).
    RecentlyUsed,
    Dirty,
    NotUploaded,
    Pending,
    Failed,
    LocalOnly,
    Excluded,
    Open,
    Changed,
    LocalDiffers,
    RemoteMissing,
    RemoteTrashed,
    RemoteDiffers,
    Offline,
    Error(String),
}

impl Skip {
    /// Motivo em português para o app e o plugin.
    pub fn reason(&self) -> String {
        match self {
            Skip::Blocked(m) => m.clone(),
            Skip::NotFile => "não é um arquivo".into(),
            Skip::NotLocal => "já está só na nuvem".into(),
            Skip::Pinned => "marcado para manter na máquina".into(),
            Skip::CreatedHere => "criado nesta máquina".into(),
            Skip::RecentlyUsed => "usado recentemente".into(),
            Skip::Dirty => "tem alteração ainda não enviada".into(),
            Skip::NotUploaded => "ainda não foi enviado".into(),
            Skip::Pending => "envio ou mudança pendente".into(),
            Skip::Failed => "o envio falhou".into(),
            Skip::LocalOnly => "arquivo temporário, fica só na máquina".into(),
            Skip::Excluded => "fora do backup".into(),
            Skip::Open => "aberto para edição".into(),
            Skip::Changed => "foi alterado durante a conferência".into(),
            Skip::LocalDiffers => "a cópia local difere da que foi enviada".into(),
            Skip::RemoteMissing => "não encontrado no Google Drive".into(),
            Skip::RemoteTrashed => "está na lixeira do Google Drive".into(),
            Skip::RemoteDiffers => "a versão no Google Drive é diferente".into(),
            Skip::Offline => "sem internet".into(),
            Skip::Error(m) => format!("erro na conferência: {m}"),
        }
    }
}

/// Liberação automática (tempo sem uso) ou pedida pelo usuário.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Manual,
    Auto { days: u32 },
}

/// Resultado de um item numa liberação de pasta.
#[derive(Debug, Clone, Serialize)]
pub struct ItemResult {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub released: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skip: Option<Skip>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub released: u64,
    pub bytes: u64,
    pub items: Vec<ItemResult>,
}

impl Report {
    pub fn skipped(&self) -> impl Iterator<Item = &ItemResult> {
        self.items.iter().filter(|i| !i.released)
    }
}

/// Pontos da liberação (testes de intercalação e de queda).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    LocalChecked,
    RemoteChecked,
    Committed,
}

/// Devolve `false` para simular queda do processo naquele ponto.
pub type Hook = Box<dyn Fn(Stage, &str) -> bool + Send + Sync>;
/// Pode liberar agora? (`Err(motivo)` com pausa ou conta desconectada)
pub type Gate = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;
/// Item fora do backup (pasta ignorada).
pub type Excluded = Arc<dyn Fn(&Connection, &Item) -> bool + Send + Sync>;

/// Nenhuma pasta fora do backup (testes e instalações sem a regra).
pub fn no_exclusions() -> Excluded {
    Arc::new(|_, _| false)
}

pub struct Releaser {
    db: Arc<Db>,
    provider: Arc<dyn CloudProvider>,
    cache: Arc<Cache>,
    files: Arc<LocalFiles>,
    gate: Gate,
    excluded: Excluded,
    hook: Mutex<Option<Hook>>,
}

impl Releaser {
    pub fn new(
        db: Arc<Db>,
        provider: Arc<dyn CloudProvider>,
        cache: Arc<Cache>,
        files: Arc<LocalFiles>,
        gate: Gate,
        excluded: Excluded,
    ) -> Self {
        Self {
            db,
            provider,
            cache,
            files,
            gate,
            excluded,
            hook: Mutex::new(None),
        }
    }

    pub fn cache(&self) -> &Arc<Cache> {
        &self.cache
    }

    pub fn set_hook(&self, h: Option<Hook>) {
        *self.hook.lock().unwrap_or_else(|p| p.into_inner()) = h;
    }

    fn at(&self, stage: Stage, id: &str) -> bool {
        match &*self.hook.lock().unwrap_or_else(|p| p.into_inner()) {
            Some(h) => h(stage, id),
            None => true,
        }
    }

    // ------------------------------------------------------------ escolhas do usuário

    /// Grava a escolha num arquivo ou pasta. Numa pasta, vale para tudo dentro (escolhas
    /// anteriores dos itens de dentro são substituídas) e para o que for criado depois.
    pub fn set_pin(&self, id: &str, pin: Pin) -> db::Result<()> {
        self.db.tx(|tx| {
            let mut s = db::local_state(tx, id)?.unwrap_or_else(|| LocalState::new(id));
            s.pin = pin;
            db::put_local_state(tx, &s)?;
            for it in subtree(tx, id)? {
                if it.id != id {
                    tx.execute(
                        "UPDATE local_state SET pin = 'none' WHERE item_id = ?1",
                        [&it.id],
                    )?;
                }
            }
            db::push_event(tx, "pin_changed", Some(id), Some(pin.as_str()))?;
            Ok(())
        })
    }

    /// Escolha que vale para o item: a dele ou a da pasta mais próxima que tenha uma.
    pub fn effective_pin(&self, c: &Connection, item: &Item) -> db::Result<Pin> {
        effective_pin(c, item)
    }

    /// Arquivos (não pastas) do item ou da pasta, em profundidade.
    pub fn files_under(&self, id: &str) -> db::Result<Vec<Item>> {
        let c = self.db.conn();
        Ok(subtree(&c, id)?
            .into_iter()
            .filter(|i| i.kind == ItemKind::File)
            .collect())
    }

    /// Baixa (e confere) o que ainda não está na máquina. Não muda a escolha do usuário.
    pub fn download(&self, id: &str) -> Report {
        let mut rep = Report::default();
        for it in self.files_under(id).unwrap_or_default() {
            if self.cache.is_local(&it) {
                continue;
            }
            let res = self.cache.download_all(&it);
            if res.is_ok() {
                self.cache.touch(&it.id);
                rep.released += 1;
                rep.bytes += it.size;
            }
            rep.items.push(ItemResult {
                id: it.id.clone(),
                name: it.local_name.clone(),
                size: it.size,
                released: res.is_ok(),
                skip: None,
                reason: res.err().map(|e| e.to_string()),
            });
        }
        rep
    }

    /// Prévia de "liberar espaço": quantos arquivos e quanto espaço sairiam (conferência
    /// definitiva acontece em cada remoção).
    pub fn preview(&self, id: &str) -> (u64, u64) {
        let c = self.db.conn();
        let mut n = 0;
        let mut bytes = 0;
        for it in subtree(&c, id)
            .unwrap_or_default()
            .into_iter()
            .filter(|i| i.kind == ItemKind::File)
        {
            if self.static_check(&c, &it, Mode::Manual).is_ok() {
                n += 1;
                bytes += it.size;
            }
        }
        (n, bytes)
    }

    // ------------------------------------------------------------ liberação

    /// Libera um arquivo ou todos os arquivos de uma pasta, item a item, com motivo.
    pub fn release(&self, id: &str, mode: Mode) -> Report {
        let mut rep = Report::default();
        for it in self.files_under(id).unwrap_or_default() {
            if mode == Mode::Manual || self.cache.is_local(&it) {
                let r = self.release_one(&it.id, mode);
                rep.push(&it, r);
            }
        }
        rep
    }

    /// Passada automática: arquivos abertos há mais de `days` dias e arquivos "só na nuvem"
    /// que foram usados e fecharam. `days = 0` desliga a parte por tempo.
    pub fn auto_pass(&self, days: u32) -> Report {
        let ids: Vec<String> = {
            let c = self.db.conn();
            let mut st = match c.prepare(
                "SELECT item_id FROM local_state WHERE presence = 'local' AND dirty = 0
                 AND created_locally = 0 AND local_only = 0 AND delete_state = 'none'",
            ) {
                Ok(s) => s,
                Err(_) => return Report::default(),
            };
            st.query_map([], |r| r.get(0))
                .map(|rows| rows.filter_map(|r| r.ok()).collect())
                .unwrap_or_default()
        };
        let mut rep = Report::default();
        for id in ids {
            let Ok(Some(it)) = self.db.item(&id) else {
                continue;
            };
            if it.kind != ItemKind::File {
                continue;
            }
            match self.release_one(&id, Mode::Auto { days }) {
                Err(Skip::RecentlyUsed | Skip::Pinned) => {}
                r => rep.push(&it, r),
            }
        }
        if rep.released > 0 {
            let _ = self.db.push_event(
                "auto_released",
                None,
                Some(&format!("{} arquivos, {} bytes", rep.released, rep.bytes)),
            );
        }
        rep
    }

    /// Arquivos com "manter na máquina" que ainda não estão aqui (inclusive os que chegaram
    /// da nuvem depois da escolha).
    pub fn pinned_missing(&self) -> Vec<Item> {
        let c = self.db.conn();
        let ids: Vec<String> = c
            .prepare("SELECT item_id FROM local_state WHERE pin = 'keep'")
            .and_then(|mut st| {
                st.query_map([], |r| r.get::<_, String>(0))
                    .map(|rows| rows.filter_map(|r| r.ok()).collect())
            })
            .unwrap_or_default();
        let mut out = Vec::new();
        for id in ids {
            for it in subtree(&c, &id).unwrap_or_default() {
                if it.kind == ItemKind::File
                    && self.effective_pin(&c, &it).ok() == Some(Pin::Keep)
                    && !local_complete(&c, &it)
                {
                    out.push(it);
                }
            }
        }
        out
    }

    /// Libera um arquivo seguindo as quatro conferências. Devolve os bytes liberados.
    pub fn release_one(&self, id: &str, mode: Mode) -> Result<u64, Skip> {
        (self.gate)().map_err(Skip::Blocked)?;
        let item = {
            let c = self.db.conn();
            let item = db::item(&c, id)
                .map_err(|e| Skip::Error(e.to_string()))?
                .ok_or(Skip::NotLocal)?;
            self.static_check(&c, &item, mode)?;
            item
        };
        let st = self
            .db
            .local_state(id)
            .map_err(|e| Skip::Error(e.to_string()))?
            .ok_or(Skip::NotLocal)?;
        let rev0 = {
            let u = self.files.get(id);
            if u.writers > 0 {
                return Err(Skip::Open);
            }
            u.rev
        };

        // 3. A cópia local é a conferida.
        let path = self
            .cache
            .path(id)
            .map_err(|e| Skip::Error(e.to_string()))?;
        let len = std::fs::metadata(&path).map_err(|_| Skip::NotLocal)?.len();
        let md5 = md5_file(&path).map_err(|e| Skip::Error(e.to_string()))?;
        if st.confirmed_md5.as_deref() != Some(md5.as_str())
            || st.confirmed_size.is_some_and(|s| s != len)
            || len != item.size
        {
            return Err(Skip::LocalDiffers);
        }
        if !self.at(Stage::LocalChecked, id) {
            return Err(Skip::Error("interrompido".into()));
        }

        // 2. O Drive, agora.
        let remote = match self.provider.get(id) {
            Ok(r) => r,
            Err(ProviderError::NotFound) => return Err(Skip::RemoteMissing),
            Err(ProviderError::Offline) => return Err(Skip::Offline),
            Err(ProviderError::Disconnected) => {
                return Err(Skip::Blocked("conta desconectada".into()));
            }
            Err(e) => return Err(Skip::Error(e.to_string())),
        };
        if remote.trashed {
            return Err(Skip::RemoteTrashed);
        }
        if remote.item.id != id
            || remote.item.size != len
            || remote.item.md5.as_deref() != Some(md5.as_str())
        {
            return Err(Skip::RemoteDiffers);
        }
        if !self.at(Stage::RemoteChecked, id) {
            return Err(Skip::Error("interrompido".into()));
        }

        // 4. Nada mudou desde a conferência; remove com a trava de uso segura.
        let files = self.files.lock();
        (self.gate)().map_err(Skip::Blocked)?;
        let u = files.get(id).cloned().unwrap_or_default();
        if u.writers > 0 {
            return Err(Skip::Open);
        }
        if u.rev != rev0 {
            return Err(Skip::Changed);
        }
        let committed = self.db.tx(|tx| {
            let Some(item) = db::item(tx, id)? else {
                return Ok(Err(Skip::NotLocal));
            };
            if let Err(s) = self.static_check(tx, &item, mode) {
                return Ok(Err(s));
            }
            let s = db::local_state(tx, id)?.unwrap_or_else(|| LocalState::new(id));
            let cache_md5: Option<String> = tx.query_row(
                "SELECT cache_md5 FROM local_state WHERE item_id = ?1",
                [id],
                |r| r.get(0),
            )?;
            if s.confirmed_md5.as_deref() != Some(md5.as_str())
                || cache_md5.as_deref() != Some(md5.as_str())
            {
                return Ok(Err(Skip::Changed));
            }
            tx.execute(
                "UPDATE local_state SET presence = 'cloud', cache_md5 = NULL, cache_size = NULL
                 WHERE item_id = ?1",
                [id],
            )?;
            tx.execute("DELETE FROM cache_chunks WHERE item_id = ?1", [id])?;
            let why = match mode {
                Mode::Manual => "manual",
                Mode::Auto { .. } => "auto",
            };
            db::push_event(
                tx,
                "released",
                Some(id),
                Some(&format!("{why}: {}", item.local_name)),
            )?;
            Ok(Ok(()))
        });
        match committed {
            Ok(Ok(())) => {}
            Ok(Err(s)) => return Err(s),
            Err(e) => return Err(Skip::Error(e.to_string())),
        }
        if !self.at(Stage::Committed, id) {
            // Queda simulada: o arquivo fica no disco até `recover`.
            return Ok(0);
        }
        if let Err(e) = std::fs::remove_file(&path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                crate::log::warn(&format!("liberação: arquivo não removido ({id}): {e}"));
            }
        }
        drop(files);
        Ok(len)
    }

    /// Conferências que não dependem do disco nem da nuvem.
    fn static_check(&self, c: &Connection, item: &Item, mode: Mode) -> Result<(), Skip> {
        if item.kind != ItemKind::File {
            return Err(Skip::NotFile);
        }
        if !item.remote {
            return Err(Skip::NotUploaded);
        }
        let s = db::local_state(c, &item.id)
            .map_err(|e| Skip::Error(e.to_string()))?
            .ok_or(Skip::NotLocal)?;
        if s.local_only {
            return Err(Skip::LocalOnly);
        }
        if s.delete_state != DeleteState::None {
            return Err(Skip::Pending);
        }
        if s.dirty {
            return Err(Skip::Dirty);
        }
        if s.presence != Presence::Local {
            return Err(Skip::NotLocal);
        }
        let op_states: Vec<String> = ops::for_item(c, &item.id)
            .map_err(|e| Skip::Error(e.to_string()))?
            .into_iter()
            .map(|o| o.state.as_str().to_owned())
            .collect();
        if op_states.iter().any(|s| s == "failed") {
            return Err(Skip::Failed);
        }
        if !op_states.is_empty() {
            return Err(Skip::Pending);
        }
        if s.error.is_some() {
            return Err(Skip::Failed);
        }
        if (self.excluded)(c, item) {
            return Err(Skip::Excluded);
        }
        let pin = self
            .effective_pin(c, item)
            .map_err(|e| Skip::Error(e.to_string()))?;
        if pin == Pin::Keep {
            return Err(Skip::Pinned);
        }
        if let Mode::Auto { days } = mode {
            if s.created_locally {
                return Err(Skip::CreatedHere);
            }
            let used = s
                .last_access_ms
                .or(s.confirmed_at_ms)
                .unwrap_or(crate::now_ms());
            let idle = crate::now_ms() - used;
            let limit = if pin == Pin::CloudOnly {
                CLOUD_ONLY_IDLE_MS
            } else if days == 0 {
                return Err(Skip::RecentlyUsed);
            } else {
                days as i64 * DAY_MS
            };
            if idle < limit {
                return Err(Skip::RecentlyUsed);
            }
        }
        Ok(())
    }

    /// Ao iniciar: termina remoções que caíram entre o banco e o disco. Só remove o arquivo
    /// de cache cujo item o banco já registra como "só na nuvem" sem nenhuma parte guardada.
    pub fn recover(&self) -> usize {
        let ids: Vec<String> = {
            let c = self.db.conn();
            c.prepare(
                "SELECT l.item_id FROM local_state l
                 WHERE l.presence = 'cloud' AND l.dirty = 0 AND l.cache_md5 IS NULL
                   AND NOT EXISTS (SELECT 1 FROM cache_chunks k WHERE k.item_id = l.item_id)",
            )
            .and_then(|mut st| {
                st.query_map([], |r| r.get::<_, String>(0))
                    .map(|rows| rows.filter_map(|r| r.ok()).collect())
            })
            .unwrap_or_default()
        };
        let mut n = 0;
        for id in ids {
            if let Ok(p) = self.cache.path(&id) {
                if std::fs::remove_file(p).is_ok() {
                    n += 1;
                }
            }
        }
        n
    }
}

impl Report {
    fn push(&mut self, it: &Item, r: Result<u64, Skip>) {
        let released = r.is_ok();
        if let Ok(b) = r {
            self.released += 1;
            self.bytes += b;
        }
        let skip = r.err();
        self.items.push(ItemResult {
            id: it.id.clone(),
            name: it.local_name.clone(),
            size: it.size,
            released,
            reason: skip.as_ref().map(Skip::reason),
            skip,
        });
    }
}

/// Escolha que vale para o item: a dele ou a da pasta mais próxima que tenha uma.
pub fn effective_pin(c: &Connection, item: &Item) -> db::Result<Pin> {
    let mut cur = Some(item.clone());
    let mut guard = 0;
    while let Some(it) = cur {
        if let Some(s) = db::local_state(c, &it.id)? {
            if s.pin != Pin::None {
                return Ok(s.pin);
            }
        }
        guard += 1;
        if guard > 4096 {
            break;
        }
        cur = match &it.parent_id {
            Some(p) => db::item(c, p)?,
            None => None,
        };
    }
    Ok(Pin::None)
}

fn local_complete(c: &Connection, it: &Item) -> bool {
    c.query_row(
        "SELECT presence = 'local' AND cache_md5 IS ?2 FROM local_state WHERE item_id = ?1",
        params![it.id, it.md5],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

/// O item e tudo abaixo dele, sem itens apagados nesta máquina.
fn subtree(c: &Connection, id: &str) -> db::Result<Vec<Item>> {
    let mut out = Vec::new();
    let Some(root) = db::item(c, id)? else {
        return Ok(out);
    };
    let mut stack = vec![root];
    while let Some(it) = stack.pop() {
        if it.kind == ItemKind::Folder {
            stack.extend(db::all_children(c, &it.id)?);
        }
        out.push(it);
    }
    Ok(out)
}
