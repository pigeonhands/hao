//! Recognising the shape of the helper types a protector injects.
//!
//! A protector keeps its constant pools, decrypters and call proxies in types
//! of its own. Their names are whatever the protector chose, so they are
//! recognised by shape: a *static holder*, a top-level class that can't be
//! instantiated or derived from and has nothing but static members. Nothing
//! outside the module's own code has a reason to touch one, which is what
//! lets a protector's deobfuscator treat its statics as private to the module
//! whatever their declared visibility.
//!
//! A static holder is also what an application's own `static class` is. What
//! a helper is *for* narrows it down (`HelperShape`), and so does how the
//! rest of the module uses it (`helpers_by_use`).

use std::collections::{HashMap, HashSet};

use hao::dotnet::entries::{Entry, Field, Method, TypeDef, TypeDefOrRef};
use hao::dotnet::il::{Const, Instruction, OpCode, Operand};
use hao::dotnet::md::streams::tables_stream::TypeAttributes;
use hao::dotnet::signature::TypeSig;
use hao::Module;

use crate::engine::{interp, proxies};

/// Whether `ty` is a static holder: a top-level `abstract sealed` class (what
/// a C# `static class` compiles to) that implements nothing, declares no
/// generic parameters, properties or events, and whose fields and methods are
/// all static.
pub fn is_static_holder(ty: &TypeDef) -> bool {
    ty.declaring_type.upgrade().is_none()
        && ty.flags.contains(TypeAttributes::Abstract)
        && ty.flags.contains(TypeAttributes::Sealed)
        && !ty.flags.contains(TypeAttributes::Interface)
        && ty.interfaces.is_empty()
        && ty.generic_params.is_empty()
        && ty.properties.is_empty()
        && ty.events.is_empty()
        && ty.fields.iter().all(|field| field.get().is_static())
        && ty.methods.iter().all(|method| method.get().is_static())
}

/// What a static holder is for, as far as its own members tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HelperShape {
    /// Nothing but methods that each turn one string into a value: decoders
    /// of encoded literals.
    Decoders,
    /// Nothing but methods that each pass their arguments on to one call:
    /// call proxies.
    Forwarders,
    /// Fields and, at most, the `.cctor` that fills them: a constant pool or
    /// a key.
    Data,
    /// Fields that each hold a delegate of a type the module defines, filled
    /// by the `.cctor`: call proxies.
    CallProxies,
}

/// The helper shape of `ty`, if it is a [static holder](is_static_holder)
/// with one.
pub(crate) fn helper_shape(ty: &TypeDef) -> Option<HelperShape> {
    if !is_static_holder(ty) {
        return None;
    }
    let has_initializer = ty.methods.iter().any(|method| method.get().is_cctor());
    if ty.fields.is_empty() {
        let decodes = |method: &Entry<Method>| {
            let method = method.get();
            method.body.is_some()
                && method.signature.params == [TypeSig::STRING]
                && method.signature.ret != TypeSig::VOID
        };
        if ty.methods.is_empty() || has_initializer {
            return None;
        }
        if ty.methods.iter().all(decodes) {
            return Some(HelperShape::Decoders);
        }
        return ty
            .methods
            .iter()
            .all(proxies::is_thin_forwarder)
            .then_some(HelperShape::Forwarders);
    }
    if has_initializer && !proxy_delegate_types(ty).is_empty() {
        return Some(HelperShape::CallProxies);
    }
    ty.methods
        .iter()
        .all(|method| method.get().is_cctor())
        .then_some(HelperShape::Data)
}

