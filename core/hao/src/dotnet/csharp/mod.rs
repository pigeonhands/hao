//! Writes entries as C#-like source. Only declarations are produced; method
//! bodies can optionally be listed as IL comments.
//!
//! Anything implementing [`WriteCSharp`] (types, members, signatures, a whole
//! [`Module`]) has [`to_csharp`](WriteCSharp::to_csharp) and a
//! [`csharp`](WriteCSharp::csharp) `Display` adapter:
//!
//! ```
//! use hao::dotnet::csharp::WriteCSharp;
//! use hao::prelude::{well_known::SystemType, *};
//!
//! let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
//! let object = module.corlib_type(SystemType::Object).unwrap();
//! let ty = module.add_type(TypeDef::new(TypeAttributes::Public, "Demo", "Point", Some(object)));
//! ty.add_field(Field::new(FieldFlags::Public, "X", FieldSig { ty: TypeSig::INT32 }));
//!
//! assert_eq!(TypeSig::sz_array(TypeSig::INT32).to_csharp(), "int[]");
//! println!("{}", ty.csharp());
//! assert!(module.to_csharp().contains("public int X;"));
//! ```
//!
//! For a loaded assembly, [`Module::to_csharp_with`] with
//! [`CSharpOptions::bodies`] decompiles every method body to pseudo-C#
//! (see [`Method::decompile`](crate::dotnet::entries::Method::decompile)),
//! and [`CSharpOptions::il_bodies`] lists their IL instead.
//! [`CSharpWriter::spanned`] also records what each name and keyword is, for
//! highlighting and navigation.

mod decompile;
mod generics;
mod identifiers;
mod il;
mod members;
mod modifiers;
mod spans;
mod type_decl;
mod type_names;
mod writer;

pub use decompile::DecompileError;
pub use spans::{to_spanned, Decompiled, Span, SpanKind, SpanTarget, StatementMap};

pub use writer::CSharpWriter;

use members::write_method;
use writer::ToCSharpWith;

use std::fmt::{self, Write};

use crate::{dotnet::entries::*, Module};

/// What [`CSharpWriter`] includes. The default is short type names and no
/// method bodies.
#[derive(Debug, Clone, Default)]
pub struct CSharpOptions {
    /// Write type names with their namespace.
    pub full_names: bool,
    /// List method bodies as IL comments.
    pub il_bodies: bool,
    /// Decompile method bodies to pseudo-C# (off by default: only
    /// declarations, or IL with [`il_bodies`](Self::il_bodies)). A body that
    /// can't be decompiled is written as a comment saying why, followed by its
    /// IL when `il_bodies` is also set.
    pub bodies: bool,
    /// Opening braces at the end of the line (`if (x) {`) and closing ones
    /// joined to what follows (`} else {`), rather than each on its own line.
    pub compact: bool,
}

/// Something that can be written as C#: types, methods, fields, properties,
/// events, signatures, method bodies (as IL comments) and whole modules.
///
/// Implemented for the entries themselves and for [`Entry`] handles to them.
pub trait WriteCSharp {
    /// Writes `self` to `w`, using its options and generic context.
    fn write_csharp<W: Write>(&self, w: &mut CSharpWriter<'_, W>) -> fmt::Result;

    /// `self` as C#, with default options.
    fn to_csharp(&self) -> String {
        let mut w = CSharpWriter::new(String::new());
        let _ = self.write_csharp(&mut w);
        w.into_inner()
    }

    /// A [`Display`](fmt::Display) adapter.
    fn csharp(&self) -> CSharp<'_, Self> {
        CSharp(self)
    }
}

/// Displays a value as C#; returned by [`WriteCSharp::csharp`].
pub struct CSharp<'a, T: ?Sized>(&'a T);

impl<T: WriteCSharp + ?Sized> fmt::Display for CSharp<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.write_csharp(&mut CSharpWriter::new(f))
    }
}

impl<T: WriteCSharp> WriteCSharp for Entry<T> {
    fn write_csharp<W: Write>(&self, w: &mut CSharpWriter<'_, W>) -> fmt::Result {
        self.get().write_csharp(w)
    }
}

impl Module {
    /// Every type in the module as C#, grouped by namespace.
    pub fn to_csharp(&self) -> String {
        self.to_csharp_with(CSharpOptions::default())
    }

    /// [`to_csharp`](Self::to_csharp) with `options`, e.g. to include IL or
    /// decompiled bodies.
    pub fn to_csharp_with(&self, options: CSharpOptions) -> String {
        // Carry the module into the writer so custom-attribute arguments decode
        // and render (`[Attr(1, 2)]`).
        let mut w = CSharpWriter::with_options(String::new(), options).with_module(self);
        let _ = self.write_csharp(&mut w);
        w.into_inner()
    }
}

impl TypeDef {
    /// The type as C# with `options`, e.g. with decompiled method bodies.
    pub fn to_csharp_with(&self, options: CSharpOptions) -> String {
        let mut w = CSharpWriter::with_options(String::new(), options);
        let _ = self.write_csharp(&mut w);
        w.into_inner()
    }
}
