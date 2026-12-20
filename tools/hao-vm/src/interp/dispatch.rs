//! Virtual dispatch: the method a `callvirt` runs is the override for the
//! receiver's own type, found through its base types, not the method the
//! token names.

use hao::dotnet::entries::{Entry, MemberRef, Method, MethodDefOrRef, TypeDef, TypeDefOrRef};
use hao::dotnet::il::{Instruction, MemberToken, OpCode, Operand};
use hao::dotnet::signature::{MethodSig, TypeSig};
use hao::prelude::MethodFlags;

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
                })
            }
            MemberToken::MemberRef(r) => {
                let signature = token.method_sig()?.clone();
                if !signature.has_this() {
                    return None;
                }
                Some(Named {
                    name: r.get().name.clone(),
                    signature,
                    def: None,
                    owner: None,
                    reference: Some(r.clone()),
                })
            }
            _ => None,
        }
    }

    fn same_signature(&self, method: &Method) -> bool {
        method.name == self.name
            && method.signature.params == self.signature.params
            && method.signature.ret == self.signature.ret
    }

    /// Whether an explicit override (`.override`) declares this method.
    fn is_declared_by(&self, declaration: &MethodDefOrRef) -> bool {
        match declaration {
            MethodDefOrRef::Method(m) => self.def.as_ref() == Some(m),
            MethodDefOrRef::MemberRef(r) => {
                self.reference.as_ref() == Some(r)
                    || (r.get().name == self.name
                        && MemberToken::MemberRef(r.clone())
                            .method_sig()
                            .is_some_and(|sig| {
                                sig.params == self.signature.params && sig.ret == self.signature.ret
                            }))
            }
        }
    }
}

/// The receiver's type and its in-module base types, most derived first,
/// generic bases (`class NetInt : NetField<int>`) included.
fn chain(ty: Entry<TypeDef>) -> Vec<Entry<TypeDef>> {
    let mut chain = vec![ty];
    while let Some(base) = chain.last().and_then(|t| {
        t.get()
            .extends
            .as_ref()
            .and_then(TypeDefOrRef::resolve_definition)
    }) {
        if chain.contains(&base) {
            break;
        }
        chain.push(base);
    }
    chain
}

/// The virtual method of `ty` with the named method's name and signature.
fn declared(ty: &Entry<TypeDef>, named: &Named) -> Option<Entry<Method>> {
    ty.get()
        .methods
        .iter()
        .find(|m| {
            let m = m.get();
            !m.is_static() && m.flags.contains(MethodFlags::Virtual) && named.same_signature(&m)
        })
        .cloned()
}

/// The override a `callvirt` reaches on an in-module receiver, when it isn't
/// the method the token names: an override in a derived type, an interface
/// method's implementation, or an in-module override of a BCL virtual
/// (`ToString`, `Exception.Message`).
///
/// On a boxed struct the method runs on the struct inside the box, so that
/// struct replaces the box as the receiver: a write through `this` changes
/// the boxed value.
pub(super) fn override_for(insn: &Instruction, emu: &mut Emulator) -> Option<Entry<Method>> {
    if insn.opcode != OpCode::Callvirt {
        return None;
    }
    let Operand::Token(token) = &insn.operand else {
        return None;
    };
    let depth = token.method_sig()?.params.len();
    let receiver = emu.stack.len().checked_sub(depth + 1)?;
    let method = resolve(token, &emu.stack[receiver])?;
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
    };
    let object = match receiver {
        Value::Object(object) => object,
        boxed => boxed.boxed_object()?,
    };
    let types = chain(object.borrow().ty.clone());
    types.iter().find_map(|ty| {
        let explicit = ty.get().method_impls.iter().find_map(|i| {
            match (&i.body, named.is_declared_by(&i.declaration)) {
                (MethodDefOrRef::Method(body), true) => Some(body.clone()),
                _ => None,
            }
        });
        explicit.or_else(|| declared(ty, &named))
    })
}

/// The override of the method `token` names that `receiver` runs, when it
/// isn't that method (see [`override_for`]).
pub(super) fn resolve(token: &MemberToken, receiver: &Value) -> Option<Entry<Method>> {
    let named = Named::of(token)?;
    // A boxed struct's methods run on the struct inside the box.
    let object = match receiver {
        Value::Object(object) => object,
        boxed => boxed.boxed_object()?,
    };
    let types = chain(object.borrow().ty.clone());
    // Where the named method's slot starts: an override above it can't apply,
    // and a `newslot` method below it starts an unrelated slot. A method of a
    // type outside the chain (an interface, a BCL class) is implemented
    // anywhere in it.
    let root = named
        .owner
        .as_ref()
        .and_then(|owner| types.iter().position(|t| t == owner));
    let found = types.iter().enumerate().find_map(|(level, ty)| {
        if root.is_some_and(|root| level > root) {
            return None;
        }
        let explicit = ty.get().method_impls.iter().find_map(|i| {
            match (&i.body, named.is_declared_by(&i.declaration)) {
                (MethodDefOrRef::Method(body), true) => Some(body.clone()),
                _ => None,
            }
        });
        if explicit.is_some() {
            return explicit;
        }
        let method = declared(ty, &named)?;
        // A `newslot` method between this one and the named slot starts a
        // slot of its own, which this method overrides instead.
        let hidden = root.is_some_and(|root| {
            types[level..root]
                .iter()
                .filter_map(|t| declared(t, &named))
                .any(|m| m.get().flags.contains(MethodFlags::NewSlot))
        });
        (!hidden).then_some(method)
    })?;
    (named.def.as_ref() != Some(&found)).then_some(found)
}
