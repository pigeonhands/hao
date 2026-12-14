//! Protector-agnostic dead-type cleanup by reachability.
//!
//! After the other passes strip an obfuscator's scaffolding down to dead code,
//! whole helper types are often left behind unreferenced. This pass removes the
//! top-level types that are **unreachable** from the module's real surface, so
//! the result carries no orphan metadata — generalizing the old hardcoded
//! injected-type name list to any protector's leftovers.
//!
//! It is deliberately conservative: a type is a *root* (always kept) if it is
//! externally visible, the global `<Module>` type, the entry point's type, or
//! referenced by a module/assembly attribute; and reachability then follows every
//! reference a kept type makes — base types, interfaces, explicit overrides,
//! nested types, attribute types, every type named by a method/field signature,
//! a method's local-variable signatures, and every type named by an IL token
//! (including the generic arguments of a `TypeSpec`/`MethodSpec`). Only a
//! non-visible type that nothing reachable mentions is removed, so no public
//! contract and nothing still referenced is ever dropped.
//!
//! Limitations (shared with every static remover): a type reached only through
//! reflection is not seen as reachable. Because only non-visible types are ever
//! removed, a protector's *public* scaffolding (e.g. hao-obf's) still needs its
//! own protector-specific removal — stripping public types wholesale would not be
//! conservative.

use std::collections::HashSet;

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::entries::{CustomAttribute, CustomAttributeCtor, Entry, MethodDefOrRef, TypeDef};
use hao::dotnet::il::MemberToken;
use hao::dotnet::signature::{MethodSig, TypeSig};
use hao::Module;

/// Removes top-level types unreachable from the module's roots (see the module
/// docs). Returns how many top-level types were removed. Never removes an
/// externally-visible type, the global type, the entry type, or anything a kept
/// type references.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity.
pub fn remove_unreachable_types(module: &mut Module) -> usize {
    let mut reachable: HashSet<Entry<TypeDef>> = HashSet::new();
    let mut work: Vec<Entry<TypeDef>> = Vec::new();

    let mark = |t: Entry<TypeDef>, reachable: &mut HashSet<Entry<TypeDef>>, work: &mut Vec<_>| {
        if reachable.insert(t.clone()) {
            work.push(t);
        }
    };

    // Roots: every visible type, the global type, the entry type, and the types
    // of any module/assembly custom attribute.
    for t in module.all_types() {
        if t.get().is_visible() {
            mark(t, &mut reachable, &mut work);
        }
    }
    if let Some(global) = module.global_type() {
        mark(global, &mut reachable, &mut work);
    }
    if let Some(ep) = &module.entry_point {
        if let Some(dt) = ep.get().declaring_type.upgrade() {
            mark(dt, &mut reachable, &mut work);
        }
    }
    for ca in &module.module.get().custom_attributes {
        if let Some(t) = attribute_type(ca) {
            mark(t, &mut reachable, &mut work);
        }
    }
    if let Some(asm) = module.assembly.as_ref() {
        for ca in &asm.get().custom_attributes {
            if let Some(t) = attribute_type(ca) {
                mark(t, &mut reachable, &mut work);
            }
        }
    }

    // Propagate: follow every reference a reachable type makes.
    while let Some(t) = work.pop() {
        let mut refs = Vec::new();
        collect_type_refs(&t, &mut refs);
        for r in refs {
            mark(r, &mut reachable, &mut work);
        }
    }

    let before = module.types.len();
    module.types.retain(|t| reachable.contains(t));
    before - module.types.len()
}

/// The in-module type an attribute is constructed from, if any.
fn attribute_type(ca: &CustomAttribute) -> Option<Entry<TypeDef>> {
    match &ca.constructor {
        CustomAttributeCtor::Method(m) => m.get().declaring_type.upgrade(),
        CustomAttributeCtor::MemberRef(_) => None, // external attribute type
    }
}

