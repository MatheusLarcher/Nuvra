//! Interface de provedor de nuvem. O Google Drive é o único implementado; outros
//! (OneDrive etc.) entram implementando esta mesma interface.

use crate::db::NewItem;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    /// Sem rede ou servidor inalcançável. Nunca significa "nuvem vazia".
    #[error("sem conexão com o provedor")]
    Offline,
    /// O provedor recusou a renovação do acesso (revogado, senha trocada, inativo).
    #[error("conta desconectada")]
    Disconnected,
    /// Limite de chamadas ainda ativo depois das novas tentativas.
    #[error("limite de chamadas do provedor atingido")]
    RateLimited,
    #[error("item não encontrado no provedor")]
    NotFound,
    /// Cursor de mudanças expirou: é preciso refazer a carga completa.
    #[error("cursor de mudanças inválido")]
    CursorExpired,
    #[error("acesso negado pelo provedor: {0}")]
    Forbidden(String),
    /// Recusado localmente pela trava de testes (nada foi enviado ao provedor).
    #[error("recusado pela trava de testes: {0}")]
    Refused(String),
    #[error("resposta inesperada do provedor: {0}")]
    Protocol(String),
}

/// Uma página da carga completa. `next` é opaco e retomável depois de reiniciar.
#[derive(Debug, Clone, Default)]
pub struct ListPage {
    pub items: Vec<NewItem>,
    pub next: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Item criado ou alterado (inclui mudança de pasta e de nome).
    Upsert(NewItem),
    /// Item removido ou enviado para a lixeira.
    Removed { id: String },
}

#[derive(Debug, Clone, Default)]
pub struct ChangesPage {
    pub changes: Vec<Change>,
    /// Próxima página de mudanças (há mais agora).
    pub next_page: Option<String>,
    /// Cursor para a próxima consulta, presente só na última página.
    pub new_cursor: Option<String>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct Quota {
    pub limit: Option<u64>,
    pub usage: u64,
}

pub trait CloudProvider: Send + Sync {
    /// ID da pasta que vira a raiz da montagem ("Meu Drive" ou a raiz de testes).
    fn root(&self) -> Result<NewItem, ProviderError>;
    /// Cursor de mudanças "a partir de agora". Capturado ANTES da carga completa,
    /// para que nada que mude durante a listagem fique de fora.
    fn start_cursor(&self) -> Result<String, ProviderError>;
    /// Página da carga completa (`token = None` na primeira).
    fn list_page(&self, token: Option<&str>) -> Result<ListPage, ProviderError>;
    /// Todos os descendentes de uma pasta (pasta que apareceu já com conteúdo).
    fn list_subtree(&self, folder_id: &str) -> Result<Vec<NewItem>, ProviderError>;
    fn changes(&self, page: &str) -> Result<ChangesPage, ProviderError>;
    /// Bytes `[start, end)` do conteúdo.
    fn download(&self, id: &str, start: u64, end: u64) -> Result<Vec<u8>, ProviderError>;
    fn quota(&self) -> Result<Quota, ProviderError>;
}
