use thiserror::Error;

pub type Result<T> = std::result::Result<T, SonataError>;

#[derive(Debug, Error)]
pub enum SonataError {
    #[error("network error: {0}")]
    Network(String),

    #[error("API error ({code}): {message}")]
    Api { code: i64, message: String },

    #[error("authentication required: {0}")]
    AuthRequired(String),

    #[error("parse error: {0}")]
    Parse(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("unsupported operation: {0}")]
    Unsupported(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("qr generation error: {0}")]
    Qr(String),
}
