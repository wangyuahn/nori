use thiserror::Error;

pub type CoreResult<T> = Result<T, CoreError>;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("model provider failed: {0}")]
    Model(String),
    /// The provider answered with a client error (400/422): the request itself was refused.
    #[error("model provider rejected the request (HTTP {status}): {body}")]
    ModelRejected { status: u16, body: String },
    #[error("session storage failed: {0}")]
    Storage(String),
    #[error("context store failed: {0}")]
    Context(String),
    #[error("plugin registry failed: {0}")]
    Plugin(String),
    #[error("tool `{tool}` failed: {message}")]
    Tool { tool: String, message: String },
    #[error("turn cancelled")]
    Cancelled,
    #[error("model exceeded the maximum of {0} tool rounds")]
    MaxToolRounds(usize),
    #[error("session id is invalid")]
    InvalidSessionId,
    #[error("invalid request: {0}")]
    Invalid(String),
    #[error("cannot do that while a turn is running: {0}")]
    Busy(String),
}

impl CoreError {
    /// Whether the provider refused the request because of what it contained.
    pub fn rejects_request(&self) -> bool {
        matches!(
            self,
            CoreError::ModelRejected {
                status: 400 | 422,
                ..
            }
        )
    }
}
