//! The limits a run hands down to every deobfuscator.

/// What the caller of a run decides for every deobfuscator in it. A
/// [`Pipeline`](crate::Pipeline) builds one from its own settings and passes
/// it to [`Deobfuscator::deobfuscate_with_options`](super::Deobfuscator::deobfuscate_with_options);
/// a [`Group`](super::group::Group) passes it on to its members.
///
/// ```
/// use hao_deob::RunOptions;
///
/// let options = RunOptions::default().with_max_inflated_bytes(64 << 20);
/// assert_eq!(options.max_inflated_bytes, Some(64 << 20));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
#[non_exhaustive]
pub struct RunOptions {
    /// The most bytes a packed payload may inflate to before unpacking
    /// refuses it. `None` leaves each unpacker its own limit
    /// ([`DEFAULT_MAX_INFLATED_BYTES`](crate::engine::compressor::DEFAULT_MAX_INFLATED_BYTES)
    /// unless it was built with another).
    pub max_inflated_bytes: Option<usize>,
}

impl RunOptions {
    /// These options with unpacking capped at `limit` inflated bytes.
    pub fn with_max_inflated_bytes(mut self, limit: usize) -> Self {
        self.max_inflated_bytes = Some(limit);
        self
    }
}
