//! Bitflag column types of the metadata tables: the `Flags` columns of
//! TypeDef, Field, MethodDef, Param, Event, Property, MethodSemantics, ImplMap,
//! Assembly, File, ManifestResource and GenericParam rows (ECMA-335 §II.23.1).

use bitflags::bitflags;

bitflags! {
    /// Flags of a TypeDef or ExportedType row (ECMA-335 §II.23.1.15): visibility,
    /// layout, class or interface, and interop string format.
    ///
    /// Masked groups (visibility, layout, ...) are values, not bits: compare
    /// `flags & TypeAttributes::VisibilityMask` against a value instead of using
    /// `contains`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
    #[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
    pub struct TypeAttributes: u32 {
        /// Mask for the visibility values, `NotPublic` to `NestedFamORAssem`.
        const VisibilityMask = 0x00000007;
        /// Top-level, not visible outside the assembly (`internal`).
        const NotPublic = 0x00000000;
        /// Top-level, visible outside the assembly.
        const Public = 0x00000001;
        /// Nested, `public`.
        const NestedPublic = 0x00000002;
        /// Nested, `private`.
        const NestedPrivate = 0x00000003;
        /// Nested, `protected`.
        const NestedFamily = 0x00000004;
        /// Nested, `internal`.
        const NestedAssembly = 0x00000005;
        /// Nested, `private protected`.
        const NestedFamANDAssem = 0x00000006;
        /// Nested, `protected internal`.
        const NestedFamORAssem = 0x00000007;

        /// Mask for the field layout values.
        const LayoutMask = 0x00000018;
        /// The runtime picks the field layout.
        const AutoLayout = 0x00000000;
        /// Fields are laid out in declaration order.
        const SequentialLayout = 0x00000008;
        /// Field offsets are given explicitly, in the FieldLayout table.
        const ExplicitLayout = 0x00000010;

        /// Mask for class or interface.
        const ClassSemanticsMask = 0x00000060;
        /// A class or value type.
        const Class = 0x00000000;
        /// An interface.
        const Interface = 0x00000020;

        /// Can't be instantiated.
        const Abstract = 0x00000080;
        /// Can't be inherited from.
        const Sealed = 0x00000100;
        /// The name has a special meaning, described by the name.
        const SpecialName = 0x00000400;

        /// Imported from a COM type library.
        const Import = 0x00001000;
        /// Can be serialized (`[Serializable]`).
        const Serializable = 0x00002000;

        /// Mask for how `LPTSTR` strings are marshalled.
        const StringFormatMask = 0x00030000;
        /// Strings marshal as ANSI.
        const AnsiClass = 0x00000000;
        /// Strings marshal as UTF-16.
        const UnicodeClass = 0x00010000;
        /// The platform picks how strings marshal.
        const AutoClass = 0x00020000;
        /// Strings use a non-standard encoding, given by `CustomFormatMask`.
        const CustomFormatClass = 0x00030000;
        /// Mask for the non-standard string encoding; its meaning is unspecified.
        const CustomFormatMask = 0x00C00000;

        /// The type initializer may run any time before the first static field
        /// access, rather than exactly at it.
        const BeforeFieldInit = 0x00100000;
        /// On an ExportedType: a type forwarder to another assembly.
        const Forwarder = 0x00200000;

        /// Mask for the flags reserved for the runtime.
        const ReservedMask = 0x00040800;
        /// The runtime checks the name's encoding.
        const RTSpecialName = 0x00000800;
        /// Has declarative security (DeclSecurity rows).
        const HasSecurity = 0x00040000;
    }
}

