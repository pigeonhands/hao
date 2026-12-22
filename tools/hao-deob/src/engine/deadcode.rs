//! Protector-agnostic dead-type cleanup by reachability.
//!
//! After the other passes strip an obfuscator's scaffolding down to dead code,
//! whole helper types are often left behind unreferenced. This pass removes the
//! top-level types that are **unreachable** from the module's real surface, so
//! the result carries no orphan metadata — generalizing the old hardcoded
//! injected-type name list to any protector's leftovers.
//!
//! It is deliberately conservative: a type is a *root* (always kept) if it is
//! externally visible (a protected nested type of a public type included), the
//! global `<Module>` type, the entry point's type, or referenced by a
//! module/assembly attribute; and reachability then follows every reference a
//! kept type makes — base types, interfaces, explicit overrides, nested types,
//! generic parameter constraints, properties and events, every type named by a
//! method/field signature, a method's local-variable signatures and catch
//! types, every type named by an IL token (including the generic arguments of
//! a `TypeSpec`/`MethodSpec`) or by the signature of an indirect call, and
//! every attribute (on the type, its members,
//! parameters, return values and generic parameters) with the types its
//! arguments name (`typeof(T)`, enum types). Only a non-visible type that
//! nothing reachable mentions is removed, so no public contract and nothing
//! still referenced is ever dropped. An assembly with friends
//! (`[InternalsVisibleTo]`) exposes its internal types too, so the pass removes
//! nothing there.
//!
//! Limitations (shared with every static remover): a type reached only through
//! reflection is not seen as reachable. Because only non-visible types are ever
//! removed, a protector's *public* scaffolding (e.g. hao-obf's) still needs its
//! own protector-specific removal — stripping public types wholesale would not be
//! conservative.

use std::collections::HashSet;

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::entries::{
    CAValue, CustomAttribute, CustomAttributeCtor, Entry, GenericParam, MemberRef, MethodDefOrRef,
    MethodSpec, TypeDef,
};
use hao::dotnet::il::{HandlerKind, MemberToken, Operand};
use hao::dotnet::signature::{MemberRefSig, MethodSig, TypeSig};
use hao::prelude::well_known::SystemRuntimeCompilerServicesType;
use hao::Module;

/// Removes top-level types unreachable from the module's roots (see the module
/// docs). Returns how many top-level types were removed. Never removes an
/// externally-visible type, the global type, the entry type, or anything a kept
/// type references.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity.
pub fn remove_unreachable_types(module: &mut Module) -> usize {
    // A friend assembly may use any internal type.
    if has_friend_assemblies(module) {
        return 0;
    }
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
    let mut roots = Vec::new();
    for ca in &module.module.get().custom_attributes {
        push_attribute(module, ca, &mut roots);
    }
    if let Some(asm) = module.assembly.as_ref() {
        for ca in &asm.get().custom_attributes {
            push_attribute(module, ca, &mut roots);
        }
    }
    for t in roots {
        mark(t, &mut reachable, &mut work);
    }

    // Propagate: follow every reference a reachable type makes.
    while let Some(t) = work.pop() {
        let mut refs = Vec::new();
        collect_type_refs(module, &t, &mut refs);
        for r in refs {
            mark(r, &mut reachable, &mut work);
        }
    }

    retain_types(module, |t| reachable.contains(t))
}

/// Drops the top-level types `keep` refuses, with the reference rows (type-specs,
/// member references, method-specs) that name one of them: a loaded module keeps
/// its rows even once nothing uses them, and one naming a dropped type couldn't
/// be written. Returns how many types were dropped.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity.
pub(crate) fn retain_types(
    module: &mut Module,
    mut keep: impl FnMut(&Entry<TypeDef>) -> bool,
) -> usize {
    let mut dropped: HashSet<Entry<TypeDef>> = HashSet::new();
    let before = module.types.len();
    module.types.retain(|t| {
        let kept = keep(t);
        if !kept {
            insert_with_nested(t, &mut dropped);
        }
        kept
    });
    if !dropped.is_empty() {
        let names_dropped = |push: &dyn Fn(&mut Vec<Entry<TypeDef>>)| {
            let mut named = Vec::new();
            push(&mut named);
            named.iter().any(|t| dropped.contains(t))
        };
        module
            .type_specs
            .retain(|spec| !names_dropped(&|out| push_sig(&spec.get().signature, out)));
        module
            .member_refs
            .retain(|member| !names_dropped(&|out| push_member_ref(member, out)));
        module
            .method_specs
            .retain(|spec| !names_dropped(&|out| push_method_spec(spec, out)));
    }
    before - module.types.len()
}

