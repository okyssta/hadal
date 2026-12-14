use thiserror::Error;

pub type Result<T, E = HadalError> = std::result::Result<T, E>;

#[derive(Debug, Error)]
pub enum HadalError {
    #[error("configuration error: {0}")]
    Config(String),
    #[error("provider error ({provider}): {message}")]
    Provider { provider: String, message: String },
    #[error("provider returned HTTP {status}: {body}")]
    Upstream { status: u16, body: String },
    #[error("storage error: {0}")]
    Store(String),
    #[error("tool error: {0}")]
    Tool(String),
    #[error("session not found: {0}")]
    SessionNotFound(String),
    #[error("approval denied: {0}")]
    ApprovalDenied(String),
    #[error("rate limited: {0}")]
    RateLimited(String),
    #[error("turn cancelled")]
    Cancelled,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Other(String),
}

impl From<reqwest::Error> for HadalError {
    fn from(e: reqwest::Error) -> Self {
        if e.is_timeout() {
            HadalError::Provider {
                provider: "http".into(),
                message: format!("request timed out: {e}"),
            }
        } else if let Some(status) = e.status() {
            HadalError::Upstream {
                status: status.as_u16(),
                body: e.to_string(),
            }
        } else {
            HadalError::Provider {
                provider: "http".into(),
                message: e.to_string(),
            }
        }
    }
}