bitflags! {
    /// Flags of a Field row (ECMA-335 §II.23.1.5): accessibility, `static`,
    /// `readonly`, `const` and where extra data about the field is.
    ///
    /// The accessibility values are not bits: compare
    /// `flags & FieldFlags::FieldAccessMask` against one.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
    #[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
    pub struct FieldFlags: u16 {
        /// Mask for the accessibility values.
        const FieldAccessMask = 0x0007;
        /// Can't be referenced; compiler-controlled.
        const PrivateScope = 0x0000;
        /// `private`: only the declaring type.
        const Private = 0x0001;
        /// `private protected`: subtypes in this assembly.
        const FamANDAssem = 0x0002;
        /// `internal`: anything in this assembly.
        const Assembly = 0x0003;
        /// `protected`: the declaring type and its subtypes.
        const Family = 0x0004;
        /// `protected internal`: subtypes anywhere, plus this assembly.
        const FamORAssem = 0x0005;
        /// `public`.
        const Public = 0x0006;

        /// One per type rather than one per instance.
        const Static = 0x0010;
        /// Only set by a constructor (`readonly`).
        const InitOnly = 0x0020;
        /// A compile-time constant (`const`); the value is in the Constant table.
        const Literal = 0x0040;
        /// Skipped when the type is serialized (`[NonSerialized]`).
        const NotSerialized = 0x0080;

        /// The name has a special meaning, described by the name.
        const SpecialName = 0x0200;

        /// Implemented through P/Invoke (ImplMap table).
        const PinvokeImpl = 0x2000;

        /// Mask for the flags reserved for the runtime.
        const ReservedMask = 0x9500;
        /// The runtime checks the name's encoding.
        const RTSpecialName = 0x0400;
        /// Has marshalling info (FieldMarshal table).
        const HasFieldMarshal = 0x1000;
        /// Has a default value (Constant table).
        const HasDefault = 0x8000;
        /// Has initial data in the image (FieldRVA table), e.g. an array initializer.
        const HasFieldRVA = 0x0100;
    }
}

bitflags! {
    /// Implementation flags of a MethodDef row (ECMA-335 §II.23.1.11): what kind of
    /// code the body is, and how the runtime treats it.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
    #[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
    pub struct MethodImplFlags: u16 {
        /// Mask for the code type values.
        const CodeTypeMask = 0x0003;
        /// The body is CIL.
        const IL = 0x0000;
        /// The body is native code.
        const Native = 0x0001;
        /// Optimized CIL; reserved, shouldn't be set.
        const OPTIL = 0x0002;
        /// The runtime provides the body, e.g. a delegate's `Invoke`.
        const Runtime = 0x0003;

        /// Mask for managed or unmanaged.
        const ManagedMask = 0x0004;
        /// The body is unmanaged code.
        const Unmanaged = 0x0004;
        /// The body is managed code.
        const Managed = 0x0000;

        /// Declared here but defined elsewhere; used when merging modules.
        const ForwardRef = 0x0010;
        /// The signature is exported as is, without HRESULT conversion.
        const PreserveSig = 0x0080;

        /// Implemented inside the runtime (`[MethodImpl(InternalCall)]`).
        const InternalCall = 0x1000;

        /// The body holds a lock while it runs (`[MethodImpl(Synchronized)]`).
        const Synchronized = 0x0020;
        /// Must not be inlined.
        const NoInlining = 0x0008;
        /// Range check value, not a flag.
        const MaxMethodImplVal = 0xffff;
    }
}

bitflags! {
    /// Flags of a MethodDef row (ECMA-335 §II.23.1.10): accessibility, `static`,
    /// `virtual`, vtable layout and interop.
    ///
    /// The accessibility and vtable layout values are not bits: compare
    /// `flags & MethodFlags::MemberAccessMask` against one.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
    #[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
    pub struct MethodFlags: u16 {
        /// Mask for the accessibility values.
        const MemberAccessMask = 0x0007;
        /// Can't be referenced; compiler-controlled.
        const PrivateScope = 0x0000;
        /// `private`: only the declaring type.
        const Private = 0x0001;
        /// `private protected`: subtypes in this assembly.
        const FamANDAssem = 0x0002;
        /// `internal`: anything in this assembly.
        const Assem = 0x0003;
        /// `protected`: the declaring type and its subtypes.
        const Family = 0x0004;
        /// `protected internal`: subtypes anywhere, plus this assembly.
        const FamORAssem = 0x0005;
        /// `public`.
        const Public = 0x0006;

        /// Has no `this`; called on the type.
        const Static = 0x0010;
        /// Can't be overridden (`sealed override`).
        const Final = 0x0020;
        /// Dispatched through the vtable.
        const Virtual = 0x0040;
        /// Hides base methods by name and signature, not by name alone.
        const HideBySig = 0x0080;

        /// Mask for the vtable slot values.
        const VtableLayoutMask = 0x0100;
        /// Reuses the base method's vtable slot, overriding it. The default.
        const ReuseSlot = 0x0000;
        /// Gets a new vtable slot (`new virtual`).
        const NewSlot = 0x0100;

        /// Can only be overridden where it is also accessible.
        const CheckAccessOnOverride = 0x0200;
        /// Has no body.
        const Abstract = 0x0400;
        /// The name has a special meaning, e.g. property accessors and operators.
        const SpecialName = 0x0800;

        /// Implemented through P/Invoke (ImplMap table).
        const PinvokeImpl = 0x2000;
        /// Exported to unmanaged code through a thunk.
        const UnmanagedExport = 0x0008;

        /// Mask for the flags reserved for the runtime.
        const ReservedMask = 0xd000;
        /// The runtime checks the name, as for `.ctor` and `.cctor`.
        const RTSpecialName = 0x1000;
        /// Has declarative security (DeclSecurity rows).
        const HasSecurity = 0x4000;
        /// Calls another method that has security code.
        const RequireSecObject = 0x8000;
    }
}