/// Adds `ty` and the types nested in it, at any depth, to `types`.
#[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity.
fn insert_with_nested(ty: &Entry<TypeDef>, types: &mut HashSet<Entry<TypeDef>>) {
    types.insert(ty.clone());
    for nested in &ty.get().nested_types {
        insert_with_nested(nested, types);
    }
}

/// The in-module type an attribute is constructed from, if any.
fn attribute_type(ca: &CustomAttribute) -> Option<Entry<TypeDef>> {
    match &ca.constructor {
        CustomAttributeCtor::Method(m) => m.get().declaring_type.upgrade(),
        CustomAttributeCtor::MemberRef(_) => None, // external attribute type
    }
}

/// Whether the assembly names a friend (`[InternalsVisibleTo]`).
fn has_friend_assemblies(module: &Module) -> bool {
    module.assembly.as_ref().is_some_and(|asm| {
        asm.get()
            .custom_attributes
            .iter()
            .any(|ca| ca.is_type(SystemRuntimeCompilerServicesType::InternalsVisibleToAttribute))
    })
}

/// Appends every in-module [`TypeDef`] that `ty` references through its metadata
/// (base, interfaces, overrides, nested, generic parameters and their
/// constraints, properties, events, attributes and the types their arguments
/// name) and its members' signatures and IL (tokens and catch types). Shared
/// with protector-specific scaffolding removal, which needs the same notion of
/// "what a kept type references".
pub(crate) fn collect_type_refs(
    module: &Module,
    ty: &Entry<TypeDef>,
    out: &mut Vec<Entry<TypeDef>>,
) {
    let td = ty.get();

    if let Some(base) = &td.extends {
        push_tdr(base, out);
    }
    for iface in &td.interfaces {
        push_tdr(&iface.interface, out);
        push_attributes(module, &iface.custom_attributes, out);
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
    push_attributes(module, &td.custom_attributes, out);
    push_generic_params(module, &td.generic_params, out);

    for method in &td.methods {
        let md = method.get();
        push_attributes(module, &md.custom_attributes, out);
        push_generic_params(module, &md.generic_params, out);
        for param in &md.params {
            push_attributes(module, &param.get().custom_attributes, out);
        }
        push_method_sig(&md.signature, out);
        if let Some(body) = md.body.as_ref() {
            for local in &body.locals {
                push_sig(local, out);
            }
            for insn in &body.instructions {
                match &insn.operand {
                    Operand::Token(tok) => push_token(tok, out),
                    // The signature of an indirect call.
                    Operand::Sig(sig) => push_method_sig(sig, out),
                    Operand::None
                    | Operand::Int32(_)
                    | Operand::Int64(_)
                    | Operand::Float32(_)
                    | Operand::Float64(_)
                    | Operand::Target(_)
                    | Operand::Switch(_)
                    | Operand::Local(_)
                    | Operand::Arg(_)
                    | Operand::String(_)
                    | Operand::RawString(_) => {}
                }
            }
            for handler in &body.exception_handlers {
                match &handler.kind {
                    HandlerKind::Catch(catch_type) => push_tdr(catch_type, out),
                    HandlerKind::Filter(_) | HandlerKind::Finally | HandlerKind::Fault => {}
                }
            }
        }
    }

    for field in &td.fields {
        let fd = field.get();
        push_sig(&fd.signature.ty, out);
        push_attributes(module, &fd.custom_attributes, out);
    }

    for property in &td.properties {
        let pd = property.get();
        push_sig(&pd.signature.ty, out);
        for param in &pd.signature.params {
            push_sig(param, out);
        }
        push_attributes(module, &pd.custom_attributes, out);
    }

    for event in &td.events {
        let ed = event.get();
        if let Some(event_type) = &ed.event_type {
            push_tdr(event_type, out);
        }
        push_attributes(module, &ed.custom_attributes, out);
    }
}

/// Pushes the types generic parameters reference: their constraints and
/// attributes.
fn push_generic_params(
    module: &Module,
    params: &[Entry<GenericParam>],
    out: &mut Vec<Entry<TypeDef>>,
) {
    for param in params {
        let gp = param.get();
        for constraint in &gp.constraints {
            push_tdr(&constraint.constraint, out);
            push_attributes(module, &constraint.custom_attributes, out);
        }
        push_attributes(module, &gp.custom_attributes, out);
    }
}

fn push_attributes(module: &Module, attributes: &[CustomAttribute], out: &mut Vec<Entry<TypeDef>>) {
    for ca in attributes {
        push_attribute(module, ca, out);
    }
}

/// Pushes an attribute's type and every in-module type its arguments name
/// (`typeof(T)` arguments and enum types). An argument blob that doesn't
/// decode names nothing that can be followed.
fn push_attribute(module: &Module, ca: &CustomAttribute, out: &mut Vec<Entry<TypeDef>>) {
    out.extend(attribute_type(ca));
    let Ok(value) = ca.decode(module) else {
        return;
    };
    for argument in value
        .fixed
        .iter()
        .chain(value.named.iter().map(|n| &n.value))
    {
        push_attribute_value(module, argument, out);
    }
}

fn push_attribute_value(module: &Module, value: &CAValue, out: &mut Vec<Entry<TypeDef>>) {
    match value {
        CAValue::Type(Some(name)) => push_serialized_type(module, name, out),
        CAValue::Enum { type_name, value } => {
            push_serialized_type(module, type_name, out);
            push_attribute_value(module, value, out);
        }
        CAValue::Boxed(inner) => push_attribute_value(module, inner, out),
        CAValue::Array {
            values: Some(values),
            ..
        } => {
            for value in values {
                push_attribute_value(module, value, out);
            }
        }
        CAValue::Array { values: None, .. }
        | CAValue::Type(None)
        | CAValue::Bool(_)
        | CAValue::Char(_)
        | CAValue::I1(_)
        | CAValue::U1(_)
        | CAValue::I2(_)
        | CAValue::U2(_)
        | CAValue::I4(_)
        | CAValue::U4(_)
        | CAValue::I8(_)
        | CAValue::U8(_)
        | CAValue::R4(_)
        | CAValue::R8(_)
        | CAValue::String(_) => {}
    }
}

/// Pushes every in-module type a reflection type name mentions, generic
/// arguments included (``Box`1[[Ns.Dead, App]]`` names ``Box`1`` and
/// `Ns.Dead`). Each bracket- or comma-separated piece is tried as a type
/// name; one that is an assembly name or qualifier resolves to nothing.
fn push_serialized_type(module: &Module, name: &str, out: &mut Vec<Entry<TypeDef>>) {
    let flush = |piece: &mut String, out: &mut Vec<Entry<TypeDef>>| {
        let candidate = piece.trim().trim_end_matches(['*', '&']);
        if !candidate.is_empty() && !candidate.contains('=') {
            out.extend(
                module
                    .resolve_serialized_type(candidate)
                    .filter(|t| defined_in(module, t)),
            );
        }
        piece.clear();
    };
    let mut piece = String::new();
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                piece.push(c);
                piece.extend(chars.next());
            }
            '[' | ']' | ',' => flush(&mut piece, out),
            _ => piece.push(c),
        }
    }
    flush(&mut piece, out);
}