/// Appends every in-module [`TypeDef`] that `ty` references through its metadata
/// (base, interfaces, overrides, nested, attributes) and its members' signatures
/// and IL. Shared with protector-specific scaffolding removal, which needs the
/// same signature-and-IL-aware notion of "what a kept type references".
pub(crate) fn collect_type_refs(ty: &Entry<TypeDef>, out: &mut Vec<Entry<TypeDef>>) {
    let td = ty.get();

    if let Some(base) = &td.extends {
        push_tdr(base, out);
    }
    for iface in &td.interfaces {
        push_tdr(&iface.interface, out);
    }
    for mi in &td.method_impls {
        push_mdor(&mi.body, out);
        push_mdor(&mi.declaration, out);
    }
    for nested in &td.nested_types {
        out.push(nested.clone());
    }
    if let Some(outer) = td.declaring_type.upgrade() {
        out.push(outer);
    }
    for ca in &td.custom_attributes {
        out.extend(attribute_type(ca));
    }

    for method in &td.methods {
        let md = method.get();
        for ca in &md.custom_attributes {
            out.extend(attribute_type(ca));
        }
        push_method_sig(&md.signature, out);
        if let Some(body) = md.body.as_ref() {
            for local in &body.locals {
                push_sig(local, out);
            }
            for insn in &body.instructions {
                if let hao::dotnet::il::Operand::Token(tok) = &insn.operand {
                    push_token(tok, out);
                }
            }
        }
    }

    for field in &td.fields {
        let fd = field.get();
        push_sig(&fd.signature.ty, out);
        for ca in &fd.custom_attributes {
            out.extend(attribute_type(ca));
        }
    }
}

/// Pushes the in-module type(s) an IL token references (and its declaring type).
///
/// A `TypeSpec`/`MethodSpec` token names types through its generic *arguments*
/// too — e.g. `newobj Foo<Dead>`, `ldtoken List<Dead>`, `call M<Dead>()` — so the
/// whole signature (and a method spec's instantiation) is walked, not just the
/// outer type. Missing these would let a type reachable only as a generic
/// argument be removed, leaving a dangling token.
fn push_token(tok: &MemberToken, out: &mut Vec<Entry<TypeDef>>) {
    match tok {
        MemberToken::TypeDef(t) => out.push(t.clone()),
        MemberToken::TypeSpec(ts) => push_sig(&ts.get().signature, out),
        MemberToken::MethodSpec(ms) => {
            let ms = ms.get();
            push_mdor(&ms.method, out);
            for arg in &ms.instantiation {
                push_sig(arg, out);
            }
        }
        _ => {}
    }
    if let Some(tdr) = tok.declaring_type() {
        push_tdr(&tdr, out);
    }
}

/// Pushes the in-module type a [`TypeDefOrRef`] resolves to (unwrapping a
/// type-spec), if it is defined in this module.
fn push_tdr(tdr: &TypeDefOrRef, out: &mut Vec<Entry<TypeDef>>) {
    match tdr {
        TypeDefOrRef::TypeDef(t) => out.push(t.clone()),
        TypeDefOrRef::TypeSpec(ts) => {
            if let Some(inner) = ts.get().signature.type_def_or_ref() {
                push_tdr(inner, out);
            }
        }
        TypeDefOrRef::TypeRef(_) => {}
    }
}

/// Pushes the declaring in-module type of a method def-or-ref.
fn push_mdor(mdor: &MethodDefOrRef, out: &mut Vec<Entry<TypeDef>>) {
    match mdor {
        MethodDefOrRef::Method(m) => out.extend(m.get().declaring_type.upgrade()),
        MethodDefOrRef::MemberRef(mr) => {
            if let Some(tdr) = mr.get().parent.as_type() {
                push_tdr(&tdr, out);
            }
        }
    }
}

/// Pushes every in-module type named in a method signature.
fn push_method_sig(sig: &MethodSig, out: &mut Vec<Entry<TypeDef>>) {
    push_sig(&sig.ret, out);
    for p in &sig.params {
        push_sig(p, out);
    }
    for p in &sig.varargs {
        push_sig(p, out);
    }
}