bitflags! {
    /// Flags of a Param row (ECMA-335 §II.23.1.13).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
    #[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
    pub struct ParamFlags: u16 {
        /// An input parameter (`[In]`).
        const In = 0x0001;
        /// An output parameter (`[Out]`, as on `out`).
        const Out = 0x0002;
        /// Optional (`[Optional]`).
        const Optional = 0x0010;

        /// Mask for the flags reserved for the runtime.
        const ReservedMask = 0xf000;
        /// Has a default value (Constant table).
        const HasDefault = 0x1000;
        /// Has marshalling info (FieldMarshal table).
        const HasFieldMarshal = 0x2000;

        /// Bits ECMA-335 leaves unused.
        const Unused = 0xcfe0;
    }
}

bitflags! {
    /// Flags of an Event row (ECMA-335 §II.23.1.4).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
    #[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
    pub struct EventFlags: u16 {
        /// The name has a special meaning, described by the name.
        const SpecialName = 0x0200;

        /// Mask for the flags reserved for the runtime.
        const ReservedMask = 0x0400;
        /// The runtime checks the name's encoding.
        const RTSpecialName = 0x0400;
    }
}

bitflags! {
    /// Flags of a Property row (ECMA-335 §II.23.1.14).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
    #[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
    pub struct PropertyFlags: u16 {
        /// The name has a special meaning, described by the name.
        const SpecialName = 0x0200;

        /// Mask for the flags reserved for the runtime.
        const ReservedMask = 0xf400;
        /// The runtime checks the name's encoding.
        const RTSpecialName = 0x0400;
        /// Has a default value (Constant table).
        const HasDefault = 0x1000;

        /// Bits ECMA-335 leaves unused.
        const Unused = 0xe9ff;
    }
}

bitflags! {
    /// The role of a method in a MethodSemantics row (ECMA-335 §II.23.1.12).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
    #[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
    pub struct MethodSemanticsFlags: u16 {
        /// The property's setter.
        const Setter = 0x0001;
        /// The property's getter.
        const Getter = 0x0002;
        /// Another method of the property or event.
        const Other = 0x0004;
        /// The event's `add` method.
        const AddOn = 0x0008;
        /// The event's `remove` method.
        const RemoveOn = 0x0010;
        /// The event's `raise` method.
        const Fire = 0x0020;
    }
}

bitflags! {
    /// Flags of an ImplMap row (ECMA-335 §II.23.1.8): how a P/Invoke call finds
    /// its native function and marshals strings.
    ///
    /// The masked groups are values, not bits: compare
    /// `flags & PInvokeMapFlags::CharSetMask` against one.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
    #[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
    pub struct PInvokeMapFlags: u16 {
        /// Use the name exactly as given; don't try `A`/`W` suffixed names.
        const NoMangle = 0x0001;

        /// Mask for the character set values.
        const CharSetMask = 0x0006;
        /// Character set not specified.
        const CharSetNotSpec = 0x0000;
        /// Strings marshal as ANSI.
        const CharSetAnsi = 0x0002;
        /// Strings marshal as UTF-16.
        const CharSetUnicode = 0x0004;
        /// The platform picks the character set.
        const CharSetAuto = 0x0006;

        /// Best-fit mapping as the assembly specifies.
        const BestFitUseAssem = 0x0000;
        /// Map unmappable characters to close matches.
        const BestFitEnabled = 0x0010;
        /// Don't map unmappable characters to close matches.
        const BestFitDisabled = 0x0020;
        /// Mask for the best-fit values.
        const BestFitMask = 0x0030;

        /// Throw on unmappable characters as the assembly specifies.
        const ThrowOnUnmappableCharUseAssem = 0x0000;
        /// Throw on unmappable characters.
        const ThrowOnUnmappableCharEnabled = 0x1000;
        /// Don't throw on unmappable characters.
        const ThrowOnUnmappableCharDisabled = 0x2000;
        /// Mask for the throw-on-unmappable values.
        const ThrowOnUnmappableCharMask = 0x3000;

        /// The native function sets the last error (`SetLastError = true`).
        const SupportsLastError = 0x0040;

        /// Mask for the calling convention values.
        const CallConvMask = 0x0700;
        /// The platform's default calling convention.
        const CallConvWinapi = 0x0100;
        /// `cdecl`.
        const CallConvCdecl = 0x0200;
        /// `stdcall`.
        const CallConvStdcall = 0x0300;
        /// `thiscall`.
        const CallConvThiscall = 0x0400;
        /// `fastcall`.
        const CallConvFastcall = 0x0500;

        /// Range check value, not a flag.
        const MaxValue = 0xFFFF;
    }
}

