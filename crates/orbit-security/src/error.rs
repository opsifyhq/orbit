#[derive(Debug, thiserror::Error)]
pub enum SecurityError {
    #[error("configuration error: {0}")]
    Config(String),
    #[error("secret error: {0}")]
    Secret(String),
    #[error("unauthorized")]
    Unauthorized,
    #[error("forbidden: {0}")]
    Forbidden(String),
    #[error("dependency unavailable: {0}")]
    Unavailable(String),
    #[error("internal security error: {0}")]
    Internal(String),
}
