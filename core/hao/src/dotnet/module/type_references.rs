//! The types a type refers to, and removing types together with the rows
//! that refer to them.
//!
//! [`Module::referenced_types`] lists every type definition of the module one
//! type names anywhere: in its metadata, its members' signatures, their IL
//! and their attributes. Following it from a set of root types gives the
//! types that set needs. [`Module::retain_types`] removes top-level types and
//! leaves the module writable, by also dropping the reference rows that name
//! a removed type.

use std::collections::HashSet;

use super::Module;
use crate::dotnet::entries::{
    CAValue, CustomAttribute, CustomAttributeCtor, Entry, GenericParam, MemberRef, MethodDefOrRef,
    MethodSpec, TypeDef, TypeDefOrRef,
};
use crate::dotnet::il::{HandlerKind, MemberToken, Operand};
use crate::dotnet::signature::{MemberRefSig, MethodSig, TypeSig};

impl Module {
    /// Every type definition of this module that `ty` refers to, in no
    /// particular order and with repeats.
    ///
    /// The references followed are `ty`'s base type, interfaces, explicit
    /// overrides, nested and enclosing types, and generic parameter
    /// constraints; the signatures of its fields, methods, properties and
    /// events; each method body's locals, catch types, IL tokens (with the
    /// generic arguments of a type or method instantiation) and indirect call
    /// signatures; and every attribute on the type, its members, parameters
    /// and generic parameters, with the types its arguments name (`typeof(T)`
    /// and enum values). A type of another assembly is never listed, and a
    /// type reached only by name at run time (reflection) isn't seen.
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// let helper = module.add_type(TypeDef::new(TypeAttributes::NotPublic, "Demo", "Helper", None));
    /// let user = module.add_type(TypeDef::new(TypeAttributes::Public, "Demo", "User", None));
    /// user.add_field(Field::public_static(
    ///     "helper",
    ///     FieldSig { ty: TypeSig::Class(TypeDefOrRef::TypeDef(helper.clone())) },
    /// ));
    ///
    /// assert!(module.referenced_types(&user).contains(&helper));
    /// assert!(!module.referenced_types(&helper).contains(&user));
    /// ```
    pub fn referenced_types(&self, ty: &Entry<TypeDef>) -> Vec<Entry<TypeDef>> {
        let mut referenced = Vec::new();
        collect_type_refs(self, ty, &mut referenced);
        referenced
    }

    /// The type definitions of this module `attribute` names: the attribute's
    /// own type, and the types its arguments name (`typeof(T)` arguments and
    /// enum values). For attributes that sit on no type, such as the
    /// module's and the assembly's; [`referenced_types`](Self::referenced_types)
    /// covers those on a type and its members.
    pub fn types_named_by_attribute(&self, attribute: &CustomAttribute) -> Vec<Entry<TypeDef>> {
        let mut named = Vec::new();
        push_attribute(self, attribute, &mut named);
        named
    }

