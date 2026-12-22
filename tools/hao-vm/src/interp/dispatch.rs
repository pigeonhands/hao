//! Virtual dispatch: the method a `callvirt` runs is the override for the
//! receiver's own type, found through its base types, not the method the
//! token names.

use hao::dotnet::entries::{Entry, MemberRef, Method, MethodDefOrRef, TypeDef};
use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};
use hao::dotnet::signature::{MethodSig, SigComparer, TypeSig};
use hao::prelude::MethodFlags;

use super::RunCaches;
use crate::emul::Emulator;
use crate::value::Value;

/// The method a `callvirt` names.
struct Named {
    name: String,
    signature: MethodSig,
    /// The method itself, when it is defined in this module.
    def: Option<Entry<Method>>,
    /// Its declaring type, when that is defined in this module.
    owner: Option<Entry<TypeDef>>,
    /// The token, when it references the method (a BCL virtual, an interface
    /// method of another assembly).
    reference: Option<Entry<MemberRef>>,
    /// The type arguments of the instantiation the token names it on
    /// (`int` of `Base<int>::M`), which its signature's `!n` stand for.
    type_args: Vec<TypeSig>,
}

impl Named {
    fn of(token: &MemberToken) -> Option<Self> {
        match token {
            MemberToken::Method(m) => {
                let method = m.get();
                if method.is_static() || !method.flags.contains(MethodFlags::Virtual) {
                    return None;
                }
                Some(Named {
                    name: method.name.clone(),
                    signature: method.signature.clone(),
                    def: Some(m.clone()),
                    owner: method.declaring_type.upgrade(),
                    reference: None,
                    type_args: Vec::new(),
                })
            }
            MemberToken::MemberRef(r) => {
                let signature = token.method_sig()?;
                if !signature.has_this() {
                    return None;
                }
                // A reference to a method of an in-module type names its
                // definition, whose slot starts there.
                let def = r.get().resolve_method();
                let owner = def.as_ref().and_then(|d| d.get().declaring_type.upgrade());
                Some(Named {
                    name: r.get().name.clone(),
                    signature,
                    def,
                    owner,
                    reference: Some(r.clone()),
                    type_args: r.get().parent_type_args(),
                })
            }
            // An instantiation of a generic method: the method it
            // instantiates is the one overridden.
            MemberToken::MethodSpec(spec) => Named::of(&match &spec.get().method {
                MethodDefOrRef::Method(method) => MemberToken::Method(method.clone()),
                MethodDefOrRef::MemberRef(reference) => MemberToken::MemberRef(reference.clone()),
            }),
            MemberToken::TypeDef(_)
            | MemberToken::TypeRef(_)
            | MemberToken::TypeSpec(_)
            | MemberToken::Field(_) => None,
        }
    }

    /// The named method's signature with its type's parameters replaced by
    /// `type_args`, or by those of the instantiation the token names.
    fn signature_in(&self, owner_args: Option<&[TypeSig]>) -> MethodSig {
        let args = owner_args.unwrap_or(&self.type_args);
        instantiate_sig(&self.signature, args)
    }

    /// Whether `method`, declared on a type instantiated with `level_args`,
    /// has the named method's name and signature, comparing both after
    /// instantiating them (`M(int)` overrides `Base<int>`'s `M(!0)`).
    fn same_signature(&self, method: &Method, level_args: &[TypeSig], named: &MethodSig) -> bool {
        method.name == self.name
            && same_override_sig(&instantiate_sig(&method.signature, level_args), named)
    }

    /// Whether an explicit override (`.override`) declares this method.
    fn is_declared_by(&self, declaration: &MethodDefOrRef, named: &MethodSig) -> bool {
        match declaration {
            MethodDefOrRef::Method(m) => self.def.as_ref() == Some(m),
            MethodDefOrRef::MemberRef(r) => {
                if self.reference.as_ref() == Some(r) {
                    return true;
                }
                let declared = r.get();
                let Some(sig) = MemberToken::MemberRef(r.clone()).method_sig() else {
                    return false;
                };
                declared.name == self.name
                    && same_override_sig(
                        &instantiate_sig(&sig, &declared.parent_type_args()),
                        named,
                    )
            }
        }
    }
}

/// Whether two instantiated method signatures are the same, as an override
/// matches the method it overrides: by the types they name (a `TypeRef` is
/// the `TypeDef` it refers to), calling convention and generic arity.
fn same_override_sig(a: &MethodSig, b: &MethodSig) -> bool {
    SigComparer::default().eq_method_sig(a, b)
}

/// `sig` with its declaring type's parameters (`!n`) replaced by `type_args`.
fn instantiate_sig(sig: &MethodSig, type_args: &[TypeSig]) -> MethodSig {
    let open = sig.ret.is_open() || sig.params.iter().any(TypeSig::is_open);
    if type_args.is_empty() || !open {
        return sig.clone();
    }
    let mut sig = sig.clone();
    sig.ret = sig.ret.instantiate(type_args, &[]);
    for param in &mut sig.params {
        *param = param.instantiate(type_args, &[]);
    }
    sig
}

/// One type of a receiver's chain: the type, and the type arguments it is
/// instantiated with there (`[int]` for `Mid<T>` under `class Leaf : Mid<int>`).
struct Level {
    ty: Entry<TypeDef>,
    type_args: Vec<TypeSig>,
}

/// The receiver's type and its in-module base types, most derived first,
/// generic bases (`class NetInt : NetField<int>`) included, each with the
/// type arguments the receiver instantiates it with.
fn chain(ty: Entry<TypeDef>, type_args: Vec<TypeSig>) -> Vec<Level> {
    let bases: Vec<Level> = ty
        .base_types_of_instance(&type_args)
        .map(|(ty, type_args)| Level { ty, type_args })
        .collect();
    std::iter::once(Level { ty, type_args })
        .chain(bases)
        .collect()
}

