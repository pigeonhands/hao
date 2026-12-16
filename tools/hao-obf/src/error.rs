use thiserror::Error;

/// A `Result` whose error is this crate's [`Error`](enum@Error).
pub type Result<T> = std::result::Result<T, Error>;

/// Why obfuscating an assembly failed.
#[derive(Error, Debug)]
pub enum Error {
    /// A protection could not be applied to a method or type (the reason
    /// names what and why, e.g. an unsupported body shape).
    #[error("{0}")]
    Protection(String),
    /// The `#US` user-string heap would exceed its format limit of
    /// `0x00FF_FFFF` (a 24-bit offset in the `ldstr` token, per ECMA-335).
    #[error("user-string heap would exceed the ldstr 24-bit offset limit")]
    UserStringOverflow,
    /// Reading, building or writing the assembly failed in hao.
    #[error(transparent)]
    Hao(#[from] hao::error::HaoError),
    /// A file couldn't be read or written.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
