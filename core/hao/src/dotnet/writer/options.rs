//! The public write-customization surface: the [`WriterHook`] trait and the
//! [`WriterOptions`] builder that carries hooks, a signing key, and the
//! validation toggle into the write path.

#[cfg(feature = "signing")]
use super::SnkKey;
use super::{
    DecoyStreamHook, MetadataEdit, ShadowHeapHook, ShadowHeapKind, ShrinkDataDirectoriesHook,
    UnsortedTablesHook,
};
use crate::error::Result;

/// A hook into module writing. Lets a caller inspect or modify the metadata
/// mid-build ([`on_metadata`](Self::on_metadata)) and transform the final
/// serialized PE bytes ([`on_image_bytes`](Self::on_image_bytes) — e.g. append
/// a tamper-detection trailer or a signature; the bytes after the last section
/// are ignored by the CLR loader, so appending is safe).
pub trait WriterHook {
    /// Called with the final serialized image, before it is returned.
    ///
    /// On a strong-name-signed write the image is already signed when this
    /// runs. If the hook changes bytes the signature covers (the headers or
    /// any section's data) the image is re-signed before the next hook runs;
    /// bytes appended after the last section are not covered, so a trailer
    /// leaves the signature as it was.
    fn on_image_bytes(&mut self, bytes: &mut Vec<u8>) -> Result<()> {
        let _ = bytes;
        Ok(())
    }

    /// Which [`on_image_bytes`](Self::on_image_bytes) pass this hook runs in.
    /// Every hook in an earlier phase runs (in registration order) before any
    /// hook in a later phase, so a hook whose output depends on all preceding
    /// image bytes being final — one that appends a tamper-detection trailer
    /// over the whole image — can request [`ImageBytesPhase::Trailer`] and be
    /// sure no in-place edit runs after it. The default is
    /// [`ImageBytesPhase::Normal`], which keeps the output byte-identical to
    /// [`Module::write`](crate::Module::write).
    fn image_bytes_phase(&self) -> ImageBytesPhase {
        ImageBytesPhase::Normal
    }

    /// Called after the metadata tables and heaps are assembled but before they
    /// are serialized, with a [`MetadataEdit`] seam for advanced, low-level
    /// tweaks (duplicate rows, un-deduplicated heap entries, mismatched row
    /// counts). The default implementation does nothing, so the output stays
    /// byte-identical to [`Module::write`](crate::Module::write).
    fn on_metadata(&mut self, md: &mut MetadataEdit) -> Result<()> {
        let _ = md;
        Ok(())
    }
}

/// Which pass of the image-bytes stage a [`WriterHook`] runs in. The passes run
/// in declaration order (every [`Normal`](Self::Normal) hook, then every
/// [`Trailer`](Self::Trailer) hook), while hooks within a pass keep their
/// registration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Hash)]
pub enum ImageBytesPhase {
    /// The ordinary pass: hooks that transform the image in place. The default.
    #[default]
    Normal,
    /// A final pass, after every [`Normal`](Self::Normal) hook, for a hook that
    /// appends a trailer computed over all preceding bytes (tamper-detection
    /// frames), so a later in-place edit cannot invalidate what it captured.
    Trailer,
}

/// A [`WriterHook`] that does nothing (the default write path).
pub struct NoHook;
impl WriterHook for NoHook {}

/// One registered hook in [`WriterOptions`]: either borrowed from the caller
/// (so they can read its state after the write) or owned by the options (for
/// accumulating built-in and boxed hooks).
pub(super) enum HookSlot<'a> {
    Borrowed(&'a mut dyn WriterHook),
    Owned(Box<dyn WriterHook>),
}

impl HookSlot<'_> {
    pub(super) fn as_mut(&mut self) -> &mut dyn WriterHook {
        match self {
            HookSlot::Borrowed(hook) => *hook,
            HookSlot::Owned(hook) => hook.as_mut(),
        }
    }
}

