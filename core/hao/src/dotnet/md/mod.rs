//! The raw ECMA-335 metadata, as stored in the file: the metadata root, its
//! streams, and the tables and heaps inside them.
//!
//! Most code wants [`Module`](crate::Module) and the entries in
//! [`crate::dotnet::entries`] instead, which are loaded from this layer and
//! link everything up: a type's methods, a method's signature, and so on. Here,
//! rows point at other rows and heaps by plain indexes that you follow yourself.
//! Use it to look at a file as stored (row counts, heap offsets, coded indexes),
//! or for the flag types the entries share, such as
//! [`TypeAttributes`](streams::tables_stream::TypeAttributes).
//!
//! - [`metadata_header`]: the metadata root and the headers locating each stream.
//! - [`streams`]: the heaps (`#Strings`, `#Blob`, `#GUID`, `#US`) and, in
//!   [`streams::tables_stream`], the tables.
//!
//! [`Metadata`](crate::dotnet::Metadata) parses an image down to this level:
//!
//! ```no_run
//! use hao::dotnet::Metadata;
//!
//! let bytes = std::fs::read("Example.dll").unwrap();
//! let metadata = Metadata::parse(&bytes).unwrap();
//! let streams = &metadata.metadata_streams;
//! let tables = &streams.tables_stream;
//!
//! // The Module table has one row. Its name is an offset into #Strings.
//! let module = tables.modules().unwrap().next().unwrap().unwrap();
//! let name = streams.strings_stream.read_string(module.name.0).unwrap();
//! println!("{name}: {} types", tables.header.table_locations.type_def.rows.0);
//! ```

mod calculator;
pub mod image_headers;
pub mod metadata_header;
pub mod pdb;
pub mod streams;
use bitflags::bitflags;

/// A raw metadata token: the table number in the high byte and the 1-based
/// row in the low 24 bits, as IL operands and reflection (`MemberInfo.MetadataToken`)
/// spell a member. `0x06000001` is row 1 of the MethodDef table.
///
/// [`Entry::token`](crate::dotnet::entries::Entry::token) gives the token an
/// entry was loaded from, and [`Module::lookup_token`](crate::Module::lookup_token)
/// the entry a token of the loaded image names, as a
/// [`MemberToken`](crate::dotnet::il::MemberToken).
///
/// ```
/// use hao::dotnet::md::MDToken;
///
/// let token = MDToken::new(MDToken::METHOD_DEF, 1);
/// assert_eq!(token.raw(), 0x0600_0001);
/// assert_eq!(MDToken::from(0x0200_0003).table(), MDToken::TYPE_DEF);
/// assert_eq!(MDToken::from(0x0200_0003).rid(), 3);
/// assert_eq!(token.to_string(), "0x06000001");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct MDToken(u32);

impl MDToken {
    /// The `Module` table.
    pub const MODULE: u8 = 0x00;
    /// The `TypeRef` table.
    pub const TYPE_REF: u8 = 0x01;
    /// The `TypeDef` table.
    pub const TYPE_DEF: u8 = 0x02;
    /// The `Field` table.
    pub const FIELD: u8 = 0x04;
    /// The `MethodDef` table.
    pub const METHOD_DEF: u8 = 0x06;
    /// The `Param` table.
    pub const PARAM: u8 = 0x08;
    /// The `MemberRef` table.
    pub const MEMBER_REF: u8 = 0x0A;
    /// The `StandAloneSig` table.
    pub const STAND_ALONE_SIG: u8 = 0x11;
    /// The `Event` table.
    pub const EVENT: u8 = 0x14;
    /// The `Property` table.
    pub const PROPERTY: u8 = 0x17;
    /// The `ModuleRef` table.
    pub const MODULE_REF: u8 = 0x1A;
    /// The `TypeSpec` table.
    pub const TYPE_SPEC: u8 = 0x1B;
    /// The `Assembly` table.
    pub const ASSEMBLY: u8 = 0x20;
    /// The `AssemblyRef` table.
    pub const ASSEMBLY_REF: u8 = 0x23;
    /// The `File` table.
    pub const FILE: u8 = 0x26;
    /// The `ExportedType` table.
    pub const EXPORTED_TYPE: u8 = 0x27;
    /// The `ManifestResource` table.
    pub const MANIFEST_RESOURCE: u8 = 0x28;
    /// The `GenericParam` table.
    pub const GENERIC_PARAM: u8 = 0x2A;
    /// The `MethodSpec` table.
    pub const METHOD_SPEC: u8 = 0x2B;
    /// Not a table: the `#US` heap, whose offsets `ldstr` operands carry.
    pub const USER_STRING: u8 = 0x70;

    /// The token of row `rid` (1-based; 0 is the null token) of `table`. Only
    /// the low 24 bits of `rid` fit.
    pub const fn new(table: u8, rid: u32) -> Self {
        Self(((table as u32) << 24) | (rid & 0x00FF_FFFF))
    }

    /// The table number, the high byte.
    pub const fn table(self) -> u8 {
        (self.0 >> 24) as u8
    }

    /// The 1-based row, the low 24 bits; 0 for a null token.
    pub const fn rid(self) -> u32 {
        self.0 & 0x00FF_FFFF
    }

    /// The token as the 32-bit value IL and reflection use.
    pub const fn raw(self) -> u32 {
        self.0
    }

    /// Whether this is a null token (row 0) of its table.
    pub const fn is_null(self) -> bool {
        self.rid() == 0
    }
}

impl From<u32> for MDToken {
    fn from(raw: u32) -> Self {
        Self(raw)
    }
}

impl From<MDToken> for u32 {
    fn from(token: MDToken) -> Self {
        token.0
    }
}

impl std::fmt::Display for MDToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#010x}", self.0)
    }
}

bitflags! {
    /// The tables stream header's `HeapSizes` byte (ECMA-335 §II.24.2.6), plus
    /// runtime-specific bits: mostly which heap indexes are 4 bytes wide.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
    #[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
    pub struct MDStreamFlags: u8 {
        /// `#Strings` offsets are 4 bytes instead of 2.
        const BigStrings = 1;
        /// `#GUID` indexes are 4 bytes instead of 2.
        const BigGUID = 2;
        /// `#Blob` offsets are 4 bytes instead of 2.
        const BigBlob = 4;
        /// Padding bit; not in ECMA-335, and has no effect on reading.
        const Padding = 8;
        /// The stream holds only Edit and Continue deltas. Not in ECMA-335.
        const DeltaOnly = 0x20;
        /// An extra 4-byte value follows the row counts. Not in ECMA-335.
        const ExtraData = 0x40;
        /// Some rows may be marked deleted. Not in ECMA-335.
        const HasDelete = 0x80;
    }
}
