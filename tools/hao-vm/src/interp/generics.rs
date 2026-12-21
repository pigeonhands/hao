//! Generic instantiation: the type arguments a frame runs under, and the
//! types its instructions name once those are filled in. A method of
//! `Box<T>` called on a `Box<int>` runs with `T` = `int`, so `default(T)` is
//! `0`, `box T` boxes an `int` and `Box<int>`'s statics are its own.

use hao::dotnet::entries::well_known::{TypeRegistry, WellKnown};
use hao::dotnet::entries::{
    AssemblyRef, Entry, MemberRef, MemberRefParent, Method, MethodDefOrRef, MethodSpec,
    ResolutionScope, TypeDef, TypeDefOrRef, TypeRef, TypeSpec,
};
use hao::dotnet::il::{Instruction, MemberToken, Operand};
use hao::dotnet::signature::{PrimitiveType, TypeSig};

use crate::value::{ObjectState, Value};

/// The type arguments a frame runs under: those of its method's declaring
/// type (`!n`) and of the method itself (`!!n`). Empty for a method that
/// isn't generic and isn't declared on a generic type.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Instantiation {
    /// The declaring type's arguments, `!0`, `!1`, ….
    pub type_args: Vec<TypeSig>,
    /// The method's own arguments, `!!0`, `!!1`, ….
    pub method_args: Vec<TypeSig>,
}

impl Instantiation {
    /// An instantiation with these arguments.
    pub fn new(type_args: Vec<TypeSig>, method_args: Vec<TypeSig>) -> Self {
        Self {
            type_args,
            method_args,
        }
    }

    /// Whether there are no type arguments at all.
    pub fn is_empty(&self) -> bool {
        self.type_args.is_empty() && self.method_args.is_empty()
    }

    /// `sig` with this instantiation's arguments in place of its generic
    /// parameters.
    pub fn resolve(&self, sig: &TypeSig) -> TypeSig {
        if self.is_empty() || !sig.is_open() {
            return sig.clone();
        }
        sig.instantiate(&self.type_args, &self.method_args)
    }

    /// The type a type token names here, as a token: itself, unless it is a
    /// type spec mentioning generic parameters. Then it is the type the
    /// arguments make: a class or value type by its own token, a primitive by
    /// a reference to its `System` type, and anything else (`List<int>`,
    /// `int[]`) by a type spec of its own.
    pub fn resolve_type(&self, ty: &TypeDefOrRef) -> TypeDefOrRef {
        let TypeDefOrRef::TypeSpec(spec) = ty else {
            return ty.clone();
        };
        let signature = spec.get().signature.clone();
        if self.is_empty() || !signature.is_open() {
            return ty.clone();
        }
        type_token(self.resolve(&signature))
    }

    /// `insn` with its token resolved, or `None` when it names nothing in
    /// terms of this instantiation's parameters. A type token resolves as
    /// [`resolve_type`](Self::resolve_type) does; a member of a constructed
    /// type (`List<!!0>::Add`) becomes the member of the type the arguments
    /// make, and a generic method's instantiation (`M<!0>`) is filled in. A
    /// handler of a BCL call then sees concrete type arguments, and a
    /// function pointer keeps the method it points to as it was made here.
    pub(crate) fn resolve_instruction(&self, insn: &Instruction) -> Option<Instruction> {
        if self.is_empty() {
            return None;
        }
        let Operand::Token(token) = &insn.operand else {
            return None;
        };
        let resolved = self.resolve_token(token)?;
        Some(Instruction::new(insn.opcode, Operand::Token(resolved)))
    }

