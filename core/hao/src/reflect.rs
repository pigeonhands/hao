//! Compile-time reflection, via [`facet`], for registering hao's types with an
//! external consumer such as a scripting runtime. Enabled by the `reflect`
//! feature (which also turns on `sync`).
//!
//! Every reflected type derives [`facet::Facet`], so a consumer never registers
//! them one by one: it starts from the shape in [`roots`] and walks that shape's
//! fields and variants (which reference other shapes) to reach every reflected
//! type transitively. The graph is cyclic — a method references its declaring
//! type, which lists the method again — but a shape describes a *type*, not a
//! value, so a walker that dedups by shape pointer terminates.
//!
//! The reflected surface is the modeled metadata graph reachable from
//! [`Module`]: its entries (types, methods, fields, ...),
//! signatures and IL. The raw metadata tables and the backing image bytes are
//! load/write details and are left out.
//!
//! Some types are deliberately [opaque](facet::Type::User) — they appear in the
//! graph as sized black boxes rather than exposing their contents:
//!
//! - **bitflags** sets ([`TypeAttributes`](crate::dotnet::md::streams::tables_stream::TypeAttributes),
//!   etc.): their flag names are `const`s, which no derive can surface. Read them
//!   through [`bitflags::Flags::FLAGS`], which gives each flag's name and value.
//! - The row-id cell on each [`Entry`](crate::dotnet::entries::Entry), an
//!   implementation detail of how entries track their original table row.

use facet::{Facet, Shape};

use crate::{
    dotnet::{
        entries::{
            well_known::{
                WellKnown, WellKnownField, WellKnownMethod, WellKnownModule, WellKnownNamespace,
            },
            ConstantValue, MemberAccessibility, TypeKind,
        },
        il::{InstructionFormat, ManagedMethod, MethodDebug, WrittenIlOffsets},
        module::{ModuleKind, ModuleLoadOptions, TargetRuntime},
        MetadataLoadOptions,
    },
    Module,
};

/// The reflected roots. Walking [`Module`]'s fields and variants reaches every
/// stored type; the others are computed views ([`ConstantValue`] from
/// [`Constant::decode`](crate::dotnet::entries::Constant::decode), [`TypeKind`]
/// from [`TypeDef::kind`](crate::dotnet::entries::TypeDef::kind)), a method
/// body's Portable PDB debug model ([`MethodDebug`], reachable through
/// [`MethodBody::debug`](crate::dotnet::il::MethodBody::debug) but listed so it
/// can be registered on its own), and the well-known catalog ([`WellKnown`]
/// types, whose namespace sub-enums the walk reaches through its variants, and
/// the [`WellKnownMethod`], [`WellKnownField`], [`WellKnownModule`] and
/// [`WellKnownNamespace`] vocabularies) that are not reachable from [`Module`],
/// so they are listed explicitly. The load-time option structs ([`ModuleLoadOptions`] and its
/// nested [`MetadataLoadOptions`]) are parameters, not part of the stored graph,
/// so they are listed here too for a consumer that wants to configure a load.
/// So are the other parameter and result types of the API: what
/// [`Module::new`] takes ([`ModuleKind`], [`TargetRuntime`]), a declared
/// accessibility ([`MemberAccessibility`]), the offsets a body is written
/// with ([`WrittenIlOffsets`]), how an instruction is formatted
/// ([`InstructionFormat`]) and a callable method of a managed body
/// ([`ManagedMethod`], with its [`CallKind`](crate::dotnet::il::CallKind)).
pub fn roots() -> &'static [&'static Shape] {
    &[
        <Module as Facet>::SHAPE,
        <ConstantValue as Facet>::SHAPE,
        <TypeKind as Facet>::SHAPE,
        <WellKnown as Facet>::SHAPE,
        <WellKnownMethod as Facet>::SHAPE,
        <WellKnownField as Facet>::SHAPE,
        <WellKnownModule as Facet>::SHAPE,
        <WellKnownNamespace as Facet>::SHAPE,
        <MethodDebug as Facet>::SHAPE,
        <ModuleLoadOptions as Facet>::SHAPE,
        <MetadataLoadOptions as Facet>::SHAPE,
        <ModuleKind as Facet>::SHAPE,
        <TargetRuntime as Facet>::SHAPE,
        <MemberAccessibility as Facet>::SHAPE,
        <WrittenIlOffsets as Facet>::SHAPE,
        <InstructionFormat as Facet>::SHAPE,
        <ManagedMethod as Facet>::SHAPE,
    ]
}
