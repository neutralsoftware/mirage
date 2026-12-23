use thiserror::Error;

use crate::db::EditStatus;

pub type CoreResult<T> = Result<T, CoreError>;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("no binary is currently loaded")]
    NoBinaryLoaded,

    #[error("failed to load binary: {0}")]
    LoadFailed(String),

    #[error("analysis failed at {addr:#x}: {message}")]
    AnalysisFailed { addr: u64, message: String },

    #[error("invalid address: {0:#x}")]
    InvalidAddress(u64),

    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),

    #[error("edit log entry not found: {0}")]
    EditNotFound(i64),

    #[error("invalid edit transition for edit {id}: {from:?} -> {to:?}")]
    InvalidEditTransition {
        id: i64,
        from: EditStatus,
        to: EditStatus,
    },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}
