use thiserror::Error;

/// Errors from deobfuscation.
#[derive(Debug, Error)]
pub enum Error {
    /// An error from `hao` while reading, editing or writing the module.
    #[error("hao: {0}")]
    Hao(#[from] hao::error::HaoError),
    /// A deobfuscation step could not complete (e.g. an unrecognized layout).
    #[error("{0}")]
    Deob(String),
}

pub type Result<T> = std::result::Result<T, Error>;
