use thiserror::Error;

/// Unified error type for Ponte crates with stable machine-readable codes.
#[derive(Debug, Error)]
pub enum PonteError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Invalid GUID '{0}'")]
    InvalidGuid(String),

    #[error("Invalid color '{0}'")]
    InvalidColor(String),

    #[error("Invalid .fig archive: {0}")]
    FigArchive(String),

    #[error("Kiwi decode error: {0}")]
    KiwiDecode(String),

    #[error("Node not found: {0}")]
    NodeNotFound(String),

    #[error("Asset not found: {0}")]
    AssetNotFound(String),

    #[error("Design system load error: {0}")]
    DesignSystem(String),

    #[error("MCP protocol error: {0}")]
    McpProtocol(String),

    #[error("Unsupported operation: {0}")]
    Unsupported(String),

    #[error("Invalid argument: {0}")]
    InvalidArgument(String),

    #[error("Limit exceeded: {0}")]
    LimitExceeded(String),

    #[error("Invalid .ponte document: {0}")]
    Document(String),

    #[error("Browser error: {0}")]
    Browser(String),

    /// A story reports an error of its own. The browser and the Storybook work.
    #[error("Story error: {0}")]
    Story(String),

    #[error("Checkpoint error: {0}")]
    Git(String),

    #[error("Render error: {0}")]
    Render(String),

    #[error("Internal error: {0}")]
    Internal(String),
}

impl PonteError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Io(_) => "PONTE_IO",
            Self::Json(_) => "PONTE_JSON",
            Self::InvalidGuid(_) => "PONTE_INVALID_GUID",
            Self::InvalidColor(_) => "PONTE_INVALID_COLOR",
            Self::FigArchive(_) => "PONTE_FIG_ARCHIVE",
            Self::KiwiDecode(_) => "PONTE_KIWI_DECODE",
            Self::NodeNotFound(_) => "PONTE_NODE_NOT_FOUND",
            Self::AssetNotFound(_) => "PONTE_ASSET_NOT_FOUND",
            Self::DesignSystem(_) => "PONTE_DESIGN_SYSTEM",
            Self::McpProtocol(_) => "PONTE_MCP_PROTOCOL",
            Self::Unsupported(_) => "PONTE_UNSUPPORTED",
            Self::InvalidArgument(_) => "PONTE_INVALID_ARGUMENT",
            Self::LimitExceeded(_) => "PONTE_LIMIT_EXCEEDED",
            Self::Document(_) => "PONTE_DOCUMENT",
            Self::Browser(_) => "PONTE_BROWSER",
            Self::Story(_) => "PONTE_STORY",
            Self::Git(_) => "PONTE_GIT",
            Self::Render(_) => "PONTE_RENDER",
            Self::Internal(_) => "PONTE_INTERNAL",
        }
    }

    pub fn hint(&self) -> Option<&'static str> {
        match self {
            Self::InvalidGuid(_) => Some("Pass a GUID like '123:456' or Figma URL node-id '123-456'."),
            Self::FigArchive(_) => Some("Ensure the file is a valid local .fig export saved from Figma."),
            Self::KiwiDecode(_) => Some("Verify the file uses supported fig-kiwi or fig-jam. framing."),
            Self::NodeNotFound(_) => Some("Call ponte_get_outline or ponte_find_nodes to list valid GUIDs."),
            Self::AssetNotFound(_) => Some("Verify the node has vector geometry or a referenced embedded media hash."),
            Self::InvalidArgument(_) => Some("Check tool argument names, types, and allowed values."),
            Self::Document(_) => Some(
                "If the .fig moved or was exported again, open the document in the Ponte app, choose the .fig there and save. \
                `ponte mcp` can also do it, with --fig and --accept-new-export.",
            ),
            Self::LimitExceeded(_) => Some("Reduce input size, depth, or limit and retry."),
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, PonteError>;
