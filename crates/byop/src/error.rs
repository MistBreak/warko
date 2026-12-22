//! Errors surfaced by the BYOP layer.

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("BYOP request failed: {0}")]
    Http(String),

    #[error("BYOP provider returned an error: {0}")]
    Provider(String),

    #[error("BYOP protocol error: {0}")]
    Protocol(String),

    #[error("BYOP is not configured: {0}")]
    NotConfigured(String),
}
