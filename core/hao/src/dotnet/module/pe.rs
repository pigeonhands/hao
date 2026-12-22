//! [`ModulePe`]: a [`Module`] that keeps the owned PE image it was loaded from.

use std::ops::{Deref, DerefMut};

use pewter::pe::definition::PEImageDef;

use super::{Module, ModuleLoadOptions};
use crate::dotnet::writer::{
    write_module_and_pdb, write_module_with_image, WriteOutput, WriterHook, WriterOptions,
};
use crate::error::{HaoError, Result};

/// A [`Module`] paired with the owned, editable PE image it came from.
///
/// Dereferences to the [`Module`], so all of its methods are available directly.
/// Unlike [`Module`] alone — which keeps only the raw image bytes and re-parses
/// them on every [`write`](Module::write) — `ModulePe` carries a parsed
/// [`PEImageDef`]. Mutate it through [`pe_mut`](Self::pe_mut) (e.g. to add a
/// section or tweak a header) and those changes flow into [`write`](Self::write).
///
/// The image is held in both forms: the module keeps the raw bytes to re-read
/// method bodies from, beside the parsed, editable copy. Each
/// [`write`](Self::write) works on a copy of the parsed image;
/// [`into_bytes`](Self::into_bytes) is the write that doesn't copy it.
#[derive(Debug)]
pub struct ModulePe {
    module: Module,
    pe: PEImageDef,
}

impl ModulePe {
    /// Loads a module and keeps its parsed PE image.
    ///
    /// The PE is parsed once: the borrowed [`PEFile`](crate::io::PEFile) is
    /// converted into the owned [`PEImageDef`] and also used to build the
    /// module, so there is no second parse.
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        Self::from_bytes_with_options(data, ModuleLoadOptions::default())
    }

    /// Like [`ModulePe::from_bytes`] with explicit [`ModuleLoadOptions`].
    pub fn from_bytes_with_options(data: &[u8], options: ModuleLoadOptions) -> Result<Self> {
        let pe = crate::io::PEFile::parse(data).map_err(HaoError::PeError)?;
        let image = PEImageDef::from_pe_file(pe.clone());
        let module = Module::from_pe_with_options(pe, options)?;
        Ok(Self { module, pe: image })
    }

    /// Loads a module from a file, keeping its parsed PE image.
    pub fn from_path(path: impl AsRef<std::path::Path>) -> Result<Self> {
        let data = std::fs::read(path).map_err(HaoError::IoError)?;
        Self::from_bytes(&data)
    }

    /// The carried PE image.
    pub fn pe(&self) -> &PEImageDef {
        &self.pe
    }

    /// The carried PE image, mutably; edits are used by [`write`](Self::write).
    pub fn pe_mut(&mut self) -> &mut PEImageDef {
        &mut self.pe
    }

    /// The underlying module.
    pub fn module(&self) -> &Module {
        &self.module
    }

    /// Takes the underlying module, dropping the carried PE.
    pub fn into_module(self) -> Module {
        self.module
    }

    /// Writes the module onto the carried PE image. The carried image is not
    /// modified, so repeated calls are idempotent.
    pub fn write(&self) -> Result<Vec<u8>> {
        write_module_with_image(
            &self.module,
            Some(self.pe.clone()),
            WriterOptions::default(),
        )
    }

    /// Writes onto the carried PE image with the given [`WriterOptions`].
    pub fn write_with_options(&self, options: WriterOptions) -> Result<Vec<u8>> {
        write_module_with_image(&self.module, Some(self.pe.clone()), options)
    }

    /// Writes onto the carried PE image and, when `options` requested one via
    /// [`emit_pdb`](WriterOptions::emit_pdb), a standalone Portable PDB.
    pub fn write_with_debug(&self, options: WriterOptions) -> Result<WriteOutput> {
        let (pe, pdb) = write_module_and_pdb(&self.module, Some(self.pe.clone()), options)?;
        Ok(WriteOutput { pe, pdb })
    }

    /// Writes onto the carried PE image, letting `hook` transform the final bytes.
    pub fn write_with_hook(&self, hook: &mut dyn WriterHook) -> Result<Vec<u8>> {
        write_module_with_image(
            &self.module,
            Some(self.pe.clone()),
            WriterOptions::default().with_hook(hook),
        )
    }

    /// Writes onto the carried PE image and returns the bytes, consuming the
    /// module and the image. [`write`](Self::write) and its variants work on a
    /// copy of the image so they can be called again; this final write edits
    /// the carried image itself.
    ///
    /// ```
    /// use hao::dotnet::{module::ModulePe, WriterOptions};
    /// use hao::prelude::*;
    ///
    /// fn main() -> Result<(), hao::error::HaoError> {
    ///     let bytes = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9)).write()?;
    ///     let module = ModulePe::from_bytes(&bytes)?;
    ///     let expected = module.write()?;
    ///     assert_eq!(module.into_bytes(WriterOptions::default())?, expected);
    ///     Ok(())
    /// }
    /// ```
    pub fn into_bytes(self, options: WriterOptions) -> Result<Vec<u8>> {
        let Self { module, pe } = self;
        write_module_with_image(&module, Some(pe), options)
    }

    /// Writes the module and saves it to `path`, replacing any existing file.
    pub fn write_to_path(&self, path: impl AsRef<std::path::Path>) -> Result<()> {
        let data = self.write()?;
        std::fs::write(path, data).map_err(HaoError::IoError)
    }
}

impl Deref for ModulePe {
    type Target = Module;
    fn deref(&self) -> &Module {
        &self.module
    }
}

impl DerefMut for ModulePe {
    fn deref_mut(&mut self) -> &mut Module {
        &mut self.module
    }
}