    /// Keeps the top-level types `keep` accepts and removes the others, each
    /// with the types nested in it. Returns how many top-level types were
    /// removed.
    ///
    /// The type-spec, member-reference and method-spec rows that name a
    /// removed type are removed with it: a loaded module keeps such rows even
    /// when no code uses them, and one naming a type that is gone can't be
    /// written. References from the types that stay (a field of a removed
    /// type, a call into one) are left as they are, so remove only types that
    /// [nothing kept refers to](Self::referenced_types).
    ///
    /// ```
    /// use hao::prelude::*;
    ///
    /// let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    /// let unused = module.add_type(TypeDef::new(TypeAttributes::NotPublic, "Demo", "Unused", None));
    /// let kept = module.add_type(TypeDef::new(TypeAttributes::Public, "Demo", "Kept", None));
    ///
    /// assert_eq!(module.retain_types(|ty| *ty != unused), 1);
    /// assert!(module.types.contains(&kept) && !module.types.contains(&unused));
    /// ```
    #[allow(clippy::mutable_key_type)] // `Entry` keys hash/compare by pointer identity.
    pub fn retain_types(&mut self, mut keep: impl FnMut(&Entry<TypeDef>) -> bool) -> usize {
        let mut dropped: HashSet<Entry<TypeDef>> = HashSet::new();
        let before = self.types.len();
        self.types.retain(|t| {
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
            self.type_specs
                .retain(|spec| !names_dropped(&|out| push_sig(&spec.get().signature, out)));
            self.member_refs
                .retain(|member| !names_dropped(&|out| push_member_ref(member, out)));
            self.method_specs
                .retain(|spec| !names_dropped(&|out| push_method_spec(spec, out)));
        }
        before - self.types.len()
    }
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

/// Appends every in-module [`TypeDef`] that `ty` references through its metadata
/// (base, interfaces, overrides, nested, generic parameters and their
/// constraints, properties, events, attributes and the types their arguments
/// name) and its members' signatures and IL (tokens, indirect call signatures
/// and catch types).
fn collect_type_refs(module: &Module, ty: &Entry<TypeDef>, out: &mut Vec<Entry<TypeDef>>) {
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
        TypeSig::Primitive(_) | TypeSig::Var(_) | TypeSig::MVar(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::il::Emitter;
    use crate::prelude::*;

    fn module_with(names: &[&str]) -> (Module, Vec<Entry<TypeDef>>) {
        let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let types = names
            .iter()
            .map(|name| {
                module.add_type(TypeDef::new(TypeAttributes::NotPublic, "Demo", *name, None))
            })
            .collect();
        (module, types)
    }

    fn class_sig(ty: &Entry<TypeDef>) -> TypeSig {
        TypeSig::Class(TypeDefOrRef::TypeDef(ty.clone()))
    }

    fn method_with_body(owner: &Entry<TypeDef>, body: MethodBody) -> Entry<Method> {
        owner.add_method(
            Method::public_static("M", MethodSig::new_static(TypeSig::VOID, vec![]))
                .with_body(body),
        )
    }

    #[test]
    fn follows_signatures_bases_and_nesting() {
        let (mut module, types) = module_with(&["User", "Base", "FieldType", "Parameter"]);
        let [user, base, field_type, parameter] = &types[..] else {
            unreachable!()
        };
        user.get_mut().extends = Some(TypeDefOrRef::TypeDef(base.clone()));
        user.add_field(Field::public_static(
            "f",
            FieldSig {
                ty: TypeSig::SzArray(Box::new(class_sig(field_type))),
            },
        ));
        user.add_method(Method::public_static(
            "M",
            MethodSig::new_static(TypeSig::VOID, vec![class_sig(parameter)]),
        ));
        let nested = user.add_nested_type(TypeDef::new(
            TypeAttributes::NestedPrivate,
            "",
            "Inner",
            None,
        ));
        let unrelated = module.add_type(TypeDef::new(
            TypeAttributes::NotPublic,
            "Demo",
            "Unrelated",
            None,
        ));

        let referenced = module.referenced_types(user);
        for expected in [base, field_type, parameter, &nested] {
            assert!(referenced.contains(expected), "{}", expected.get().name);
        }
        assert!(!referenced.contains(&unrelated));
        assert!(module.referenced_types(&nested).contains(user));
    }

    #[test]
    fn follows_a_body_through_tokens_locals_and_indirect_calls() {
        let (module, types) = module_with(&["User", "Local", "Callee", "CallSite", "Token"]);
        let [user, local, callee, call_site, token] = &types[..] else {
            unreachable!()
        };
        let target = callee.add_method(
            Method::public_static("Target", MethodSig::new_static(TypeSig::VOID, vec![]))
                .with_body(Emitter::build(|e| {
                    e.ret();
                })),
        );
        method_with_body(
            user,
            Emitter::build(|e| {
                e.declare_local(class_sig(local));
                e.call(target.clone());
                e.ldnull().ldftn(target.clone());
                e.calli(MethodSig::new_static(
                    TypeSig::VOID,
                    vec![class_sig(call_site)],
                ));
                e.emit(Instruction::new(
                    OpCode::Ldtoken,
                    Operand::Token(MemberToken::TypeDef(token.clone())),
                ));
                e.op(OpCode::Pop);
                e.ret();
            }),
        );

        let referenced = module.referenced_types(user);
        for expected in [local, callee, call_site, token] {
            assert!(referenced.contains(expected), "{}", expected.get().name);
        }
    }

    #[test]
    fn retain_types_drops_the_rows_naming_a_removed_type() {
        let (mut module, types) = module_with(&["Kept", "Removed"]);
        let [kept, removed] = &types[..] else {
            unreachable!()
        };
        let nested = removed.add_nested_type(TypeDef::new(
            TypeAttributes::NestedPublic,
            "",
            "Inner",
            None,
        ));
        module.type_specs.push(Entry::new(TypeSpec {
            signature: TypeSig::SzArray(Box::new(class_sig(&nested))),
            custom_attributes: Vec::new(),
        }));
        module.type_specs.push(Entry::new(TypeSpec {
            signature: TypeSig::SzArray(Box::new(class_sig(kept))),
            custom_attributes: Vec::new(),
        }));

        assert_eq!(module.retain_types(|ty| ty != removed), 1);
        assert_eq!(module.type_specs.len(), 1);
        assert!(module.types.contains(kept));
        module.write().expect("the module is still writable");
    }

    #[test]
    fn retain_types_keeping_everything_changes_nothing() {
        let (mut module, _) = module_with(&["A", "B"]);
        let before = module.types.len();
        assert_eq!(module.retain_types(|_| true), 0);
        assert_eq!(module.types.len(), before);
    }
}