    /// `token` resolved (see [`resolve_instruction`](Self::resolve_instruction)),
    /// or `None` when it names nothing open.
    fn resolve_token(&self, token: &MemberToken) -> Option<MemberToken> {
        match token {
            MemberToken::TypeSpec(spec) => {
                let ty = TypeDefOrRef::TypeSpec(spec.clone());
                let resolved = self.resolve_type(&ty);
                (resolved != ty).then(|| resolved.into())
            }
            MemberToken::MemberRef(r) => self.resolve_member_ref(r).map(MemberToken::MemberRef),
            MemberToken::MethodSpec(spec) => {
                let spec = spec.get();
                let method = match &spec.method {
                    MethodDefOrRef::MemberRef(r) => self.resolve_member_ref(r),
                    MethodDefOrRef::Method(_) => None,
                };
                let open = spec.instantiation.iter().any(TypeSig::is_open);
                if method.is_none() && !open {
                    return None;
                }
                Some(MemberToken::MethodSpec(Entry::new(MethodSpec {
                    method: method
                        .map(MethodDefOrRef::MemberRef)
                        .unwrap_or_else(|| spec.method.clone()),
                    instantiation: spec.instantiation.iter().map(|a| self.resolve(a)).collect(),
                    custom_attributes: Vec::new(),
                })))
            }
            _ => None,
        }
    }

    /// A member reference on an open constructed type, moved onto the type
    /// this instantiation makes of it. Its own signature stays as it is: it
    /// is written in terms of the type's parameters, not the frame's.
    fn resolve_member_ref(&self, member: &Entry<MemberRef>) -> Option<Entry<MemberRef>> {
        let member = member.get();
        let MemberRefParent::TypeSpec(spec) = &member.parent else {
            return None;
        };
        let signature = spec.get().signature.clone();
        if !signature.is_open() {
            return None;
        }
        Some(Entry::new(MemberRef {
            parent: MemberRefParent::TypeSpec(Entry::new(TypeSpec {
                signature: self.resolve(&signature),
                custom_attributes: Vec::new(),
            })),
            name: member.name.clone(),
            signature: member.signature.clone(),
            custom_attributes: Vec::new(),
        }))
    }

    /// The instantiation a call runs `callee` under. The declaring type's
    /// arguments come from the receiver when it is an object of a generic
    /// type (so an override declared on a generic base gets the base's
    /// arguments), and otherwise from the type the call names (`Box<int>`).
    /// The method's come from the call's method spec. Both are resolved
    /// through the `caller`'s own instantiation, so a `!0` passed on from a
    /// generic caller becomes the caller's argument.
    pub(crate) fn of_call(
        token: &MemberToken,
        callee: &Entry<Method>,
        caller: &Instantiation,
        receiver: Option<&Value>,
    ) -> Instantiation {
        let resolve_all =
            |args: &[TypeSig]| args.iter().map(|a| caller.resolve(a)).collect::<Vec<_>>();
        let (member, method_args) = match token {
            MemberToken::MethodSpec(spec) => {
                let spec = spec.get();
                (
                    method_token(spec.method.clone()),
                    resolve_all(&spec.instantiation),
                )
            }
            other => (other.clone(), Vec::new()),
        };
        let declaring = callee.get().declaring_type.upgrade();
        let from_receiver = declaring.as_ref().and_then(|declaring| {
            let object = receiver_object(receiver?)?;
            let object = object.borrow();
            type_args_on(declaring, &object)
        });
        let type_args = match from_receiver {
            Some(args) => args,
            None => match member_parent_args(&member) {
                Some(args) => resolve_all(&args),
                None => Vec::new(),
            },
        };
        Instantiation::new(type_args, method_args)
    }
}

/// A method spec's generic method, as a token of its own.
fn method_token(method: MethodDefOrRef) -> MemberToken {
    match method {
        MethodDefOrRef::Method(m) => MemberToken::Method(m),
        MethodDefOrRef::MemberRef(r) => MemberToken::MemberRef(r),
    }
}

/// The object a call's receiver is: an object, a boxed struct, or the
/// struct a pointer reaches is left to the frame.
fn receiver_object(receiver: &Value) -> Option<crate::value::Object> {
    match receiver {
        Value::Object(o) => Some(o.clone()),
        boxed => boxed.boxed_object().cloned(),
    }
}