/// Whether `ty` is defined in `module` (not in a loaded dependency).
fn defined_in(module: &Module, ty: &Entry<TypeDef>) -> bool {
    let mut top = ty.clone();
    loop {
        let outer = top.get().declaring_type.upgrade();
        match outer {
            Some(outer) => top = outer,
            None => break,
        }
    }
    module.types.contains(&top)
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
        MemberToken::MethodSpec(spec) => push_method_spec(spec, out),
        MemberToken::MemberRef(member) => push_member_ref(member, out),
        MemberToken::TypeRef(_) | MemberToken::Field(_) | MemberToken::Method(_) => {}
    }
    if let Some(tdr) = tok.declaring_type() {
        push_tdr(&tdr, out);
    }
}

/// Pushes the in-module types a [`TypeDefOrRef`] names, a type-spec's generic
/// arguments included.
fn push_tdr(tdr: &TypeDefOrRef, out: &mut Vec<Entry<TypeDef>>) {
    match tdr {
        TypeDefOrRef::TypeDef(t) => out.push(t.clone()),
        TypeDefOrRef::TypeSpec(ts) => push_sig(&ts.get().signature, out),
        TypeDefOrRef::TypeRef(_) => {}
    }
}

/// Pushes the in-module types a generic method instance names.
fn push_method_spec(spec: &Entry<MethodSpec>, out: &mut Vec<Entry<TypeDef>>) {
    let spec = spec.get();
    push_mdor(&spec.method, out);
    for arg in &spec.instantiation {
        push_sig(arg, out);
    }
}

/// Pushes the in-module types a member reference names: in its parent and its
/// signature.
fn push_member_ref(member: &Entry<MemberRef>, out: &mut Vec<Entry<TypeDef>>) {
    let member = member.get();
    if let Some(parent) = member.parent.as_type() {
        push_tdr(&parent, out);
    }
    match &member.signature {
        MemberRefSig::Method(sig) => push_method_sig(sig, out),
        MemberRefSig::Field(sig) => push_sig(&sig.ty, out),
    }
}