/// Options for the public write path ([`Module::write_with_options`](crate::Module::write_with_options)).
///
/// `Default` reproduces exactly the behavior of [`Module::write`](crate::Module::write), so new
/// options stay opt-in. Builder methods layer customizations on top:
///
/// ```
/// use hao::dotnet::{WriterHook, WriterOptions};
/// use hao::prelude::{well_known::SystemType, *};
///
/// fn main() -> Result<(), hao::error::HaoError> {
///     // A hook that appends a loader-ignored trailer to the final image.
///     struct Trailer;
///     impl WriterHook for Trailer {
///         fn on_image_bytes(&mut self, bytes: &mut Vec<u8>) -> hao::error::Result<()> {
///             bytes.extend_from_slice(b"stamp");
///             Ok(())
///         }
///     }
///
///     let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
///     let _ = module.corlib_type(SystemType::Object)?;
///
///     let mut hook = Trailer;
///     let bytes = module.write_with_options(WriterOptions::default().with_hook(&mut hook))?;
///     assert!(bytes.ends_with(b"stamp"));
///     Ok(())
/// }
/// ```
///
/// Strong-name signing rides the same options via
/// `with_signing_key` (the `signing` feature).
///
/// # Multiple hooks
///
/// Hooks compose: register several and each one's
/// [`on_metadata`](WriterHook::on_metadata) runs (in registration order) before
/// serialization, and each one's [`on_image_bytes`](WriterHook::on_image_bytes)
/// runs (in the same order) after. Borrow a hook with
/// [`with_hook`](Self::with_hook) to read its state after the write, or hand
/// over an owned one with [`add_hook`](Self::add_hook) /
/// [`with_added_hook`](Self::with_added_hook). The built-in tricks
/// [`with_unsorted_tables`](Self::with_unsorted_tables) and
/// [`with_decoy_stream`](Self::with_decoy_stream) just add owned built-in hooks.
#[derive(Default)]
pub struct WriterOptions<'a> {
    /// The registered hooks, run in order. Borrowed entries let the caller read
    /// hook state after the write; owned entries accumulate built-in and boxed
    /// hooks.
    pub(super) hooks: Vec<HookSlot<'a>>,

    /// A strong-name key to sign the image with (the `signing` feature). A full
    /// key pair signs for real; a public-only key delay-signs (reserves the
    /// slot and sets the flag, with no signature). `None` leaves the image
    /// unsigned, exactly as before.
    #[cfg(feature = "signing")]
    pub signing_key: Option<SnkKey>,

    /// Whether to run [`MetadataEdit::validate`] after the hooks. `None` (the
    /// default) means "validate when a hook is registered, skip the plain
    /// no-hook write"; `Some(_)` forces it on or off regardless.
    pub(super) validation: Option<bool>,

    /// Keep each entry's original RID (and so its token) across the write, when
    /// the model still maps cleanly onto the tables it was read from. Off by
    /// default; set via [`preserve`](Self::preserve). The writer falls back to
    /// its normal rebuild for any module an edit has made non-preservable.
    pub(super) preserve_rids: bool,

    /// Carry metadata streams the reader doesn't model (an embedded `#Pdb`, an
    /// obfuscator's private stream) through the write by copying them verbatim
    /// from the original image. Off by default; set via [`preserve`](Self::preserve).
    pub(super) preserve_streams: bool,

    /// When set, also emit a standalone Portable PDB (via
    /// [`write_with_debug`](crate::Module::write_with_debug)); the string is the
    /// `.pdb` path recorded in the PE's debug directory. Set via
    /// [`emit_pdb`](Self::emit_pdb).
    pub(super) pdb_path: Option<String>,
    //
    // The heavier metadata tricks (oversized or mismatched table row counts,
    // duplicate rows in deduplicated tables, bypassing heap deduplication) reach
    // the writer through the [`MetadataEdit`] seam on a custom [`WriterHook`].
}

impl<'a> WriterOptions<'a> {
    /// Registers a borrowed [`WriterHook`] (builder style). The borrow lets the
    /// caller inspect the hook's state after the write returns. Appends to any
    /// hooks already registered.
    pub fn with_hook(mut self, hook: &'a mut dyn WriterHook) -> Self {
        self.hooks.push(HookSlot::Borrowed(hook));
        self
    }

    /// Registers an owned [`WriterHook`], appending to any already registered.
    pub fn add_hook(&mut self, hook: Box<dyn WriterHook>) {
        self.hooks.push(HookSlot::Owned(hook));
    }