/// Pushes every in-module type named anywhere in a type signature (recursing
/// through pointers, arrays, generic instances and modifiers).
fn push_sig(sig: &TypeSig, out: &mut Vec<Entry<TypeDef>>) {
    match sig {
        TypeSig::ValueType(tdr) | TypeSig::Class(tdr) => push_tdr(tdr, out),
        TypeSig::Ptr(inner)
        | TypeSig::ByRef(inner)
        | TypeSig::Pinned(inner)
        | TypeSig::SzArray(inner) => push_sig(inner, out),
        TypeSig::Array { element, .. } => push_sig(element, out),
        TypeSig::GenericInst { generic, args } => {
            push_sig(generic, out);
            for a in args {
                push_sig(a, out);
            }
        }
        TypeSig::Modified { modifier, ty, .. } => {
            push_tdr(modifier, out);
            push_sig(ty, out);
        }
        TypeSig::FnPtr(sig) => push_method_sig(sig, out),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hao::dotnet::il::{Emitter, Instruction, OpCode, Operand};
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    fn has_type(module: &Module, name: &str) -> bool {
        module.all_types().iter().any(|t| t.get().name == name)
    }

    /// Builds a module with a public entry type that uses one internal helper,
    /// plus an internal helper that nothing references.
    fn module_with_dead_helper() -> Module {
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();

        // Non-visible helper that IS used by the entry type.
        let used = module.add_type(TypeDef::new(
            TypeAttributes::NotPublic | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "",
            "Used",
            Some(object.clone()),
        ));
        let used_m = used.add_method(
            Method::public_static("Help", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
                Emitter::build(|e| {
                    e.ldc_i4(1);
                    e.ret();
                }),
            ),
        );

        // Non-visible helper that nothing references -> dead.
        let dead = module.add_type(TypeDef::new(
            TypeAttributes::NotPublic | TypeAttributes::Abstract | TypeAttributes::Sealed,
            "",
            "Dead",
            Some(object.clone()),
        ));
        dead.add_method(
            Method::public_static("Unused", MethodSig::new_static(TypeSig::VOID, vec![]))
                .with_body(Emitter::build(|e| {
                    e.ret();
                })),
        );

        // Public type that calls Used::Help.
        let program = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "App",
            "Program",
            Some(object),
        ));
        program.add_method(
            Method::public_static("Run", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
                Emitter::build(move |e| {
                    e.call(used_m.clone());
                    e.ret();
                }),
            ),
        );
        module
    }

    #[test]
    fn removes_only_the_dead_helper() {
        let mut module = module_with_dead_helper();
        assert!(has_type(&module, "Dead"));
        let removed = remove_unreachable_types(&mut module);
        assert_eq!(removed, 1);
        assert!(!has_type(&module, "Dead"), "dead helper removed");
        assert!(has_type(&module, "Used"), "referenced helper kept");
        assert!(has_type(&module, "Program"), "public type kept");
        module.write().expect("module stays writable");
    }

    #[test]
    fn keeps_public_dead_type() {
        // An externally-visible type is a root even with no references.
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "App",
            "Api",
            Some(object),
        ));
        assert_eq!(remove_unreachable_types(&mut module), 0);
        assert!(has_type(&module, "Api"));
    }

    #[test]
    fn keeps_type_referenced_only_by_a_signature() {
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        // Internal type used only as a parameter type of a public method.
        let param_ty = module.add_type(TypeDef::new(
            TypeAttributes::NotPublic,
            "",
            "ParamOnly",
            Some(object.clone()),
        ));
        let program = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "App",
            "P",
            Some(object),
        ));
        program.add_method(Method::public_static(
            "Take",
            MethodSig::new_static(
                TypeSig::VOID,
                vec![TypeSig::class(TypeDefOrRef::TypeDef(param_ty))],
            ),
        ));
        assert_eq!(remove_unreachable_types(&mut module), 0);
        assert!(has_type(&module, "ParamOnly"));
    }

    #[test]
    fn keeps_type_referenced_only_by_ldtoken() {
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let tok_ty = module.add_type(TypeDef::new(
            TypeAttributes::NotPublic,
            "",
            "Tokened",
            Some(object.clone()),
        ));
        let program = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "App",
            "P",
            Some(object),
        ));
        program.add_method(
            Method::public_static("M", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
                Emitter::build(move |e| {
                    e.emit(Instruction::new(
                        OpCode::Ldtoken,
                        Operand::Token(MemberToken::TypeDef(tok_ty.clone())),
                    ));
                    e.op(OpCode::Pop);
                    e.ret();
                }),
            ),
        );
        assert_eq!(remove_unreachable_types(&mut module), 0);
        assert!(has_type(&module, "Tokened"));
    }

    /// A non-visible type reachable only as the generic *argument* of a
    /// `TypeSpec` token (`ldtoken Gen<Dead>`) must be kept; removing it would
    /// leave the token dangling and the image unloadable.
    #[test]
    fn keeps_type_in_typespec_generic_argument() {
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let dead = module.add_type(TypeDef::new(
            TypeAttributes::NotPublic,
            "",
            "Dead",
            Some(object.clone()),
        ));
        // A `Gen<Dead>` instantiation whose only in-module reference to `Dead` is
        // inside the generic arguments.
        let spec = module.import_generic_instance(
            object.clone(),
            vec![TypeSig::class(TypeDefOrRef::TypeDef(dead))],
        );
        let program = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "App",
            "P",
            Some(object),
        ));
        program.add_method(
            Method::public_static("M", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
                Emitter::build(move |e| {
                    e.emit(Instruction::new(
                        OpCode::Ldtoken,
                        Operand::Token(MemberToken::from(spec.clone())),
                    ));
                    e.op(OpCode::Pop);
                    e.ret();
                }),
            ),
        );
        assert_eq!(remove_unreachable_types(&mut module), 0);
        assert!(has_type(&module, "Dead"), "generic-argument type kept");
        module
            .write()
            .expect("no dangling token — image stays writable");
    }

    /// A non-visible type reachable only as the generic *argument* of a
    /// `MethodSpec` token (`call M<Dead>()`) must be kept.
    #[test]
    fn keeps_type_in_methodspec_generic_argument() {
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let dead = module.add_type(TypeDef::new(
            TypeAttributes::NotPublic,
            "",
            "Dead",
            Some(object.clone()),
        ));
        // A kept helper carrying the generic method we instantiate.
        let helper = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "App",
            "Helper",
            Some(object.clone()),
        ));
        let help = helper.add_method(
            Method::public_static("Help", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
                Emitter::build(|e| {
                    e.ret();
                }),
            ),
        );
        let spec = module
            .import_method_spec(
                MemberToken::Method(help),
                vec![TypeSig::class(TypeDefOrRef::TypeDef(dead))],
            )
            .unwrap();
        let program = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "App",
            "P",
            Some(object),
        ));
        program.add_method(
            Method::public_static("M", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
                Emitter::build(move |e| {
                    e.call(spec.clone());
                    e.ret();
                }),
            ),
        );
        assert_eq!(remove_unreachable_types(&mut module), 0);
        assert!(has_type(&module, "Dead"), "method-spec argument type kept");
        module
            .write()
            .expect("no dangling token — image stays writable");
    }

    /// A non-visible type named only by a method's local-variable signature must
    /// be kept.
    #[test]
    fn keeps_type_used_only_as_a_local() {
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let dead = module.add_type(TypeDef::new(
            TypeAttributes::NotPublic,
            "",
            "Dead",
            Some(object.clone()),
        ));
        let program = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "App",
            "P",
            Some(object),
        ));
        program.add_method(
            Method::public_static("M", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
                Emitter::build(move |e| {
                    e.declare_local(TypeSig::class(TypeDefOrRef::TypeDef(dead.clone())));
                    e.ret();
                }),
            ),
        );
        assert_eq!(remove_unreachable_types(&mut module), 0);
        assert!(has_type(&module, "Dead"), "local-variable type kept");
        module
            .write()
            .expect("no dangling token — image stays writable");
    }
}