/// The virtual method of `level` with the named method's name and
/// signature (`named`, already instantiated).
fn declared(level: &Level, named: &Named, signature: &MethodSig) -> Option<Entry<Method>> {
    level
        .ty
        .get()
        .methods
        .iter()
        .find(|m| {
            let m = m.get();
            !m.is_static()
                && m.flags.contains(MethodFlags::Virtual)
                && named.same_signature(&m, &level.type_args, signature)
        })
        .cloned()
}

/// The method body an explicit override (`.override`) on `level` gives the
/// named method.
fn explicit(level: &Level, named: &Named, signature: &MethodSig) -> Option<Entry<Method>> {
    level.ty.get().method_impls.iter().find_map(|i| {
        match (&i.body, named.is_declared_by(&i.declaration, signature)) {
            (MethodDefOrRef::Method(body), true) => Some(body.clone()),
            _ => None,
        }
    })
}

/// The override a `callvirt` reaches on an in-module receiver, when it isn't
/// the method the token names: an override in a derived type, an interface
/// method's implementation, or an in-module override of a BCL virtual
/// (`ToString`, `Exception.Message`).
///
/// On a boxed struct the method runs on the struct inside the box, so that
/// struct replaces the box as the receiver: a write through `this` changes
/// the boxed value.
pub(super) fn override_for(
    insn: &Instruction,
    emu: &mut Emulator,
    caches: &mut RunCaches,
) -> Option<Entry<Method>> {
    if insn.opcode != OpCode::Callvirt {
        return None;
    }
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    let depth = token.with_method_sig(|sig| sig.params.len())?;
    let receiver = emu.stack.len().checked_sub(depth + 1)?;
    let object = match &emu.stack[receiver] {
        Value::Object(object) => object,
        boxed => boxed.boxed_object()?,
    };
    let method = {
        let state = object.borrow();
        caches.override_of(&state.ty, &state.type_args, token, |ty, type_args| {
            resolve_on(token, ty, type_args)
        })?
    };
    if let Some(object) = emu.stack[receiver].boxed_object().cloned() {
        emu.stack[receiver] = Value::Object(object);
    }
    Some(method)
}

/// The in-module method `receiver` runs for the virtual `name` with these
/// parameter and return types: an override of a BCL virtual
/// (`ToString`, `Equals(object)`), found by name and signature. `None` when
/// the receiver's types don't override it.
pub(super) fn override_named(
    receiver: &Value,
    name: &str,
    params: &[TypeSig],
    ret: &TypeSig,
) -> Option<Entry<Method>> {
    let named = Named {
        name: name.to_owned(),
        signature: MethodSig::new_instance(ret.clone(), params.to_vec()),
        def: None,
        owner: None,
        reference: None,
        type_args: Vec::new(),
    };
    let (ty, type_args) = receiver_type(receiver)?;
    let signature = named.signature_in(None);
    chain(ty, type_args).iter().find_map(|level| {
        explicit(level, &named, &signature).or_else(|| declared(level, &named, &signature))
    })
}

/// The override of the method `token` names that `receiver` runs, when it
/// isn't that method (see [`override_for`]).
pub(super) fn resolve(token: &MemberToken, receiver: &Value) -> Option<Entry<Method>> {
    let (ty, type_args) = receiver_type(receiver)?;
    resolve_on(token, &ty, &type_args)
}

/// The type (and its type arguments) a virtual call dispatches on for
/// `receiver`: an object's, or that of the struct inside a box. `None` for
/// a value that isn't an object.
fn receiver_type(receiver: &Value) -> Option<(Entry<TypeDef>, Vec<TypeSig>)> {
    let object = match receiver {
        Value::Object(object) => object,
        boxed => boxed.boxed_object()?,
    };
    let state = object.borrow();
    Some((state.ty.clone(), state.type_args.clone()))
}

/// [`resolve`] for a receiver of type `ty` instantiated with `type_args`.
fn resolve_on(
    token: &MemberToken,
    ty: &Entry<TypeDef>,
    type_args: &[TypeSig],
) -> Option<Entry<Method>> {
    let named = Named::of(token)?;
    let types = chain(ty.clone(), type_args.to_vec());
    // Where the named method's slot starts: an override above it can't apply,
    // and a `newslot` method below it starts an unrelated slot. A method of a
    // type outside the chain (an interface, a BCL class) is implemented
    // anywhere in it.
    let root = named
        .owner
        .as_ref()
        .and_then(|owner| types.iter().position(|level| &level.ty == owner));
    // The named signature in the receiver's instantiation of its type, or in
    // the instantiation the token names when the type is outside the chain.
    let signature = named.signature_in(root.map(|root| types[root].type_args.as_slice()));
    let found = types.iter().enumerate().find_map(|(level, ty)| {
        if root.is_some_and(|root| level > root) {
            return None;
        }
        if let Some(body) = explicit(ty, &named, &signature) {
            return Some(body);
        }
        let method = declared(ty, &named, &signature)?;
        // A `newslot` method between this one and the named slot starts a
        // slot of its own, which this method overrides instead.
        let hidden = root.is_some_and(|root| {
            types[level..root]
                .iter()
                .filter_map(|t| declared(t, &named, &signature))
                .any(|m| m.get().flags.contains(MethodFlags::NewSlot))
        });
        (!hidden).then_some(method)
    })?;
    (named.def.as_ref() != Some(&found)).then_some(found)
}
