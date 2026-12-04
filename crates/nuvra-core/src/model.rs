//! Tipos persistidos. Os valores de texto são os mesmos gravados no SQLite.

use serde::{Deserialize, Serialize};

/// O que o item é na pasta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Folder,
    /// Arquivo com conteúdo baixável.
    File,
    /// Documento nativo do Google ou atalho do Drive: abre no navegador, sem conteúdo.
    Link,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::File => "file",
            Self::Link => "link",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "folder" => Self::Folder,
            "file" => Self::File,
            "link" => Self::Link,
            _ => return None,
        })
    }
}

/// Quanto do conteúdo está na máquina.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    /// Só na nuvem.
    Cloud,
    /// Download em andamento ou interrompido (partes na máquina).
    Partial,
    /// Conteúdo completo e conferido na máquina.
    Local,
}

impl Presence {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cloud => "cloud",
            Self::Partial => "partial",
            Self::Local => "local",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "cloud" => Self::Cloud,
            "partial" => Self::Partial,
            "local" => Self::Local,
            _ => return None,
        })
    }
}

/// Escolha do usuário sobre onde o arquivo fica. Separado de `Presence`:
/// "manter na máquina" é fixação durável, não simples download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pin {
    /// Sem escolha: baixado ao abrir, pode ser liberado após o prazo sem uso.
    None,
    /// Manter na máquina: nunca liberado automaticamente.
    Keep,
    /// Só na nuvem: liberar depois de confirmado na nuvem.
    CloudOnly,
}

impl Pin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Keep => "keep",
            Self::CloudOnly => "cloud_only",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "none" => Self::None,
            "keep" => Self::Keep,
            "cloud_only" => Self::CloudOnly,
            _ => return None,
        })
    }
}

/// Situação de exclusão. Nada é apagado na nuvem neste estágio; o campo existe para o
/// envio (prompt 2) registrar intenção antes de agir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeleteState {
    None,
    /// O usuário apagou localmente; exclusão na nuvem ainda não feita.
    LocalPending,
    /// Sumiu da nuvem (lixeira/remoção) enquanto havia estado local a preservar.
    RemoteGone,
}

impl DeleteState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::LocalPending => "local_pending",
            Self::RemoteGone => "remote_gone",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "none" => Self::None,
            "local_pending" => Self::LocalPending,
            "remote_gone" => Self::RemoteGone,
            _ => return None,
        })
    }
}

/// Item do índice (metadados da nuvem + nome local resolvido).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub parent_id: Option<String>,
    pub remote_name: String,
    pub local_name: String,
    pub kind: ItemKind,
    pub mime: String,
    pub size: u64,
    pub mtime_ms: i64,
    pub md5: Option<String>,
    pub version: Option<i64>,
    /// Para `Link`: ID do Drive que o atalho abre (o próprio item ou o alvo do atalho).
    pub link_target: Option<String>,
    pub ino: u64,
    /// Já existe na nuvem (`false` = criado aqui, envio pendente).
    pub remote: bool,
}

/// Estado local de um item. Ausência de linha = só na nuvem, sem escolha, sem alteração.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalState {
    pub item_id: String,
    pub presence: Presence,
    pub pin: Pin,
    /// Criado nesta máquina (continua aqui depois de enviado, até liberação explícita).
    pub created_locally: bool,
    /// Alteração local ainda não confirmada na nuvem.
    pub dirty: bool,
    /// MD5 que a nuvem confirmou para a cópia local (envio ou download conferido).
    pub confirmed_md5: Option<String>,
    pub confirmed_at_ms: Option<i64>,
    pub delete_state: DeleteState,
    /// Momento do último uso local (abertura). Base da liberação automática.
    pub last_access_ms: Option<i64>,
    pub error: Option<String>,
    /// Temporário de programa (`.part`, `~$…`): fica só na máquina, nunca é enviado.
    pub local_only: bool,
    pub confirmed_size: Option<u64>,
    pub confirmed_mtime_ms: Option<i64>,
}

impl LocalState {
    pub fn new(item_id: &str) -> Self {
        Self {
            item_id: item_id.to_owned(),
            presence: Presence::Cloud,
            pin: Pin::None,
            created_locally: false,
            dirty: false,
            confirmed_md5: None,
            confirmed_at_ms: None,
            delete_state: DeleteState::None,
            last_access_ms: None,
            error: None,
            local_only: false,
            confirmed_size: None,
            confirmed_mtime_ms: None,
        }
    }

    /// Algo aqui não pode ser esquecido nem descartado sem decisão explícita.
    pub fn must_preserve(&self) -> bool {
        self.dirty
            || self.created_locally
            || self.pin != Pin::None
            || self.presence != Presence::Cloud
            || self.delete_state == DeleteState::LocalPending
            || self.local_only
    }
}

/// Estado da conta no serviço.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountState {
    /// Nunca conectou ou foi desconectada pelo usuário.
    None,
    Connected,
    /// O Google recusou a renovação: tudo suspenso, nada apagado.
    Disconnected,
}

impl AccountState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Connected => "connected",
            Self::Disconnected => "disconnected",
        }
    }
    pub fn parse(s: &str) -> Self {
        match s {
            "connected" => Self::Connected,
            "disconnected" => Self::Disconnected,
            _ => Self::None,
        }
    }
}
