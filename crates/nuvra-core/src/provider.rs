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
    /// Sessão de envio retomável expirada ou desconhecida: recomeçar o envio.
    #[error("sessão de envio expirada")]
    SessionExpired,
    /// Já existe item com este ID (criação repetida depois de uma queda).
    #[error("já existe item com este ID")]
    AlreadyExists,
}

impl ProviderError {
    /// Vale tentar de novo mais tarde (rede, limite, servidor).
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Offline | Self::RateLimited | Self::SessionExpired
        )
    }
}

/// Metadados atuais de um item na nuvem (consulta feita agora).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFile {
    pub item: NewItem,
    pub trashed: bool,
}

/// Destino de um envio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadTarget {
    /// Arquivo novo com ID já reservado (`generate_ids`).
    New {
        id: String,
        parent: String,
        name: String,
    },
    /// Novo conteúdo para um arquivo existente.
    Existing { id: String },
}

/// Situação de uma sessão de envio retomável.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadStatus {
    /// O servidor tem os primeiros `n` bytes.
    Incomplete(u64),
    /// Envio concluído: metadados do arquivo como ficou na nuvem.
    Done(NewItem),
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

#[allow(unused_variables)]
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

    // ---- escrita (envio) ----
    // Implementação padrão recusa (provedor só leitura); o Drive implementa todas.

    /// IDs reservados para itens que serão criados.
    fn generate_ids(&self, count: u32) -> Result<Vec<String>, ProviderError> {
        Err(unsupported())
    }
    /// Metadados atuais; `NotFound` se não existe (ou não é visível).
    fn get(&self, id: &str) -> Result<RemoteFile, ProviderError> {
        Err(unsupported())
    }
    /// Cria a pasta com o ID reservado. `AlreadyExists` se o ID já foi usado.
    fn create_folder(&self, id: &str, parent: &str, name: &str) -> Result<NewItem, ProviderError> {
        Err(unsupported())
    }
    /// Abre uma sessão de envio retomável. A URL da sessão é credencial: nunca registrar.
    fn start_upload(&self, target: &UploadTarget, size: u64) -> Result<String, ProviderError> {
        Err(unsupported())
    }
    /// Quanto da sessão o servidor já tem.
    fn upload_status(&self, session: &str, size: u64) -> Result<UploadStatus, ProviderError> {
        Err(unsupported())
    }
    /// Envia `data` a partir de `offset`.
    fn upload_chunk(
        &self,
        session: &str,
        offset: u64,
        data: &[u8],
        size: u64,
    ) -> Result<UploadStatus, ProviderError> {
        Err(unsupported())
    }
    /// Renomeia e/ou move (só metadados, sem reenviar conteúdo).
    fn move_item(
        &self,
        id: &str,
        name: &str,
        add_parent: Option<&str>,
        remove_parent: Option<&str>,
    ) -> Result<NewItem, ProviderError> {
        Err(unsupported())
    }
    /// Envia para a lixeira do provedor (recuperável). Nunca exclusão definitiva.
    fn trash(&self, id: &str) -> Result<(), ProviderError> {
        Err(unsupported())
    }
}

fn unsupported() -> ProviderError {
    ProviderError::Refused("operação não suportada por este provedor".into())
}