    /// Registers an owned [`WriterHook`] (builder style), appending to any
    /// already registered.
    pub fn with_added_hook(mut self, hook: Box<dyn WriterHook>) -> Self {
        self.add_hook(hook);
        self
    }

    /// Sets the strong-name signing key (builder style).
    #[cfg(feature = "signing")]
    pub fn with_signing_key(mut self, key: SnkKey) -> Self {
        self.signing_key = Some(key);
        self
    }

    /// Keeps original RIDs/tokens across the write where possible (builder
    /// style).
    ///
    /// By default [`Module::write`](crate::Module::write) rebuilds the metadata
    /// and reassigns every RID, so tokens shift between input and output. In
    /// preserve mode the writer emits each table in its original RID order, so a
    /// module read and written back keeps every type/method/field token — useful
    /// for patching tools, PDB-referenced tokens, and byte-diffing against the
    /// input. If an edit has made the model non-preservable (a row added or
    /// removed, members moved between types), the writer transparently falls back
    /// to the normal rebuild.
    ///
    /// Preserve mode also carries through any metadata stream the reader doesn't
    /// model — an embedded `#Pdb`, an obfuscator's private stream — by copying it
    /// verbatim from the original image (a plain write drops such streams). The
    /// copy is faithful for opaque streams; one that encodes offsets into the
    /// heaps or tables keeps its bytes but not its referents if the rebuild moved
    /// them.
    pub fn preserve(mut self) -> Self {
        self.preserve_rids = true;
        self.preserve_streams = true;
        self
    }

    /// Requests a standalone Portable PDB alongside the PE, recording `pdb_path`
    /// as its path in the PE's debug directory (builder style). Only
    /// [`write_with_debug`](crate::Module::write_with_debug) returns the PDB;
    /// the plain `write*` paths ignore this. A PDB is emitted only if some method
    /// carries debug info (see [`Emitter`](crate::dotnet::il::Emitter)).
    pub fn emit_pdb(mut self, pdb_path: impl Into<String>) -> Self {
        self.pdb_path = Some(pdb_path.into());
        self
    }

    /// Enables the unsorted-tables trick by adding a [`UnsortedTablesHook`]
    /// (builder style).
    pub fn with_unsorted_tables(self) -> Self {
        self.with_added_hook(Box::new(UnsortedTablesHook::new()))
    }

    /// Enables the decoy-stream trick by adding a [`DecoyStreamHook`] (builder
    /// style).
    pub fn with_decoy_stream(self) -> Self {
        self.with_added_hook(Box::new(DecoyStreamHook::new()))
    }

    /// Shadows the `#Strings` heap with a duplicate, same-named decoy stream by
    /// adding a [`ShadowHeapHook`] (builder style). The CLR binds the real heap
    /// (first of its name); a last-wins parser binds the decoy.
    pub fn with_shadow_heap(self) -> Self {
        self.with_added_hook(Box::new(ShadowHeapHook::new()))
    }

    /// Shadows a specific heap with a duplicate, same-named decoy stream by
    /// adding a [`ShadowHeapHook`] (builder style).
    pub fn with_shadow_heap_for(self, heap: ShadowHeapKind) -> Self {
        self.with_added_hook(Box::new(ShadowHeapHook::for_heap(heap)))
    }

    /// Shrinks the PE data-directory count so the CLR-header directory (index
    /// 14) drops out, by adding a [`ShrinkDataDirectoriesHook`] (builder style).
    /// A parser that finds the metadata through directory #14 must fall back to
    /// scanning for the `BSJB` root. Runtime-legality depends on the loader.
    pub fn with_shrink_data_directories(self) -> Self {
        self.with_added_hook(Box::new(ShrinkDataDirectoriesHook::new()))
    }

    /// Disables the automatic structural validation ([`MetadataEdit::validate`])
    /// that otherwise runs after the hooks, so deliberately malformed metadata
    /// is written as-is (builder style).
    pub fn allow_malformed_metadata(mut self) -> Self {
        self.validation = Some(false);
        self
    }

    /// Forces structural validation ([`MetadataEdit::validate`]) on or off,
    /// overriding the default (validate only when a hook is registered). Passing
    /// `true` validates even a plain no-hook write (builder style).
    pub fn with_validation(mut self, enabled: bool) -> Self {
        self.validation = Some(enabled);
        self
    }
}
