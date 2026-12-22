use thiserror::Error;

/// Errors from deobfuscation.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    /// An error from `hao` while reading, editing or writing the module.
    #[error("hao: {0}")]
    Hao(#[from] hao::error::HaoError),
    /// A packed module's payload could not be recovered.
    #[error("unpack: {reason}")]
    Unpack {
        /// Why the payload was refused.
        reason: String,
    },
    /// A virtualized method could not be given its code back.
    #[error("devirtualize {method}: {reason}")]
    Devirtualize {
        /// The method left virtualized, as `Namespace.Type::Method`.
        method: String,
        /// Why its bytecode was refused.
        reason: String,
    },
    /// A deobfuscator could not complete.
    #[error("{name}: {message}")]
    Deobfuscator {
        /// The [name](crate::Deobfuscator::name) of the deobfuscator.
        name: String,
        /// What went wrong.
        message: String,
    },
}

impl Error {
    /// A [`Deobfuscator`](Error::Deobfuscator) error: what a custom
    /// deobfuscator returns when it can't complete.
    ///
    /// ```
    /// let error = hao_deob::Error::deobfuscator("Acme", "key table not found");
    /// assert_eq!(error.to_string(), "Acme: key table not found");
    /// ```
    pub fn deobfuscator(name: impl Into<String>, message: impl Into<String>) -> Self {
        Error::Deobfuscator {
            name: name.into(),
            message: message.into(),
        }
    }
}

/// The result of a deobfuscation step.
pub type Result<T> = std::result::Result<T, Error>;
