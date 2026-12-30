use thiserror::Error;

#[derive(Debug, Error)]
pub enum DomainError {
    #[error("commit not found: {0}")]
    CommitNotFound(String),

    #[error("entity not found: {0}")]
    EntityNotFound(String),

    #[error("action rejected by policy: {0}")]
    ActionRejected(String),

    #[error("invalid world pack: {0}")]
    InvalidWorldPack(String),

    #[error("knowledge graph error: {0}")]
    GraphError(String),

    #[error("llm error: {0}")]
    LlmError(String),

    #[error("asr error: {0}")]
    AsrError(String),

    #[error("tts error: {0}")]
    TtsError(String),

    #[error("transport error: {0}")]
    TransportError(String),
}

pub type DomainResult<T> = Result<T, DomainError>;