/// The delegate types the fields of `ty` hold, when every field holds a
/// delegate of a sealed top-level type of the module; empty otherwise.
pub(crate) fn proxy_delegate_types(ty: &TypeDef) -> Vec<Entry<TypeDef>> {
    let delegate_type = |field: &Entry<Field>| match &field.get().signature.ty {
        TypeSig::Class(TypeDefOrRef::TypeDef(held)) => {
            let is_proxy_delegate = {
                let held = held.get();
                held.is_delegate()
                    && held.flags.contains(TypeAttributes::Sealed)
                    && held.declaring_type.upgrade().is_none()
            };
            is_proxy_delegate.then(|| held.clone())
        }
        _ => None,
    };
    ty.fields
        .iter()
        .map(delegate_type)
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

/// How one instruction outside a static holder uses a member of it.
#[derive(Debug)]
struct Use {
    /// The method of the holder it calls, if it is a `call`; of an
    /// instantiation, the generic method.
    called: Option<Entry<Method>>,
    /// Whether it is `ldstr <literal>; call M`.
    passes_literal_string: bool,
    /// Whether it is `ldsfld F; ldc.i4 <index>; ldelem`.
    reads_element_at_constant_index: bool,
}

/// The static holders of `module` that are a protector's helpers by their
/// shape and by how the rest of the module uses them:
///
/// - decoders, every use of which is a call with a string literal;
/// - a pool of primitive arrays, every use of which reads an element at a
///   constant index;
/// - call proxies whose delegate types nothing else in the module names;
/// - two or more forwarders, each called from exactly one place.
///
/// A holder nothing uses is none of them.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
pub(crate) fn helpers_by_use(module: &Module) -> Vec<Entry<TypeDef>> {
    let shaped: Vec<(Entry<TypeDef>, HelperShape)> = module
        .types
        .iter()
        .filter_map(|ty| Some((ty.clone(), helper_shape(&ty.get())?)))
        .collect();
    if shaped.is_empty() {
        return Vec::new();
    }
    let holders: HashSet<Entry<TypeDef>> = shaped.iter().map(|(ty, _)| ty.clone()).collect();
    let uses = uses_from_outside(module, &holders);
    shaped
        .into_iter()
        .filter(|(holder, shape)| {
            let uses = uses.get(holder).map_or(&[][..], Vec::as_slice);
            let every_use = |fits: fn(&Use) -> bool| !uses.is_empty() && uses.iter().all(fits);
            match shape {
                HelperShape::Decoders => every_use(|found| found.passes_literal_string),
                HelperShape::Data => {
                    let pools_primitives = holder.get().fields.iter().all(|field| {
                        matches!(&field.get().signature.ty,
                            TypeSig::SzArray(element) if matches!(**element, TypeSig::Primitive(_)))
                    });
                    pools_primitives && every_use(|found| found.reads_element_at_constant_index)
                }
                HelperShape::CallProxies => {
                    let delegates = proxy_delegate_types(&holder.get());
                    !module.all_types().iter().any(|user| {
                        user != holder
                            && !delegates.contains(user)
                            && module
                                .referenced_types(user)
                                .iter()
                                .any(|referenced| delegates.contains(referenced))
                    })
                }
                HelperShape::Forwarders => {
                    let holder = holder.get();
                    holder.methods.len() >= 2
                        && every_use(|found| found.called.is_some())
                        && holder.methods.iter().all(|forwarder| {
                            let calls = uses
                                .iter()
                                .filter(|found| found.called.as_ref() == Some(forwarder));
                            calls.count() == 1
                        })
                }
            }
        })
        .map(|(holder, _)| holder)
        .collect()
}

/// Every use of a member of one of `holders` by code outside that holder.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
fn uses_from_outside(
    module: &Module,
    holders: &HashSet<Entry<TypeDef>>,
) -> HashMap<Entry<TypeDef>, Vec<Use>> {
    let mut uses: HashMap<Entry<TypeDef>, Vec<Use>> = HashMap::new();
    for method in module.all_methods() {
        let method = method.get();
        let Some(body) = method.body.as_ref() else {
            continue;
        };
        let user = method.declaring_type.upgrade();
        let code = &body.instructions;
        for (index, instruction) in code.iter().enumerate() {
            let Operand::Token(token) = &instruction.operand else {
                continue;
            };
            let Some(TypeDefOrRef::TypeDef(owner)) =
                token.declaring_type().or_else(|| token.as_type())
            else {
                continue;
            };
            if !holders.contains(&owner)
                || user
                    .as_ref()
                    .is_some_and(|user| user.is_same_or_nested_in(&owner))
            {
                continue;
            }
            let called = (instruction.opcode == OpCode::Call)
                .then(|| interp::callee_method(token))
                .flatten();
            let previous = index.checked_sub(1).map(|at| &code[at]);
            let found = Use {
                passes_literal_string: called.is_some()
                    && previous.is_some_and(|loaded| loaded.opcode == OpCode::Ldstr),
                reads_element_at_constant_index: instruction.opcode == OpCode::Ldsfld
                    && reads_element_at_constant_index(&code[index + 1..]),
                called,
            };
            uses.entry(owner).or_default().push(found);
        }
    }
    uses
}

/// Whether `code` starts `ldc.i4 <index>; ldelem`.
fn reads_element_at_constant_index(code: &[Instruction]) -> bool {
    let [index, read, ..] = code else {
        return false;
    };
    matches!(index.const_value(), Some(Const::I4(_)))
        && matches!(
            read.opcode,
            OpCode::Ldelem
                | OpCode::Ldelem_I1
                | OpCode::Ldelem_U1
                | OpCode::Ldelem_I2
                | OpCode::Ldelem_U2
                | OpCode::Ldelem_I4
                | OpCode::Ldelem_U4
                | OpCode::Ldelem_I8
                | OpCode::Ldelem_I
                | OpCode::Ldelem_R4
                | OpCode::Ldelem_R8
                | OpCode::Ldelem_Ref
        )
}

/// The static holders of `module` that another type references.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
pub(crate) fn holders_in_use(module: &Module) -> HashSet<Entry<TypeDef>> {
    let holders: HashSet<Entry<TypeDef>> = module
        .types
        .iter()
        .filter(|ty| is_static_holder(&ty.get()))
        .cloned()
        .collect();
    let mut in_use = HashSet::new();
    if holders.is_empty() {
        return in_use;
    }
    for user in module.all_types() {
        for referenced in module.referenced_types(&user) {
            if holders.contains(&referenced) && !user.is_same_or_nested_in(&referenced) {
                in_use.insert(referenced);
            }
        }
    }
    in_use
}

/// Those of `holders` that have a [helper shape](helper_shape), each with
/// the delegate types its call proxies hold, leaving out the type of the
/// module's entry point: what has no reason to stay in `module` once nothing
/// references it.
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
pub(crate) fn helpers_among(
    module: &Module,
    holders: &HashSet<Entry<TypeDef>>,
) -> HashSet<Entry<TypeDef>> {
    let entry_type = module
        .entry_point
        .as_ref()
        .and_then(|entry| entry.get().declaring_type.upgrade());
    let mut helpers = HashSet::new();
    for holder in holders {
        if Some(holder) == entry_type.as_ref() || helper_shape(&holder.get()).is_none() {
            continue;
        }
        helpers.extend(proxy_delegate_types(&holder.get()));
        helpers.insert(holder.clone());
    }
    helpers
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::Emitter;
    use hao::prelude::*;

    fn module() -> Module {
        Module::new("T", ModuleKind::Dll, TargetRuntime::NetCore(9))
    }

    /// A holder with `static string Decode(string)`, and a user type whose
    /// `Use` method calls it after loading `argument`.
    fn decoder_called_with(argument: impl FnOnce(&mut Emitter)) -> (Module, Entry<TypeDef>) {
        let mut module = module();
        let holder = module.add_static_class("", "Holder").unwrap();
        let signature = || MethodSig::new_static(TypeSig::STRING, vec![TypeSig::STRING]);
        let decode = holder.add_method(Method::public_static("Decode", signature()).with_body(
            Emitter::build(|e| {
                e.ldarg(0).ret();
            }),
        ));
        let user = module.add_static_class("App", "User").unwrap();
        user.add_method(
            Method::public_static("Use", signature()).with_body(Emitter::build(|e| {
                argument(e);
                e.call(decode.clone()).ret();
            })),
        );
        (module, holder)
    }

    #[test]
    fn decoders_are_helpers_when_every_call_passes_a_literal() {
        let (module, holder) = decoder_called_with(|e| {
            e.ldstr("encoded");
        });
        assert_eq!(helper_shape(&holder.get()), Some(HelperShape::Decoders));
        assert_eq!(helpers_by_use(&module), vec![holder]);

        let (module, holder) = decoder_called_with(|e| {
            e.ldarg(0);
        });
        assert_eq!(helper_shape(&holder.get()), Some(HelperShape::Decoders));
        assert!(helpers_by_use(&module).is_empty());
    }

    #[test]
    fn a_holder_nothing_uses_is_no_helper_by_use() {
        let mut module = module();
        let holder = module.add_static_class("", "Pool").unwrap();
        holder.add_field(Field::public_static(
            "values",
            FieldSig {
                ty: TypeSig::sz_array(TypeSig::INT32),
            },
        ));
        assert_eq!(helper_shape(&holder.get()), Some(HelperShape::Data));
        assert!(helpers_by_use(&module).is_empty());
        assert!(holders_in_use(&module).is_empty());
    }

    #[test]
    #[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity.
    fn the_entry_points_type_is_never_dropped_as_a_helper() {
        let (mut module, holder) = decoder_called_with(|e| {
            e.ldstr("encoded");
        });
        let in_use = holders_in_use(&module);
        assert!(in_use.contains(&holder));
        assert!(helpers_among(&module, &in_use).contains(&holder));
        module.entry_point = holder.get().methods.first().cloned();
        assert!(!helpers_among(&module, &in_use).contains(&holder));
    }

    #[test]
    fn a_static_class_with_static_members_is_a_holder() {
        let mut module = module();
        let holder = module.add_static_class("T", "Holder").unwrap();
        holder.add_field(Field::public_static(
            "pool",
            FieldSig { ty: TypeSig::INT32 },
        ));
        holder.add_method(Method::new_cctor());
        assert!(is_static_holder(&holder.get()));
    }

    #[test]
    fn an_instantiable_class_is_not_a_holder() {
        let mut module = module();
        let class = module.add_type(TypeDef::new(TypeAttributes::Public, "T", "C", None));
        assert!(!is_static_holder(&class.get()));
        class.get_mut().flags |= TypeAttributes::Abstract | TypeAttributes::Sealed;
        assert!(is_static_holder(&class.get()));
        class.add_method(Method::new_ctor(vec![]));
        assert!(!is_static_holder(&class.get()), "it has an instance method");
    }

    #[test]
    fn a_nested_or_instance_carrying_type_is_not_a_holder() {
        let mut module = module();
        let outer = module.add_static_class("T", "Outer").unwrap();
        let nested = outer.add_nested_type(TypeDef::new(
            TypeAttributes::NestedPublic | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "",
            "Inner",
            None,
        ));
        assert!(!is_static_holder(&nested.get()));
        outer.add_field(Field::new(
            FieldFlags::Public,
            "instance",
            FieldSig { ty: TypeSig::INT32 },
        ));
        assert!(!is_static_holder(&outer.get()));
    }
}