/// Pushes the in-module types a method def-or-ref names.
fn push_mdor(mdor: &MethodDefOrRef, out: &mut Vec<Entry<TypeDef>>) {
    match mdor {
        MethodDefOrRef::Method(m) => out.extend(m.get().declaring_type.upgrade()),
        MethodDefOrRef::MemberRef(member) => push_member_ref(member, out),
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
    use hao::dotnet::entries::{
        CustomAttributeValue, Event, GenericParamConstraint, Param, Property, TypeSpec,
    };
    use hao::dotnet::il::{Emitter, Instruction, OpCode, Operand};
    use hao::dotnet::signature::PropertySig;
    use hao::prelude::well_known::{SystemCollectionsGenericType, SystemType};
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

    /// A module with an internal `Dead` type and a public `App.P` to hang a
    /// reference to it on.
    fn module_with_unreferenced_helper() -> (Module, Entry<TypeDef>, Entry<TypeDef>) {
        let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let object = module.corlib_type(SystemType::Object).unwrap();
        let dead = module.add_type(TypeDef::new(
            TypeAttributes::NotPublic,
            "Ns",
            "Dead",
            Some(object.clone()),
        ));
        let program = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "App",
            "P",
            Some(object),
        ));
        (module, dead, program)
    }

    fn void_method(name: &str) -> Method {
        Method::public_static(name, MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.ret();
            }),
        )
    }

    fn assert_kept(mut module: Module, what: &str) {
        assert_eq!(remove_unreachable_types(&mut module), 0, "{what}");
        assert!(has_type(&module, "Dead"), "{what}");
        module.write().expect("no dangling reference");
    }

    /// An in-module attribute type `NsAttr(Type t)` applied as
    /// `[NsAttr(typeof(Dead))]`: the blob names `Dead`.
    fn type_argument_attribute(module: &mut Module) -> CustomAttribute {
        let attribute_base = module.corlib_type(SystemType::Attribute).unwrap();
        let system_type = module.corlib_type(SystemType::Type).unwrap();
        let attribute = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "App",
            "NsAttr",
            Some(attribute_base),
        ));
        let ctor = attribute.add_method(Method::new_ctor(vec![TypeSig::class(system_type)]));
        let value = CustomAttributeValue::default().arg(CAValue::Type(Some("Ns.Dead".into())));
        CustomAttribute::new(CustomAttributeCtor::Method(ctor), &value).unwrap()
    }

    #[test]
    fn keeps_a_type_named_by_an_attribute_argument() {
        let (mut module, _, program) = module_with_unreferenced_helper();
        let attribute = type_argument_attribute(&mut module);
        program.get_mut().custom_attributes.push(attribute);
        assert_kept(module, "typeof argument");
    }

    #[test]
    fn keeps_a_generic_constraint_type() {
        let (module, dead, program) = module_with_unreferenced_helper();
        let method = program.add_method(void_method("M"));
        method.get_mut().signature.generic_param_count = 1;
        let mut param = GenericParam::new(0, "T");
        param
            .constraints
            .push(GenericParamConstraint::new(TypeDefOrRef::TypeDef(dead)));
        method.add_generic_param(param);
        assert_kept(module, "generic constraint");
    }

    /// `class P : LinkedList<Dead>`: `Dead` is only an argument of the base type.
    #[test]
    fn keeps_a_base_type_generic_argument() {
        let (mut module, dead, program) = module_with_unreferenced_helper();
        let list = module
            .import_well_known_type(SystemCollectionsGenericType::LinkedList_1)
            .unwrap();
        let base = Entry::new(TypeSpec {
            signature: TypeSig::generic_class(
                list,
                vec![TypeSig::Class(TypeDefOrRef::TypeDef(dead))],
            ),
            custom_attributes: Vec::new(),
        });
        program.get_mut().extends = Some(TypeDefOrRef::TypeSpec(base));
        assert_kept(module, "a base type's generic argument");
    }

    /// `Object.M(Dead)`: `Dead` is only in the reference's signature.
    #[test]
    fn keeps_a_type_in_a_member_reference_signature() {
        let (mut module, dead, program) = module_with_unreferenced_helper();
        let object = module.corlib_type(SystemType::Object).unwrap();
        let TypeDefOrRef::TypeRef(object) = object else {
            panic!("corlib types are references");
        };
        let method = Entry::new(MemberRef {
            parent: MemberRefParent::TypeRef(object),
            name: "M".into(),
            signature: MemberRefSig::Method(MethodSig::new_static(
                TypeSig::VOID,
                vec![TypeSig::Class(TypeDefOrRef::TypeDef(dead))],
            )),
            custom_attributes: Vec::new(),
        });
        program.add_method(void_method("Calls").with_body(Emitter::build(|e| {
            e.op(OpCode::Ldnull)
                .emit(Instruction::new(
                    OpCode::Call,
                    Operand::Token(MemberToken::MemberRef(method)),
                ))
                .ret();
        })));
        assert_kept(module, "a member reference's signature");
    }

    /// A loaded module's own type-spec row for `LinkedList<Dead>` that nothing
    /// uses doesn't keep `Dead`, and goes with it.
    #[test]
    fn drops_reference_rows_naming_a_removed_type() {
        let (mut module, dead, _) = module_with_unreferenced_helper();
        let list = module
            .import_well_known_type(SystemCollectionsGenericType::LinkedList_1)
            .unwrap();
        module.type_specs.push(Entry::new(TypeSpec {
            signature: TypeSig::generic_class(
                list,
                vec![TypeSig::Class(TypeDefOrRef::TypeDef(dead))],
            ),
            custom_attributes: Vec::new(),
        }));
        assert_eq!(remove_unreachable_types(&mut module), 1);
        module.write().expect("no dangling reference row");
    }

    #[test]
    fn keeps_property_and_event_types() {
        let (module, dead, program) = module_with_unreferenced_helper();
        program.add_property(Property {
            name: "Value".into(),
            signature: PropertySig {
                has_this: true,
                ty: TypeSig::class(TypeDefOrRef::TypeDef(dead.clone())),
                params: vec![],
            },
            ..Property::default()
        });
        assert_kept(module, "property type");

        let (module, dead, program) = module_with_unreferenced_helper();
        program.add_event(Event {
            name: "Changed".into(),
            event_type: Some(TypeDefOrRef::TypeDef(dead)),
            ..Event::default()
        });
        assert_kept(module, "event type");
    }

    #[test]
    fn keeps_a_catch_type() {
        let (module, dead, program) = module_with_unreferenced_helper();
        program.add_method(
            Method::public_static("M", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
                Emitter::build(move |e| {
                    e.try_catch(
                        TypeDefOrRef::TypeDef(dead.clone()),
                        |e| {
                            e.op(OpCode::Nop);
                        },
                        |e| {
                            e.op(OpCode::Pop);
                        },
                    );
                    e.ret();
                }),
            ),
        );
        assert_kept(module, "catch type");
    }

    #[test]
    fn keeps_parameter_and_generic_parameter_attribute_types() {
        type AttachAttribute = Box<dyn Fn(&Entry<Method>, CustomAttribute)>;
        let mut attach: Vec<AttachAttribute> = vec![
            Box::new(|method, attribute| {
                let mut param = Param::new(1, "x");
                param.custom_attributes.push(attribute);
                method.get_mut().params.push(Entry::new(param));
            }),
            Box::new(|method, attribute| {
                let mut param = Param::new(0, "");
                param.custom_attributes.push(attribute);
                method.get_mut().params.push(Entry::new(param));
            }),
            Box::new(|method, attribute| {
                method.get_mut().signature.generic_param_count = 1;
                let mut param = GenericParam::new(0, "T");
                param.custom_attributes.push(attribute);
                method.add_generic_param(param);
            }),
        ];
        for (k, attach) in attach.drain(..).enumerate() {
            let (mut module, dead, program) = module_with_unreferenced_helper();
            // `Dead` is the attribute type itself here.
            let attribute_base = module.corlib_type(SystemType::Attribute).unwrap();
            dead.get_mut().extends = Some(attribute_base);
            let ctor = dead.add_method(Method::new_ctor(vec![]));
            let method = program.add_method(
                Method::public_static(
                    "M",
                    MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
                )
                .with_body(Emitter::build(|e| {
                    e.ret();
                })),
            );
            attach(
                &method,
                CustomAttribute::without_arguments(CustomAttributeCtor::Method(ctor)),
            );
            assert_kept(module, &format!("attribute site {k}"));
        }
    }

    #[test]
    fn friend_assemblies_turn_the_pass_off() {
        let (mut module, _, _) = module_with_unreferenced_helper();
        let friend = module
            .corlib_attribute(SystemRuntimeCompilerServicesType::InternalsVisibleToAttribute)
            .unwrap();
        module
            .assembly
            .as_ref()
            .unwrap()
            .get_mut()
            .custom_attributes
            .push(CustomAttribute::without_arguments(friend));
        assert_kept(module, "InternalsVisibleTo");
    }
}
