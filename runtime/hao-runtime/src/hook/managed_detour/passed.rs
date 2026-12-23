//! How a hooked method's arguments and result are passed, with the layout of
//! each struct: what the detour made for it has to repeat.

use native::{DataModel, Signature, Struct, Type};

use crate::backend::RuntimeBackend;
use crate::native_signature::{
    native_type, signature_of, DescribedMethod, DescribedType, LayoutKind, MAX_NESTING,
};
use crate::{Error, Result};

/// How a value is passed.
#[derive(Debug, Clone)]
pub(in crate::hook) enum Passed {
    /// `void`: no value (a return type only).
    Nothing,
    Boolean,
    /// Another primitive, or an enum of that underlying type.
    Primitive(Type),
    /// An object reference.
    Object,
    /// A `ref`, `in` or `out`, or a struct method's `this`.
    ByRef,
    /// An unmanaged pointer.
    Pointer,
    Struct(StructShape),
}

/// A struct, with what decides how the runtime lays it out and passes it.
#[derive(Debug, Clone)]
pub(in crate::hook) struct StructShape {
    pub(in crate::hook) name: String,
    pub(super) layout: StructLayout,
    pub(super) native: Struct,
}

#[derive(Debug, Clone)]
pub(super) enum StructLayout {
    /// One the runtime knows by name (`Int128`): no other struct is passed
    /// as it is.
    ByName,
    /// Each field at its offset, in declared order.
    Fields {
        declared: LayoutKind,
        fields: Vec<(usize, Passed)>,
    },
}

impl StructShape {
    fn holds(&self, what: impl Fn(&Passed) -> bool + Copy) -> bool {
        match &self.layout {
            StructLayout::ByName => false,
            StructLayout::Fields { fields, .. } => fields.iter().any(|(_, field)| match field {
                Passed::Struct(nested) => nested.holds(what),
                field => what(field),
            }),
        }
    }

    /// Whether a `ref` is among its fields, or their fields, which only a `ref struct` can have.
    pub(super) fn holds_refs(&self) -> bool {
        self.holds(|field| matches!(field, Passed::ByRef))
    }

    fn is_laid_out_as(&self, other: &Self) -> bool {
        let size = |shape: &Self| shape.native.layout(DataModel::host()).size;
        size(self) == size(other)
            && match (&self.layout, &other.layout) {
                (StructLayout::ByName, StructLayout::ByName) => self.name == other.name,
                (
                    StructLayout::Fields { declared, fields },
                    StructLayout::Fields {
                        declared: other_declared,
                        fields: other_fields,
                    },
                ) => {
                    declared == other_declared
                        && fields.len() == other_fields.len()
                        && fields
                            .iter()
                            .zip(other_fields)
                            .all(|((at, one), (other_at, other))| {
                                at == other_at && one.is_passed_as(other)
                            })
                }
                (StructLayout::ByName, StructLayout::Fields { .. })
                | (StructLayout::Fields { .. }, StructLayout::ByName) => false,
            }
    }
}

impl Passed {
    fn read(backend: &dyn RuntimeBackend, ty: &DescribedType, depth: usize) -> Result<Self> {
        Ok(match ty {
            DescribedType::Void => Self::Nothing,
            DescribedType::Boolean => Self::Boolean,
            DescribedType::Primitive(primitive) => Self::Primitive(primitive.clone()),
            DescribedType::Object => Self::Object,
            DescribedType::ByRef => Self::ByRef,
            DescribedType::Pointer => Self::Pointer,
            DescribedType::NotNative { type_name, reason } => {
                return Err(Error::Other(format!(
                    "`{type_name}` has no native type: {reason}"
                )));
            }
            DescribedType::Struct(handle) => {
                let described = backend.describe_struct(*handle)?;
                let native = match native_type(backend, ty, depth)? {
                    Type::Struct(native) => native,
                    other => unreachable!("a struct's native type is {other:?}"),
                };
                let by_name =
                    hao::dotnet::native_signature::runtime_defined_struct(&described.name)
                        .is_some();
                let layout = if by_name {
                    StructLayout::ByName
                } else {
                    if depth > MAX_NESTING {
                        return Err(Error::Other(format!(
                            "the fields of `{}` nest too deeply",
                            described.name
                        )));
                    }
                    StructLayout::Fields {
                        declared: described.declared.unwrap_or(LayoutKind::Auto),
                        fields: described
                            .fields
                            .iter()
                            .map(|(at, field)| Ok((*at, Self::read(backend, field, depth + 1)?)))
                            .collect::<Result<_>>()?,
                    }
                };
                Self::Struct(StructShape {
                    name: described.name,
                    layout,
                    native,
                })
            }
        })
    }

