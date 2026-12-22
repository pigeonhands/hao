//! Decoding method bodies on demand from the image a [`Module`] was loaded from.

use super::super::loader::Loader;
use super::*;
use crate::{dotnet::metadata::Metadata, error::Result};

impl Module {
    /// Reads the IL method body at `rva` from the image this module was loaded
    /// from, resolving tokens against this module's own entries. Returns the
    /// decoded body (owned). Errors if the module was not loaded from an image.
    /// The image is re-parsed with the options the module was loaded with.
    ///
    /// This is the building block behind [`load_body`](Self::load_body) and
    /// [`load_all_bodies`](Self::load_all_bodies); reach for it to decode a body
    /// at a known RVA without storing it on a method.
    pub fn read_body_at_rva(&self, rva: u32) -> Result<crate::dotnet::il::MethodBody> {
        self.read_body_at_rva_with_options(rva, self.load_options)
    }

    /// Like [`read_body_at_rva`](Self::read_body_at_rva) with explicit options
    /// for the re-parse (e.g. a higher [`max_table_rows`](ModuleLoadOptions::max_table_rows)).
    pub fn read_body_at_rva_with_options(
        &self,
        rva: u32,
        options: ModuleLoadOptions,
    ) -> Result<crate::dotnet::il::MethodBody> {
        self.with_body_loader(options, |loader| loader.read_body_at(rva))
    }

    /// Loads every IL method body that is still unread — the natural follow-up
    /// to loading with [`skip_method_bodies`](ModuleLoadOptions::skip_method_bodies).
    /// Bodies already present (including in-memory edits) are left untouched.
    /// Returns how many bodies were filled; a no-op (`Ok(0)`) for a module not
    /// loaded from an image. Only methods still in the module that were loaded
    /// from its image are filled; the image is re-parsed with the options the
    /// module was loaded with.
    ///
    /// Writing the module calls this first when bodies were skipped and never
    /// all read, so they are written back unchanged; to write a method without
    /// its body, clear it after calling this.
    pub fn load_all_bodies(&self) -> Result<usize> {
        self.load_all_bodies_with_options(self.load_options)
    }

    /// Like [`load_all_bodies`](Self::load_all_bodies) with explicit options for
    /// the re-parse.
    pub fn load_all_bodies_with_options(&self, options: ModuleLoadOptions) -> Result<usize> {
        if self.image.is_empty() {
            return Ok(0);
        }
        let current_methods = self.iter_methods().map(|m| m.key()).collect();
        let filled =
            self.with_body_loader(options, |loader| loader.reload_missing(&current_methods))?;
        self.bodies_unread.set(false);
        Ok(filled)
    }

    /// Reads the bodies loading skipped, unless
    /// [`load_all_bodies`](Self::load_all_bodies) already did. A body removed
    /// after that stays removed.
    pub(crate) fn load_unread_bodies(&self) -> Result<()> {
        if self.bodies_unread.get() {
            self.load_all_bodies()?;
        }
        Ok(())
    }

    /// (Re)loads one method's body from the original image, overwriting the
    /// current body. Returns whether a body was set (`false` for an abstract,
    /// extern or runtime method, a method not loaded from this module's image,
    /// or if this module was not loaded from an image). Use it to re-read a body after an edit, or to pull in a single
    /// body skipped by [`skip_method_bodies`](ModuleLoadOptions::skip_method_bodies).
    /// The method is matched to the row it was loaded from, whatever its
    /// [`rid`](Entry::rid) says now, and the image is re-parsed with the options
    /// the module was loaded with.
    pub fn load_body(&self, method: &Entry<Method>) -> Result<bool> {
        self.load_body_with_options(method, self.load_options)
    }

    /// Like [`load_body`](Self::load_body) with explicit options for the re-parse.
    pub fn load_body_with_options(
        &self,
        method: &Entry<Method>,
        options: ModuleLoadOptions,
    ) -> Result<bool> {
        if self.image.is_empty() {
            return Ok(false);
        }
        self.with_body_loader(options, |loader| loader.reload_one(method))
    }

    /// Re-parses this module's image — reusing its retained CLI header, so an
    /// image whose header was recovered still re-parses — and runs `f` against a
    /// loader whose tables hold this module's own entries, so resolved token
    /// operands point back at them. `options` configure the re-parse (heap
    /// tolerance and the table-row cap).
    fn with_body_loader<R>(
        &self,
        options: ModuleLoadOptions,
        f: impl FnOnce(&Loader) -> Result<R>,
    ) -> Result<R> {
        let image = crate::io::PEImage::load_bytes(&self.image)?;
        let metadata = Metadata::from_image_and_cor20(image, self.cor20.clone(), options.metadata)?;
        let loader = Loader::for_body_reload(&metadata, self, options)?;
        f(&loader)
    }
}