bitflags! {
    /// Flags of an Assembly or AssemblyRef row (ECMA-335 §II.23.1.2).
    ///
    /// The processor architecture (`PA_*`) is a value under `PA_Mask`, not bits.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
    #[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
    pub struct AssemblyFlags: u32 {
        /// The row holds the full public key, not its token.
        const PublicKey = 0x0001;

        /// Processor architecture not specified.
        const PA_None = 0x0000;
        /// Processor neutral (AnyCPU).
        const PA_MSIL = 0x0010;
        /// x86.
        const PA_x86 = 0x0020;
        /// Itanium.
        const PA_IA64 = 0x0030;
        /// x64.
        const PA_AMD64 = 0x0040;
        /// The architecture bits are set and carry over to AssemblyRef rows.
        const PA_Specified = 0x0080;
        /// Mask for the processor architecture value.
        const PA_Mask = 0x0070;
        /// Mask for the processor architecture value plus `PA_Specified`.
        const PA_FullMask = 0x00F0;
        /// Not a flag: shift from the architecture bits to an index.
        const PA_Shift = 0x0004;

        /// JIT tracking on (from `DebuggableAttribute`).
        const EnableJITcompileTracking = 0x8000;
        /// JIT optimizations off (from `DebuggableAttribute`).
        const DisableJITcompileOptimizer = 0x4000;

        /// Can be retargeted at runtime to an assembly from another publisher.
        const Retargetable = 0x0100;
    }
}

bitflags! {
    /// Flags of a File row (ECMA-335 §II.23.1.6).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
    #[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
    pub struct FileFlags: u32 {
        /// Has metadata (a module). This is 0, so test for `ContainsNoMetaData`
        /// instead.
        const ContainsMetaData = 0x0000;
        /// Has no metadata: a resource or other file.
        const ContainsNoMetaData = 0x0001;
    }
}

bitflags! {
    /// Flags of a ManifestResource row (ECMA-335 §II.23.1.9).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
    #[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
    pub struct ManifestResourceFlags: u32 {
        /// Mask for the visibility values.
        const VisibilityMask = 0x0007;
        /// Exported from the assembly.
        const Public = 0x0001;
        /// Private to the assembly.
        const Private = 0x0002;
    }
}

bitflags! {
    /// Flags of a GenericParam row (ECMA-335 §II.23.1.7): variance and special
    /// constraints.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
    #[cfg_attr(feature = "reflect", derive(facet::Facet), facet(opaque))]
    pub struct GenericParamFlags: u16 {
        /// Mask for the variance values. Only interface and delegate parameters vary.
        const VarianceMask = 0x0003;
        /// Invariant.
        const NonVariant = 0x0000;
        /// Covariant (`out T`).
        const Covariant = 0x0001;
        /// Contravariant (`in T`).
        const Contravariant = 0x0002;

        /// Mask for the special constraints.
        const SpecialConstraintMask = 0x001C;
        /// No special constraint.
        const NoSpecialConstraint = 0x0000;
        /// Must be a reference type (`where T : class`).
        const ReferenceTypeConstraint = 0x0004;
        /// Must be a non-nullable value type (`where T : struct`).
        const NotNullableValueTypeConstraint = 0x0008;
        /// Must have a public parameterless constructor (`where T : new()`).
        const DefaultConstructorConstraint = 0x0010;
    }
}