    /// Whether the runtime passes the two alike, and finds the same
    /// references in them.
    fn is_passed_as(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Nothing, Self::Nothing)
            | (Self::Boolean, Self::Boolean)
            | (Self::Object, Self::Object)
            | (Self::ByRef, Self::ByRef) => true,
            // A pointer is declared as a `nint` in the copy.
            (one, other) if one.is_word() && other.is_word() => true,
            (Self::Primitive(one), Self::Primitive(other)) => one == other,
            (Self::Struct(one), Self::Struct(other)) => one.is_laid_out_as(other),
            (
                Self::Nothing
                | Self::Boolean
                | Self::Primitive(_)
                | Self::Object
                | Self::ByRef
                | Self::Pointer
                | Self::Struct(_),
                _,
            ) => false,
        }
    }

    /// How many bytes it takes, or its address does for a struct.
    pub(super) fn slot_size(&self) -> usize {
        match self {
            Self::Nothing => 0,
            Self::Boolean => 1,
            Self::Primitive(primitive) => primitive.size(),
            Self::Object | Self::ByRef | Self::Pointer | Self::Struct(_) => size_of::<usize>(),
        }
    }

    /// Whether it is a struct with an object or a `ref` in it, whose bytes
    /// are only right until the collector runs.
    pub(super) fn is_struct_with_references(&self) -> bool {
        matches!(self, Self::Struct(shape)
            if shape.holds(|field| matches!(field, Self::Object | Self::ByRef)))
    }

    fn is_word(&self) -> bool {
        matches!(self, Self::Pointer)
            || matches!(self, Self::Primitive(ty) if *ty == Type::isize() || *ty == Type::usize())
    }
}

/// A hooked method's signature.
#[derive(Debug, Clone)]
pub(in crate::hook) struct HookedSignature {
    /// The arguments, the instance first for an instance method.
    pub(in crate::hook) args: Vec<Passed>,
    /// Whether the first argument is `this`. A hidden pointer to return a
    /// struct through goes after `this`, and before any other argument.
    pub(in crate::hook) has_this: bool,
    pub(in crate::hook) returns: Passed,
    pub(in crate::hook) native: Signature,
}

impl HookedSignature {
    pub(in crate::hook) fn read(
        backend: &dyn RuntimeBackend,
        method: &DescribedMethod,
    ) -> Result<Self> {
        let instance = (!method.is_static).then_some(if method.is_of_a_struct {
            Passed::ByRef
        } else {
            Passed::Object
        });
        let declared = method
            .parameters
            .iter()
            .map(|parameter| Passed::read(backend, parameter, 0));
        Ok(Self {
            has_this: instance.is_some(),
            args: instance
                .into_iter()
                .map(Ok)
                .chain(declared)
                .collect::<Result<_>>()?,
            returns: Passed::read(backend, &method.returns, 0)?,
            native: signature_of(backend, method)?,
        })
    }

    /// What `detour`, the signature of the method made to stand in for
    /// this one, passes differently, if anything.
    pub(super) fn difference(&self, detour: &Self) -> Option<String> {
        if self.args.len() != detour.args.len() {
            return Some("the number of arguments".to_owned());
        }
        if self.has_this != detour.has_this {
            return Some("`this`".to_owned());
        }
        let differs = |(one, other): (&Passed, &Passed)| !one.is_passed_as(other);
        self.args
            .iter()
            .zip(&detour.args)
            .position(differs)
            .map(|index| format!("argument {index} ({:?})", self.native.args()[index]))
            .or_else(|| {
                differs((&self.returns, &detour.returns))
                    .then(|| format!("the result ({:?})", self.native.ret()))
            })
    }
}