/// The type arguments of a member reference's generic parent type
/// (`Box<int>` of `Box<int>::Get`).
fn member_parent_args(member: &MemberToken) -> Option<Vec<TypeSig>> {
    let MemberToken::MemberRef(r) = member else {
        return None;
    };
    let MemberRefParent::TypeSpec(spec) = &r.get().parent else {
        return None;
    };
    let args = match &spec.get().signature {
        TypeSig::GenericInst { args, .. } => Some(args.clone()),
        _ => None,
    };
    args
}

/// The type arguments `declaring` has in `object`'s type: the object's own
/// when `declaring` is its type, or those its type passes to a generic base
/// (`class IntBox : Box<int>`). `None` when `declaring` isn't one of its
/// types.
pub(crate) fn type_args_on(
    declaring: &Entry<TypeDef>,
    object: &ObjectState,
) -> Option<Vec<TypeSig>> {
    let mut ty = object.ty.clone();
    let mut args = object.type_args.clone();
    for _ in 0..64 {
        if &ty == declaring {
            return Some(args);
        }
        let base = ty.get().extends.clone()?;
        match base {
            TypeDefOrRef::TypeDef(def) => {
                ty = def;
                args = Vec::new();
            }
            TypeDefOrRef::TypeSpec(spec) => {
                let TypeSig::GenericInst {
                    generic,
                    args: base_args,
                } = spec.get().signature.clone()
                else {
                    return None;
                };
                let TypeDefOrRef::TypeDef(def) = generic.type_def_or_ref()?.clone() else {
                    return None;
                };
                args = base_args
                    .iter()
                    .map(|a| a.instantiate(&args, &[]))
                    .collect();
                ty = def;
            }
            TypeDefOrRef::TypeRef(_) => return None,
        }
    }
    None
}

/// A token for the type `sig` names (see [`Instantiation::resolve_type`]):
/// a class or value type by its own token, a primitive by a reference to its
/// `System` type in the assembly the catalog places it, and anything else by
/// a type spec of its own. The tokens it makes belong to no module: the run
/// uses them to tell types apart and never writes them.
pub(crate) fn type_token(sig: TypeSig) -> TypeDefOrRef {
    match sig {
        TypeSig::Class(t) | TypeSig::ValueType(t) => t,
        TypeSig::Primitive(p) => match primitive_type_ref(p) {
            Some(reference) => reference,
            None => type_spec(TypeSig::Primitive(p)),
        },
        other => type_spec(other),
    }
}

fn type_spec(signature: TypeSig) -> TypeDefOrRef {
    TypeDefOrRef::TypeSpec(Entry::new(TypeSpec {
        signature,
        custom_attributes: Vec::new(),
    }))
}

/// A reference to the `System` type a primitive names (`System.Int32` for
/// `int`), scoped to the catalog's assembly for it.
fn primitive_type_ref(primitive: PrimitiveType) -> Option<TypeDefOrRef> {
    let known = WellKnown::from_full_name("System", primitive.clr_name()?)?;
    let assembly = Entry::new(AssemblyRef {
        name: known.module().assembly_name().into(),
        ..Default::default()
    });
    Some(TypeDefOrRef::TypeRef(Entry::new(TypeRef::new(
        ResolutionScope::AssemblyRef(assembly),
        known.metadata_namespace(),
        known.metadata_name(),
    ))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_named_primitive_has_a_system_type_ref() {
        use PrimitiveType as P;
        for primitive in [
            P::Boolean,
            P::Char,
            P::I1,
            P::U1,
            P::I2,
            P::U2,
            P::I4,
            P::U4,
            P::I8,
            P::U8,
            P::R4,
            P::R8,
            P::String,
            P::TypedByRef,
            P::I,
            P::U,
            P::Object,
        ] {
            let TypeDefOrRef::TypeRef(reference) = type_token(TypeSig::Primitive(primitive)) else {
                panic!("{primitive:?} gave no type reference");
            };
            let reference = reference.get();
            assert_eq!(reference.namespace, "System");
            assert_eq!(Some(reference.name.as_str()), primitive.clr_name());
            assert!(reference.is_corlib() || reference.well_known().is_some());
        }
    }
}
