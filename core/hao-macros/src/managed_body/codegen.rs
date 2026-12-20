//! The `emit_*` token builders that [`expand`] composes into the final
//! `Emitter::build(..)` body.
//!
//! Lowering walks the statements in order with a lexical [`Scope`], so every
//! form sees the declared type of the locals it names (for literal widths,
//! unsigned opcodes, boxing and receiver dispatch). While emitting, it records
//! what the fallible preamble must resolve against the module ([`Needs`]); the
//! preamble is generated from that record afterwards.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Expr, Ident, Type};

use super::model::{
    Arg, Catch, Cond, IfCond, Import, ManagedBody, MethodDecl, Operand, ResultSource, Stmt,
    ThisParam, TypeDecl, TypeKind,
};
use super::typing::{binop_opcodes, emit_binop, push_operand, Scope};
use crate::type_token::{Primitive, TypeToken};

/// A generated binding name built from user-chosen parts. Each part is
/// prefixed with its length, so distinct part lists never produce the same
/// identifier (`a_b` + `c` and `a` + `b_c` stay apart).
fn mangled(prefix: &str, parts: &[&str]) -> Ident {
    let mut name = format!("__{prefix}");
    for part in parts {
        name.push_str(&format!("_{}{}", part.len(), part));
    }
    format_ident!("{}", name)
}

/// The preamble binding of a `bind(T)` parameter's resolved `TypeSig`.
fn param_boundsig_ident(name: &Ident) -> Ident {
    mangled("boundsig_param", &[&name.to_string()])
}

/// The preamble binding of a resolved static field token for `Type::field`.
fn static_field_token_ident(type_name: &Ident, field: &Ident) -> Ident {
    mangled("sfield", &[&type_name.to_string(), &field.to_string()])
}

/// The preamble binding of a resolved type token (`box`/`newarr`/cast target).
fn type_token_ident(key: &str) -> Ident {
    mangled("tt", &[key])
}

/// The preamble binding for `new <Type>(..)` with `arity` arguments: the
/// group's constructor taking that many, picked by its catalog call kind.
fn new_obj_ident(type_name: &str, arity: usize) -> Ident {
    mangled("new", &[type_name, &arity.to_string()])
}

/// The local bound for a grouped method, mangled by type so that same-named
/// methods of different grouped types (e.g. three `GetName`s) coexist. Shared
/// with `dotnet_class!`'s bridge so the forwarded name matches the body's.
pub(crate) fn group_method_ident(type_name: &str, m: &str) -> Ident {
    mangled("g", &[type_name, m])
}

/// A stable key for a [`TypeToken`] usable as a type-token preamble binding name;
/// `None` for the shapes whose token this macro does not resolve (arrays,
/// generics, `bind(T)`, verbatim `{ .. }`).
fn type_token_key(ty: &TypeToken) -> Option<String> {
    Some(match ty {
        TypeToken::Primitive(p) => p.keyword().into(),
        TypeToken::Named(id) => format!("named_{id}"),
        TypeToken::Array(_)
        | TypeToken::Ptr(_)
        | TypeToken::ByRef(_)
        | TypeToken::Expr(_)
        | TypeToken::Generic { .. }
        | TypeToken::Bind(_)
        | TypeToken::Register(_)
        | TypeToken::Void => return None,
    })
}

/// The fallible preamble expression resolving `ty` to a [`MemberToken`] type token:
/// a corlib type for a primitive, or the `TypeDefOrRef` of a `types`/`import`-bound
/// `TypeSig` for a `Named` one. `None` for unsupported shapes.
fn type_token_resolve(ty: &TypeToken) -> Option<TokenStream> {
    Some(match ty {
        TypeToken::Primitive(p) => {
            let id = format_ident!("{}", p.system_type());
            quote!(::hao::dotnet::il::MemberToken::from(
                __module.corlib_type(::hao::dotnet::entries::well_known::SystemType::#id)?,
            ))
        }
        TypeToken::Named(id) => quote!(::hao::dotnet::il::MemberToken::from(
            ::hao::dotnet::signature::TypeSig::type_def_or_ref(&#id)
                .ok_or_else(|| ::hao::error::HaoError::NotFound(::std::format!(
                    "`{}` is not a class/value type", ::core::stringify!(#id),
                )))?
                .clone(),
        )),
        TypeToken::Array(_)
        | TypeToken::Ptr(_)
        | TypeToken::ByRef(_)
        | TypeToken::Expr(_)
        | TypeToken::Generic { .. }
        | TypeToken::Bind(_)
        | TypeToken::Register(_)
        | TypeToken::Void => return None,
    })
}

/// Whether a `box x` on a local of this type emits a `box` (a value type) rather
/// than loading a reference as-is. A `Named` type is assumed to be a value type
/// (the user asked to box it).
fn boxes_as_value(ty: &TypeToken) -> bool {
    match ty {
        TypeToken::Primitive(p) => p.is_value_type(),
        TypeToken::Named(_) => true,
        TypeToken::Array(_)
        | TypeToken::Ptr(_)
        | TypeToken::ByRef(_)
        | TypeToken::Expr(_)
        | TypeToken::Generic { .. }
        | TypeToken::Bind(_)
        | TypeToken::Register(_)
        | TypeToken::Void => false,
    }
}

/// The group a receiver of this declared type dispatches grouped calls through:
/// a `types`/`import` name, or a generic instance's open type.
fn group_key(ty: &TypeToken) -> Option<String> {
    match ty {
        TypeToken::Named(id) => Some(id.to_string()),
        TypeToken::Generic { open_type, .. } => Some(open_type.to_string()),
        TypeToken::Primitive(_)
        | TypeToken::Array(_)
        | TypeToken::Ptr(_)
        | TypeToken::ByRef(_)
        | TypeToken::Expr(_)
        | TypeToken::Bind(_)
        | TypeToken::Register(_)
        | TypeToken::Void => None,
    }
}

/// One `obj.Field` access on a bound local, resolved in the preamble.
/// `owner` evaluates to the full name of the type declaring the field.
struct FieldNeed {
    token: Ident,
    owner: TokenStream,
    field: Ident,
}

/// One `new(<value>)` construction, resolved in the preamble.
struct ConstructNeed {
    id: usize,
    owner: Type,
    is_ensure: bool,
    value: Expr,
}

/// What the lowered body references that the preamble resolves against the
/// module, recorded while emitting.
#[derive(Default)]
struct Needs {
    type_tokens: BTreeMap<String, TypeToken>,
    fields: Vec<FieldNeed>,
    static_fields: Vec<(Ident, Ident, Ident)>,
    constructs: Vec<ConstructNeed>,
    new_objs: Vec<(Ident, usize)>,
    type_of: bool,
    init_array: bool,
    errors: Vec<syn::Error>,
}

impl Needs {
    /// Whether anything needs a module to resolve.
    fn any(&self) -> bool {
        !self.type_tokens.is_empty()
            || !self.fields.is_empty()
            || !self.static_fields.is_empty()
            || !self.constructs.is_empty()
            || !self.new_objs.is_empty()
            || self.type_of
            || self.init_array
    }
}

/// Lowering state: grouped-call resolution, the lexical scope, and the record
/// of preamble needs. `Type.M(..)` resolves to the group's method with no
/// receiver; `recv.M(..)` resolves to the group method of `recv`'s declared
/// type in scope (an instance call); anything else is a flat method call.
pub(crate) struct LowerCtx {
    groups: HashSet<(String, String)>,
    /// type name → every member its group imports, in order: `new <Type>(..)`
    /// picks the constructor among them by catalog call kind and arity.
    members: HashMap<String, Vec<String>>,
    /// The method's params, in order, for `boxed_params()`.
    params: Vec<(Ident, TypeToken)>,
    /// Whether argument 0 is `this`, shifting the params to `ldarg 1..`.
    has_this: bool,
    /// The full name of `this`'s type, for `this.Field`.
    this_type_name: Option<TokenStream>,
    scope: Scope,
    /// Each statement's position in a pre-order walk, naming its preamble
    /// bindings uniquely.
    stmt_ids: HashMap<*const Stmt, usize>,
    needs: RefCell<Needs>,
}

impl LowerCtx {
    fn new(mb: &ManagedBody) -> Self {
        let mut groups = HashSet::new();
        let mut members: HashMap<String, Vec<String>> = HashMap::new();
        let mut add = |t: String, m: String| {
            if groups.insert((t.clone(), m.clone())) {
                members.entry(t).or_default().push(m);
            }
        };
        for im in &mb.imports {
            if let Import::Group {
                type_name, methods, ..
            } = im
            {
                for (m, _, _) in methods {
                    add(type_name.to_string(), m.to_string());
                }
            }
        }
        for (t, m) in &mb.bridged_groups {
            add(t.to_string(), m.to_string());
        }
        let mut stmt_ids = HashMap::new();
        Stmt::walk(&mb.body, &mut |s| {
            let next = stmt_ids.len();
            stmt_ids.insert(s as *const Stmt, next);
        });
        let scope = Scope::default();
        if let Some(this) = &mb.this {
            scope.declare(&this_ident(), this.ty.clone());
        }
        for (name, ty) in &mb.params {
            scope.declare(name, ty.clone());
        }
        let this_type_name = mb.this.as_ref().and_then(|this| match &this.type_name {
            Some(name) => Some(quote!(#name)),
            None => this.ty.bind_type().map(bound_type_name),
        });
        Self {
            groups,
            members,
            params: mb.params.clone(),
            has_this: mb.this.is_some(),
            this_type_name,
            scope,
            stmt_ids,
            needs: RefCell::new(Needs::default()),
        }
    }

    fn stmt_id(&self, s: &Stmt) -> usize {
        self.stmt_ids[&(s as *const Stmt)]
    }

    fn error(&self, span: proc_macro2::Span, message: impl std::fmt::Display) {
        self.needs
            .borrow_mut()
            .errors
            .push(syn::Error::new(span, message));
    }

    /// `__tt_<key>.clone()` — the preamble-resolved type token for `ty`
    /// (recorded as needed), or a `compile_error!` for a shape that has none.
    fn type_token(&self, ty: &TypeToken) -> TokenStream {
        match type_token_key(ty) {
            Some(key) => {
                let id = type_token_ident(&key);
                self.needs
                    .borrow_mut()
                    .type_tokens
                    .entry(key)
                    .or_insert_with(|| ty.clone());
                quote!(#id.clone())
            }
            None => quote!(::core::compile_error!(
                "this type has no resolvable type token here (arrays, generics and \
                 `bind(T)` are not supported as a box/cast/`typeof`/`newarr` element)"
            )),
        }
    }

    /// The value type to `box` the local `name` with, or `None` when it is a
    /// reference or unknown (so no `box`).
    fn box_type(&self, name: &Ident) -> Option<TypeToken> {
        self.scope.lookup(name).filter(boxes_as_value)
    }

    /// `#x.load(__e); box T` for a value-type local, or a plain load.
    fn load_boxed(&self, x: &Ident) -> TokenStream {
        match self.box_type(x) {
            Some(t) => {
                let tok = self.type_token(&t);
                quote! { #x.load(__e); __e.box_(#tok); }
            }
            None => quote!(#x.load(__e);),
        }
    }

    /// The element type of the array local `arr`, if known.
    fn element_type(&self, arr: &Ident) -> Option<TypeToken> {
        match self.scope.lookup(arr) {
            Some(TypeToken::Array(inner)) => Some(*inner),
            _ => None,
        }
    }

    /// The field token for a field access in statement `s` on the bound local
    /// `obj` (a `bind(T)`/`register(T)` param or `new` target in scope).
    fn field_token(&self, s: &Stmt, obj: &Ident, field: &Ident) -> TokenStream {
        let owner = match self.scope.lookup(obj) {
            Some(TypeToken::Bind(t) | TypeToken::Register(t)) => Some(bound_type_name(&t)),
            Some(_) if *obj == this_ident() => self.this_type_name.clone(),
            Some(_) | None => None,
        };
        let Some(owner) = owner else {
            self.error(
                obj.span(),
                format!(
                    "field access `{obj}.{field}` requires `{obj}` to be a `bind(T)` local \
                     or the `this` of a `dotnet_class!` instance method"
                ),
            );
            return quote!(::core::unreachable!());
        };
        let token = format_ident!("__field_{}", self.stmt_id(s));
        self.needs.borrow_mut().fields.push(FieldNeed {
            token: token.clone(),
            owner,
            field: field.clone(),
        });
        quote!(#token.clone())
    }

    /// The static field token for `Type::field`.
    fn static_field_token(&self, type_name: &Ident, field: &Ident) -> TokenStream {
        let token = static_field_token_ident(type_name, field);
        let mut needs = self.needs.borrow_mut();
        if !needs.static_fields.iter().any(|(t, _, _)| *t == token) {
            needs
                .static_fields
                .push((token.clone(), type_name.clone(), field.clone()));
        }
        quote!(#token.clone())
    }

    fn uses_type_of(&self) {
        self.needs.borrow_mut().type_of = true;
    }
}

/// The name the receiver of an instance method is bound to in the body.
fn this_ident() -> Ident {
    format_ident!("this")
}

/// `<T as DotnetType>::DOTNET_NAME` — the full name of a bound type.
fn bound_type_name(t: &Type) -> TokenStream {
    quote!(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME)
}

/// The preamble `let`s for a `new(..)` target: its resolved `TypeSig`, its
/// parameterless `.ctor` token and the resolved (field token, constant) pairs.
fn construct_sig_ident(id: usize) -> Ident {
    format_ident!("__csig_{}", id)
}
fn construct_ctor_ident(id: usize) -> Ident {
    format_ident!("__ctor_{}", id)
}
fn construct_fields_ident(id: usize) -> Ident {
    format_ident!("__cfields_{}", id)
}

/// The `register(T)` ensure step: create `T`'s .NET type if the module lacks it.
fn ensure_registered(t: &Type, is_ensure: bool) -> TokenStream {
    if !is_ensure {
        return TokenStream::new();
    }
    quote! {
        if __module
            .find_type_by_full_name(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME)
            .is_none()
        {
            <#t>::register(__module)?;
        }
    }
}

pub(crate) fn call_kind(kind: &Ident) -> syn::Result<TokenStream> {
    Ok(match kind.to_string().as_str() {
        "static" => quote!(::hao::dotnet::il::CallKind::Static),
        "instance" => quote!(::hao::dotnet::il::CallKind::Instance),
        "virtual" => quote!(::hao::dotnet::il::CallKind::Virtual),
        "ctor" => quote!(::hao::dotnet::il::CallKind::Ctor),
        _ => {
            return Err(syn::Error::new(
                kind.span(),
                "call kind must be static/instance/virtual/ctor",
            ))
        }
    })
}

fn emit_args(args: &[Arg], ctx: &LowerCtx) -> TokenStream {
    let mut out = TokenStream::new();
    for a in args {
        out.extend(match a {
            Arg::Local(id) => quote!(#id.load(__e);),
            Arg::Const(e) => quote!(__e.ldc_i4(#e);),
            Arg::Str(e) => quote!(__e.ldstr(#e);),
            Arg::Ref(id) => quote!(__e.ldloca(#id.index);),
            Arg::Null => quote!(__e.ldnull();),
            // `box x`: load the local, and `box` it when it is a value type (a
            // reference-typed local is already an `object`, so load it as-is).
            Arg::Box(id) => ctx.load_boxed(id),
            // `typeof(T)`: `ldtoken T; call Type.GetTypeFromHandle`.
            Arg::Typeof(t) => {
                ctx.uses_type_of();
                let tok = ctx.type_token(t.as_ref());
                quote! { __e.ldtoken(#tok); __e.call(__gettypefromhandle.clone()); }
            }
            // `boxed_params()`: the object[] of boxed params, left on the stack.
            Arg::BoxedParams => emit_boxed_params(ctx),
        });
    }
    out
}

/// Declares the local a `let` binds. Emitted right before the store of its
/// value, after the right-hand side, so `let x = x + 1;` reads the shadowed `x`
/// (declaring only reserves a slot; it emits no IL).
fn declare_local(dst: &Ident, ty: &TypeToken) -> TokenStream {
    let sig = ty.type_sig();
    quote! {
        let #dst: ::hao::dotnet::il::ManagedLocal =
            ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
    }
}

fn emit_call(m: &Ident) -> TokenStream {
    quote!(#m.emit_call(__e);)
}

/// Push a [`ResultSource`] and store it into the `__result` slot, applying the
/// return type's conversion. Shared by `result = <source>;` (store only) and
/// `return <source>;` (store, then branch to the epilogue).
fn emit_result_store(src: &ResultSource, conv: &TokenStream, ctx: &LowerCtx) -> TokenStream {
    match src {
        ResultSource::Local(s) => quote! { #s.load(__e); #conv __result.store(__e); },
        ResultSource::Const(c) => quote! { __e.ldc_i4(#c); #conv __result.store(__e); },
        ResultSource::Null => quote! { __e.ldnull(); __result.store(__e); },
        ResultSource::RecvCall { recv, m, args } => {
            let call = emit_recv_call(recv, m, args, ctx);
            quote! { #call #conv __result.store(__e); }
        }
        ResultSource::Call { m, args } => {
            let a = emit_args(args, ctx);
            let call = emit_call(m);
            quote! { #a #call #conv __result.store(__e); }
        }
    }
}

/// Lower one block: a nested scope whose `let`s become visible to the
/// statements after them. `in_loop` is true when these statements are
/// (transitively) inside a `for`/`while`/`loop` body, so `continue;` has a
/// `__continue` label to branch to.
fn emit_stmts(
    stmts: &[Stmt],
    rty: &TypeToken,
    leave: &TokenStream,
    in_loop: bool,
    ctx: &LowerCtx,
) -> TokenStream {
    ctx.scope.nested(|| {
        let mut out = TokenStream::new();
        for s in stmts {
            out.extend(emit_stmt(s, rty, leave, in_loop, ctx));
            // Declared after its right-hand side is lowered, so the RHS still
            // sees a shadowed outer local of the same name.
            if let Some((dst, ty)) = s.declared_local() {
                ctx.scope.declare(dst, ty);
            }
        }
        out
    })
}

fn emit_stmt(
    s: &Stmt,
    rty: &TypeToken,
    leave: &TokenStream,
    in_loop: bool,
    ctx: &LowerCtx,
) -> TokenStream {
    let conv = rty.result_conv();
    match s {
        Stmt::LetStr { dst, ty, s } => {
            let decl = declare_local(dst, ty);
            quote! { __e.ldstr(#s); #decl #dst.store(__e); }
        }
        Stmt::LetLen { dst, arr } => emit_array_length(dst, arr),
        Stmt::LetRecvCall {
            dst,
            ty,
            recv,
            m,
            args,
        } => {
            let decl = declare_local(dst, ty);
            let call = emit_recv_call(recv, m, args, ctx);
            quote! { #call #decl #dst.store(__e); }
        }
        Stmt::LetCall { dst, ty, m, args } => {
            let decl = declare_local(dst, ty);
            let a = emit_args(args, ctx);
            let call = emit_call(m);
            quote! { #a #call #decl #dst.store(__e); }
        }
        Stmt::LetNewObj {
            dst,
            ty,
            type_name,
            args,
        } => {
            // `new <Type>(args)` → `newobj` the group's constructor taking that
            // many arguments, resolved in the preamble (see `emit_new_objs`).
            let decl = declare_local(dst, ty);
            let a = emit_args(args, ctx);
            let entry = (type_name.clone(), args.len());
            let mut needs = ctx.needs.borrow_mut();
            if !needs.new_objs.contains(&entry) {
                needs.new_objs.push(entry);
            }
            let call = emit_call(&new_obj_ident(&type_name.to_string(), args.len()));
            quote! { #a #call #decl #dst.store(__e); }
        }
        Stmt::LetRaw {
            dst,
            ty,
            binding,
            body,
        } => {
            let decl = declare_local(dst, ty);
            quote! {
                { let #binding: &mut ::hao::dotnet::il::Emitter = &mut *__e; #body }
                #decl #dst.store(__e);
            }
        }
        Stmt::LetArrayIndex { dst, ty, arr, idx } => {
            let decl = declare_local(dst, ty);
            let push = push_operand(idx, Some(Primitive::I32));
            quote! { #arr.load(__e); #push #arr.load_elem(__e); #decl #dst.store(__e); }
        }
        Stmt::LetArrayAlloc { dst, ty, n } => {
            let TypeToken::Array(elem) = ty else {
                return quote! {
                    ::core::compile_error!("`array(n)` requires an array (`[T]`) local type");
                };
            };
            let decl = declare_local(dst, ty);
            let push = push_operand(n, Some(Primitive::I32));
            let tok = ctx.type_token(elem);
            quote! { #push __e.newarr(#tok); #decl #dst.store(__e); }
        }
        Stmt::LetBox { dst, ty, src } => {
            let decl = declare_local(dst, ty);
            let push = ctx.load_boxed(src);
            quote! { #push #decl #dst.store(__e); }
        }
        Stmt::LetCast {
            dst,
            ty,
            src,
            target,
            unbox,
        } => {
            let decl = declare_local(dst, ty);
            let tok = ctx.type_token(target);
            let cast = if *unbox {
                quote!(__e.unbox_any(#tok);)
            } else {
                quote!(__e.castclass(#tok);)
            };
            quote! { #src.load(__e); #cast #decl #dst.store(__e); }
        }
        Stmt::LetTypeof { dst, ty, target } => {
            let decl = declare_local(dst, ty);
            ctx.uses_type_of();
            let tok = ctx.type_token(target);
            quote! {
                __e.ldtoken(#tok);
                __e.call(__gettypefromhandle.clone());
                #decl #dst.store(__e);
            }
        }
        Stmt::LetBoxedParams { dst, ty } => {
            let decl = declare_local(dst, ty);
            let seq = emit_boxed_params(ctx);
            quote! { #seq #decl #dst.store(__e); }
        }
        Stmt::InitArray {
            arr,
            type_name,
            field,
        } => {
            let push = push_operand(arr, None);
            let token = ctx.static_field_token(type_name, field);
            ctx.needs.borrow_mut().init_array = true;
            quote! {
                #push
                __e.ldtoken(#token);
                __e.call(__init_array.clone());
            }
        }
        Stmt::LetConst { dst, ty, v } => {
            let decl = declare_local(dst, ty);
            let push = push_operand(v, ty.primitive());
            quote! { #push #decl #dst.store(__e); }
        }
        Stmt::LetBinop { dst, ty, a, op, b } => {
            let decl = declare_local(dst, ty);
            let value = emit_binop(&ctx.scope, a, *op, b, ty.primitive());
            quote! { #value #decl #dst.store(__e); }
        }
        Stmt::LetField {
            dst,
            ty,
            obj,
            field,
        } => {
            let decl = declare_local(dst, ty);
            // `arr.Length` on an array local is its length (`ldlen`); on a bound
            // object it is an ordinary field named `Length`.
            if field == "Length" && ctx.element_type(obj).is_some() {
                return emit_array_length(dst, obj);
            }
            let token = ctx.field_token(s, obj, field);
            quote! { #obj.load_receiver(__e); __e.ldfld(#token); #decl #dst.store(__e); }
        }
        Stmt::LetFieldAddr {
            dst,
            ty,
            obj,
            field,
        } => {
            let decl = declare_local(dst, ty);
            let token = ctx.field_token(s, obj, field);
            quote! { #obj.load_receiver(__e); __e.ldflda(#token); #decl #dst.store(__e); }
        }
        Stmt::LetStaticField {
            dst,
            ty,
            type_name,
            field,
        } => {
            let decl = declare_local(dst, ty);
            let token = ctx.static_field_token(type_name, field);
            quote! { __e.ldsfld(#token); #decl #dst.store(__e); }
        }
        Stmt::StaticFieldStore {
            type_name,
            field,
            val,
        } => {
            let token = ctx.static_field_token(type_name, field);
            let push = push_operand(val, None);
            quote! { #push __e.stsfld(#token); }
        }
        Stmt::StaticFieldStoreBinop {
            type_name,
            field,
            a,
            op,
            b,
        } => {
            let token = ctx.static_field_token(type_name, field);
            let value = emit_binop(&ctx.scope, a, *op, b, None);
            quote! { #value __e.stsfld(#token); }
        }
        Stmt::FieldStore { obj, field, val } => {
            let token = ctx.field_token(s, obj, field);
            let push = push_operand(val, None);
            quote! { #obj.load_receiver(__e); #push __e.stfld(#token); }
        }
        Stmt::FieldStoreBinop {
            obj,
            field,
            a,
            op,
            b,
        } => {
            let token = ctx.field_token(s, obj, field);
            let value = emit_binop(&ctx.scope, a, *op, b, None);
            quote! { #obj.load_receiver(__e); #value __e.stfld(#token); }
        }
        Stmt::Construct { dst, ty, value } => emit_construct(s, dst, ty, value, ctx),
        Stmt::SetResult(src) => emit_result_store(src, &conv, ctx),
        Stmt::ReturnValue(src) => {
            let store = emit_result_store(src, &conv, ctx);
            quote! { #store __e.branch(#leave, __done); }
        }
        Stmt::DiscardRecvCall { recv, m, args } => {
            let call = emit_recv_call(recv, m, args, ctx);
            quote! { #call __e.pop(); }
        }
        Stmt::DiscardCall { m, args } => {
            let a = emit_args(args, ctx);
            let call = emit_call(m);
            quote! { #a #call __e.pop(); }
        }
        Stmt::Return => quote! { __e.branch(#leave, __done); },
        Stmt::Continue => {
            if in_loop {
                quote! { __e.branch(::hao::dotnet::il::OpCode::Br, __continue); }
            } else {
                quote! { ::core::compile_error!("`continue;` is only valid inside a loop"); }
            }
        }
        Stmt::Assign { x, src } => {
            let push = push_operand(src, ctx.scope.primitive(x));
            quote! { #push #x.store(__e); }
        }
        // Loops are emitted manually (not via `Emitter::while_loop`) so each has a
        // `__continue` label a nested `continue;` can branch to. Block-scoped, so
        // nested loops' `__continue`/`__idx` shadow correctly. A `for`'s
        // `__continue` precedes the index bump, so `continue;` still advances.
        Stmt::For { x, ty, arr, body } => {
            let xdecl = ty.type_sig();
            let b = ctx.scope.nested(|| {
                ctx.scope.declare(x, ty.clone());
                emit_stmts(body, rty, leave, true, ctx)
            });
            quote! {{
                let __continue = __e.label();
                let __top = __e.label();
                let __end = __e.label();
                let __idx = ::hao::dotnet::il::ManagedLocal::declare(__e, ::hao::dotnet::signature::TypeSig::INT32);
                __e.ldc_i4(0);
                __idx.store(__e);
                let #x: ::hao::dotnet::il::ManagedLocal =
                    ::hao::dotnet::il::ManagedLocal::declare(__e, #xdecl);
                __e.mark(__top);
                __idx.load(__e);
                #arr.load(__e);
                __e.op(::hao::dotnet::il::OpCode::Ldlen)
                    .op(::hao::dotnet::il::OpCode::Conv_I4)
                    .op(::hao::dotnet::il::OpCode::Clt);
                __e.branch(::hao::dotnet::il::OpCode::Brfalse, __end);
                #arr.load(__e);
                __idx.load(__e);
                #arr.load_elem(__e);
                #x.store(__e);
                #b
                __e.mark(__continue);
                __idx.load(__e);
                __e.ldc_i4(1).op(::hao::dotnet::il::OpCode::Add);
                __idx.store(__e);
                __e.branch(::hao::dotnet::il::OpCode::Br, __top);
                __e.mark(__end);
            }}
        }
        Stmt::Loop { body } => {
            let b = emit_stmts(body, rty, leave, true, ctx);
            quote! {{
                let __continue = __e.label();
                __e.mark(__continue);
                #b
                __e.branch(::hao::dotnet::il::OpCode::Br, __continue);
            }}
        }
        Stmt::While { cond, body } => {
            let b = emit_stmts(body, rty, leave, true, ctx);
            match cond {
                // A single (possibly-negated-leaf lowers verbatim as the former
                // single-condition loop test: `cond; brfalse end`.
                Cond::Leaf(leaf) => {
                    let condtoks = emit_cond_value(leaf, ctx);
                    quote! {{
                        let __continue = __e.label();
                        let __end = __e.label();
                        __e.mark(__continue);
                        #condtoks
                        __e.branch(::hao::dotnet::il::OpCode::Brfalse, __end);
                        #b
                        __e.branch(::hao::dotnet::il::OpCode::Br, __continue);
                        __e.mark(__end);
                    }}
                }
                // A composed condition short-circuits to the loop exit when false.
                Cond::Not(_) | Cond::And(..) | Cond::Or(..) => {
                    let mut n: u32 = 0;
                    let end = cond_label(&mut n);
                    let bf = emit_branch_if_false(cond, &end, ctx, &mut n);
                    quote! {{
                        let __continue = __e.label();
                        let #end = __e.label();
                        __e.mark(__continue);
                        #bf
                        #b
                        __e.branch(::hao::dotnet::il::OpCode::Br, __continue);
                        __e.mark(#end);
                    }}
                }
            }
        }
        Stmt::Switch {
            idx,
            cases,
            default,
        } => {
            let push = push_operand(idx, Some(Primitive::I32));
            let labels = cases.iter().map(|_| quote!(__e.label()));
            let dflt = emit_stmts(default, rty, leave, in_loop, ctx);
            let arms: Vec<TokenStream> = cases
                .iter()
                .enumerate()
                .map(|(i, case)| {
                    let body = emit_stmts(case, rty, leave, in_loop, ctx);
                    quote! {
                        __e.mark(__cases[#i]);
                        #body
                        __e.branch(::hao::dotnet::il::OpCode::Br, __end);
                    }
                })
                .collect();
            quote! {{
                let __end = __e.label();
                let __cases: ::std::vec::Vec<::hao::dotnet::il::EmitLabel> =
                    ::std::vec![ #(#labels),* ];
                #push
                __e.switch(__cases.clone());
                #dflt
                __e.branch(::hao::dotnet::il::OpCode::Br, __end);
                #(#arms)*
                __e.mark(__end);
            }}
        }
        // A bare leaf (or a negated leaf) keeps the former single-condition
        // lowering verbatim (`if_then`/`if_else`, or the `brtrue`-skip for `!`);
        // `&&`/`||` build a short-circuit branch chain instead.
        Stmt::If { cond, then, els } => match cond {
            Cond::Leaf(leaf) => emit_leaf_if(leaf, false, then, els, rty, leave, in_loop, ctx),
            Cond::Not(inner) if matches!(**inner, Cond::Leaf(_)) => {
                let Cond::Leaf(leaf) = &**inner else {
                    unreachable!()
                };
                emit_leaf_if(leaf, true, then, els, rty, leave, in_loop, ctx)
            }
            Cond::Not(_) | Cond::And(..) | Cond::Or(..) => {
                emit_composed_if(cond, then, els, rty, leave, in_loop, ctx)
            }
        },
        Stmt::Raw {
            binding,
            result_binding,
            body,
        } => match result_binding {
            Some(r) => quote! {
                {
                    let #r: ::hao::dotnet::il::ManagedLocal = __result;
                    let #binding: &mut ::hao::dotnet::il::Emitter = &mut *__e;
                    #body
                }
            },
            None => quote! {
                { let #binding: &mut ::hao::dotnet::il::Emitter = &mut *__e; #body }
            },
        },
        Stmt::AssignRecvCall { x, recv, m, args } => {
            let call = emit_recv_call(recv, m, args, ctx);
            quote! { #call #x.store(__e); }
        }
        Stmt::AssignCall { x, m, args } => {
            let a = emit_args(args, ctx);
            let call = emit_call(m);
            quote! { #a #call #x.store(__e); }
        }
        Stmt::AssignArrayIndex { x, arr, idx } => {
            let push = push_operand(idx, Some(Primitive::I32));
            quote! { #arr.load(__e); #push #arr.load_elem(__e); #x.store(__e); }
        }
        Stmt::AssignBinop { x, a, op, b } => {
            let value = emit_binop(&ctx.scope, a, *op, b, ctx.scope.primitive(x));
            quote! { #value #x.store(__e); }
        }
        Stmt::Compound { x, op, b } => {
            let ty = ctx.scope.primitive(x);
            let push = push_operand(
                b,
                if op.is_shift() {
                    Some(Primitive::I32)
                } else {
                    ty
                },
            );
            let code = binop_opcodes(*op, ty);
            quote! { #x.load(__e); #push #code #x.store(__e); }
        }
        Stmt::ArrayStore { arr, idx, val } => {
            let element = ctx.element_type(arr);
            let pi = push_operand(idx, Some(Primitive::I32));
            let pv = push_operand(val, element.as_ref().and_then(TypeToken::primitive));
            let boxing = autobox_for_object_array(element.as_ref(), val, ctx);
            quote! { #arr.load(__e); #pi #pv #boxing #arr.store_elem(__e); }
        }
        Stmt::VoidRecvCall { recv, m, args } => emit_recv_call(recv, m, args, ctx),
        Stmt::VoidCall { m, args } => {
            let a = emit_args(args, ctx);
            let call = emit_call(m);
            quote! { #a #call }
        }
    }
}

/// `let dst: i32 = len(arr);` / `arr.Length` — `ldlen; conv.i4`.
fn emit_array_length(dst: &Ident, arr: &Ident) -> TokenStream {
    quote! {
        let #dst: ::hao::dotnet::il::ManagedLocal =
            ::hao::dotnet::il::ManagedLocal::declare(__e, ::hao::dotnet::signature::TypeSig::INT32);
        #arr.load(__e);
        __e.op(::hao::dotnet::il::OpCode::Ldlen).op(::hao::dotnet::il::OpCode::Conv_I4);
        #dst.store(__e);
    }
}

/// `let dst: bind(T) = new(<value>);` — `newobj` the type's parameterless
/// constructor, then `stfld` each (constant) field of `value.dotnet_object()`.
fn emit_construct(
    s: &Stmt,
    dst: &Ident,
    ty: &TypeToken,
    value: &Expr,
    ctx: &LowerCtx,
) -> TokenStream {
    let Some(owner) = ty.bind_type() else {
        ctx.error(dst.span(), "`new(..)` requires a `bind(T)` target type");
        return TokenStream::new();
    };
    let id = ctx.stmt_id(s);
    ctx.needs.borrow_mut().constructs.push(ConstructNeed {
        id,
        owner: owner.clone(),
        is_ensure: ty.is_ensure(),
        value: value.clone(),
    });
    let sig = construct_sig_ident(id);
    let ctor = construct_ctor_ident(id);
    let cfields = construct_fields_ident(id);
    quote! {
        #[allow(non_snake_case)]
        let #dst: ::hao::dotnet::il::ManagedLocal =
            ::hao::dotnet::il::ManagedLocal::declare(__e, #sig.clone());
        __e.newobj(#ctor.clone());
        #dst.store(__e);
        for (__f, __c) in &#cfields {
            #dst.load_receiver(__e);
            __e.load_const(__c);
            __e.stfld(__f.clone());
        }
    }
}

/// Emit the IL that pushes a leaf condition's truth value onto the stack (an
/// `i4` 0/1 for a comparison, or the raw call/local result for a truthiness
/// test). Shared by the single-condition lowering and the short-circuit chains.
fn emit_cond_value(cond: &IfCond, ctx: &LowerCtx) -> TokenStream {
    match cond {
        IfCond::Cmp { a, op, b } => {
            let ty = ctx.scope.primitive(a).or_else(|| ctx.scope.primitive(b));
            let code = binop_opcodes(*op, ty);
            quote! { #a.load(__e); #b.load(__e); #code }
        }
        IfCond::RecvCall { recv, m, args } => emit_recv_call(recv, m, args, ctx),
        IfCond::Call { m, args } => {
            let a = emit_args(args, ctx);
            let call = emit_call(m);
            quote! { #a #call }
        }
        IfCond::IsInst { x, ty } => {
            let tok = ctx.type_token(ty.as_ref());
            quote! { #x.load(__e); __e.isinst(#tok); }
        }
        IfCond::Truthy(x) => quote!(#x.load(__e);),
    }
}

/// The `box` to insert before a `store_elem` when storing into an `[object]`
/// array: the array holds references, so a value-type element is boxed first.
/// Empty for non-object arrays and reference/null values.
fn autobox_for_object_array(
    element: Option<&TypeToken>,
    val: &Operand,
    ctx: &LowerCtx,
) -> TokenStream {
    if !matches!(element, Some(TypeToken::Primitive(Primitive::Object))) {
        return TokenStream::new();
    }
    let ty = match val {
        // A value-type local is boxed; a reference/unknown local is not.
        Operand::Local(x) => match ctx.box_type(x) {
            Some(t) => t,
            None => return TokenStream::new(),
        },
        Operand::Int(_) | Operand::Const(_) => TypeToken::Primitive(Primitive::I32),
        Operand::Float(_) => TypeToken::Primitive(Primitive::F64),
        Operand::Null => return TokenStream::new(),
    };
    let tok = ctx.type_token(&ty);
    quote!(__e.box_(#tok);)
}

/// The former single-condition `if` lowering: a leaf (optionally negated by a
/// single `!`) via `if_then`/`if_else`, with `if !cond { t }` emitting the
/// `brtrue`-skip. Kept verbatim so a plain `if`/`else` emits identical IL.
#[allow(clippy::too_many_arguments)]
fn emit_leaf_if(
    leaf: &IfCond,
    not: bool,
    then: &[Stmt],
    els: &Option<Vec<Stmt>>,
    rty: &TypeToken,
    leave: &TokenStream,
    in_loop: bool,
    ctx: &LowerCtx,
) -> TokenStream {
    let condtoks = emit_cond_value(leaf, ctx);
    let t = emit_stmts(then, rty, leave, in_loop, ctx);
    match (not, els) {
        // `if cond { t } else { e }`
        (false, Some(els)) => {
            let e = emit_stmts(els, rty, leave, in_loop, ctx);
            quote! { #condtoks __e.if_else(|__e| { #t }, |__e| { #e }); }
        }
        (false, None) => quote! { #condtoks __e.if_then(|__e| { #t }); },
        // `if !cond { t } else { e }` ≡ `if cond { e } else { t }`.
        (true, Some(els)) => {
            let e = emit_stmts(els, rty, leave, in_loop, ctx);
            quote! { #condtoks __e.if_else(|__e| { #e }, |__e| { #t }); }
        }
        // `if !cond { t }` — run `t` when the condition is false (brtrue skips it
        // when true/non-null), the mirror of `if_then`'s brfalse.
        (true, None) => quote! {
            #condtoks
            {
                let __skip = __e.label();
                __e.branch(::hao::dotnet::il::OpCode::Brtrue, __skip);
                #t
                __e.mark(__skip);
            }
        },
    }
}

/// A fresh label ident for a short-circuit branch chain (`__cc_<n>`); unique per
/// `if`/`while`, so nested chains in the same block never collide.
fn cond_label(n: &mut u32) -> Ident {
    let id = format_ident!("__cc_{}", *n);
    *n += 1;
    id
}

/// Emit code that evaluates `cond` with short-circuit semantics and branches to
/// `target` when the whole condition is **false** (falling through when true).
fn emit_branch_if_false(cond: &Cond, target: &Ident, ctx: &LowerCtx, n: &mut u32) -> TokenStream {
    match cond {
        Cond::Leaf(leaf) => {
            let v = emit_cond_value(leaf, ctx);
            quote! { #v __e.branch(::hao::dotnet::il::OpCode::Brfalse, #target); }
        }
        Cond::Not(inner) => emit_branch_if_true(inner, target, ctx, n),
        // `l && r` false ⇐ either operand false: short-circuit on the first.
        Cond::And(l, r) => {
            let a = emit_branch_if_false(l, target, ctx, n);
            let b = emit_branch_if_false(r, target, ctx, n);
            quote! { #a #b }
        }
        // `l || r` false ⇐ both false: if `l` is true, skip past `r` (fall through
        // to the true continuation); otherwise test `r`.
        Cond::Or(l, r) => {
            let keep = cond_label(n);
            let a = emit_branch_if_true(l, &keep, ctx, n);
            let b = emit_branch_if_false(r, target, ctx, n);
            quote! {
                let #keep = __e.label();
                #a
                #b
                __e.mark(#keep);
            }
        }
    }
}

/// The dual of [`emit_branch_if_false`]: branch to `target` when `cond` is
/// **true**, falling through when false.
fn emit_branch_if_true(cond: &Cond, target: &Ident, ctx: &LowerCtx, n: &mut u32) -> TokenStream {
    match cond {
        Cond::Leaf(leaf) => {
            let v = emit_cond_value(leaf, ctx);
            quote! { #v __e.branch(::hao::dotnet::il::OpCode::Brtrue, #target); }
        }
        Cond::Not(inner) => emit_branch_if_false(inner, target, ctx, n),
        // `l || r` true ⇐ either operand true: short-circuit on the first.
        Cond::Or(l, r) => {
            let a = emit_branch_if_true(l, target, ctx, n);
            let b = emit_branch_if_true(r, target, ctx, n);
            quote! { #a #b }
        }
        // `l && r` true ⇐ both true: if `l` is false, skip past `r`; else test `r`.
        Cond::And(l, r) => {
            let skip = cond_label(n);
            let a = emit_branch_if_false(l, &skip, ctx, n);
            let b = emit_branch_if_true(r, target, ctx, n);
            quote! {
                let #skip = __e.label();
                #a
                #b
                __e.mark(#skip);
            }
        }
    }
}

/// A composed `if` (`&&`/`||`/`!`/parentheses): evaluate the condition with
/// short-circuit branches to an `else`/skip label, then the arm bodies.
#[allow(clippy::too_many_arguments)]
fn emit_composed_if(
    cond: &Cond,
    then: &[Stmt],
    els: &Option<Vec<Stmt>>,
    rty: &TypeToken,
    leave: &TokenStream,
    in_loop: bool,
    ctx: &LowerCtx,
) -> TokenStream {
    let mut n: u32 = 0;
    let elsel = cond_label(&mut n);
    match els {
        None => {
            let bf = emit_branch_if_false(cond, &elsel, ctx, &mut n);
            let t = emit_stmts(then, rty, leave, in_loop, ctx);
            quote! {{
                let #elsel = __e.label();
                #bf
                #t
                __e.mark(#elsel);
            }}
        }
        Some(els) => {
            let endl = cond_label(&mut n);
            let bf = emit_branch_if_false(cond, &elsel, ctx, &mut n);
            let t = emit_stmts(then, rty, leave, in_loop, ctx);
            let e = emit_stmts(els, rty, leave, in_loop, ctx);
            quote! {{
                let #elsel = __e.label();
                let #endl = __e.label();
                #bf
                #t
                __e.branch(::hao::dotnet::il::OpCode::Br, #endl);
                __e.mark(#elsel);
                #e
                __e.mark(#endl);
            }}
        }
    }
}

fn emit_type_decls(types: &[TypeDecl]) -> TokenStream {
    let mut out = TokenStream::new();
    for t in types {
        let name = &t.name;
        let expr = &t.expr;
        let sig = match t.kind {
            TypeKind::Class => quote!(::hao::dotnet::signature::TypeSig::class(#expr)),
            TypeKind::ValueType => quote!(::hao::dotnet::signature::TypeSig::value_type(#expr)),
            TypeKind::Array => quote!(::hao::dotnet::signature::TypeSig::sz_array(#expr.clone())),
            TypeKind::Sig => quote!(::core::clone::Clone::clone(&#expr)),
        };
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let #name: ::hao::dotnet::signature::TypeSig = #sig;
        });
    }
    out
}

/// Lowers an `import { .. }` block: each entry is resolved against `__module`
/// (fallible, so it lives in the module-present closure) and bound to a local of
/// the same shape the `types {}` / `methods {}` blocks produce — a `TypeSig` for
/// a type, a `ManagedMethod` for a method — so the body references it identically.
fn emit_import_decls(imports: &[Import]) -> syn::Result<TokenStream> {
    let mut out = TokenStream::new();
    for im in imports {
        match im {
            Import::Type {
                name,
                value_type,
                ty,
            } => {
                let sig = if *value_type {
                    quote!(::hao::dotnet::signature::TypeSig::value_type(__module.corlib_type(#ty)?))
                } else {
                    quote!(::hao::dotnet::signature::TypeSig::class(__module.corlib_type(#ty)?))
                };
                out.extend(quote! {
                    #[allow(non_snake_case, unused_variables)]
                    let #name: ::hao::dotnet::signature::TypeSig = #sig;
                });
            }
            Import::Method {
                name,
                kind,
                wk,
                method_args,
            } => {
                let arg_sigs: Vec<TokenStream> = method_args.iter().map(|a| a.type_sig()).collect();
                out.extend(emit_wk_method(name, kind, &quote!(#wk), &arg_sigs)?);
            }
            // `class Type { [kind] M, .. }`: the type (usable in sigs) + its
            // methods, each bound as `__g_Type_M` (mangled by type so same-named
            // methods of different groups coexist). The call *form* is decided at
            // the call site — `Type.M(..)` is a no-receiver group call, `recv.M(..)`
            // a grouped instance call resolved by the receiver's type — so no kind
            // is needed here.
            Import::Group {
                type_name,
                ty,
                type_args,
                methods,
            } => {
                // Bind the (open, for a generic group) type as a `TypeSig`, usable in
                // signatures and as the open of a `Name<Args>` local type. The
                // registry import references a nested type through its enclosing
                // type and makes a value type `valuetype`, so a struct local (a
                // `List<T>.Enumerator`) is called through its address.
                out.extend(quote! {
                    #[allow(non_snake_case, unused_variables)]
                    let #type_name: ::hao::dotnet::signature::TypeSig =
                        ::hao::dotnet::entries::well_known::RegistryImport::import_into(#ty, __module)?;
                });
                let arg_sigs: Vec<TokenStream> = type_args.iter().map(|a| a.type_sig()).collect();
                for (m, kind, wk) in methods {
                    let gid = group_method_ident(&type_name.to_string(), &m.to_string());
                    if arg_sigs.is_empty() {
                        out.extend(emit_wk_method(&gid, kind, &quote!(#wk), &[])?);
                    } else {
                        // A generic-instance group: each method is imported
                        // instantiated for the group's type arguments.
                        out.extend(emit_wk_method_generic(&gid, kind, &quote!(#wk), &arg_sigs)?);
                    }
                }
            }
            // `<Path>;` — bound via `RegistryImport`; a registry type yields a
            // `TypeSig`, a registry method a `ManagedMethod` (its Rust type picks
            // the impl). Used identically to a `type`/`class` or flat-method import.
            Import::Bare { name, path } => {
                out.extend(quote! {
                    #[allow(non_snake_case, unused_variables)]
                    let #name = ::hao::dotnet::entries::well_known::RegistryImport::import_into(
                        #path, __module,
                    )?;
                });
            }
        }
    }
    Ok(out)
}

/// `let name = ManagedMethod::new(import_well_known_method(wk)?, kind)` where
/// `kind` is the explicit `CallKind` or — when omitted — derived from the catalog:
/// a static method → `Static`; an instance method → `Instance` (`call`) when its
/// declaring type is a value type (callvirt is illegal on a value-type receiver),
/// else `Virtual` (`callvirt`).
fn emit_wk_method(
    name: &Ident,
    kind: &Option<Ident>,
    wk: &TokenStream,
    method_arg_sigs: &[TokenStream],
) -> syn::Result<TokenStream> {
    let kind_toks = match kind {
        Some(k) => {
            let ck = call_kind(k)?;
            quote!(#ck)
        }
        None => quote!(
            ::hao::dotnet::entries::well_known::WellKnownMethod::from(__wk).default_call_kind()
        ),
    };
    // A generic method is imported instantiated (a `MethodSpec`).
    let import = if method_arg_sigs.is_empty() {
        quote!(__module.import_well_known_method(__wk)?)
    } else {
        quote!(__module.import_well_known_method_generic(__wk, &[], &[ #(#method_arg_sigs),* ])?)
    };
    Ok(quote! {
        #[allow(non_snake_case, unused_variables)]
        let #name: ::hao::dotnet::il::ManagedMethod = {
            let __wk = #wk;
            ::hao::dotnet::il::ManagedMethod::new(
                #import,
                #kind_toks,
            )
        };
    })
}

/// Like [`emit_wk_method`], but for a method of a *generic instance*: the method is
/// imported instantiated for `type_arg_sigs` via `import_well_known_method_generic`
/// (a `MemberRef`/`MethodSpec` on the constructed type).
fn emit_wk_method_generic(
    name: &Ident,
    kind: &Option<Ident>,
    wk: &TokenStream,
    type_arg_sigs: &[TokenStream],
) -> syn::Result<TokenStream> {
    let kind_toks = match kind {
        Some(k) => {
            let ck = call_kind(k)?;
            quote!(#ck)
        }
        None => quote!(
            ::hao::dotnet::entries::well_known::WellKnownMethod::from(__wk).default_call_kind()
        ),
    };
    Ok(quote! {
        #[allow(non_snake_case, unused_variables)]
        let #name: ::hao::dotnet::il::ManagedMethod = {
            let __wk = #wk;
            ::hao::dotnet::il::ManagedMethod::new(
                __module.import_well_known_method_generic(
                    __wk,
                    &[ #(#type_arg_sigs),* ],
                    &[],
                )?,
                #kind_toks,
            )
        };
    })
}

/// Binds each pre-built import method forwarded by `dotnet_class!`: `let name = expr;`.
fn emit_imported(imported: &[(Ident, syn::Expr)]) -> TokenStream {
    let mut out = TokenStream::new();
    for (name, expr) in imported {
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let #name = #expr;
        });
    }
    out
}

/// A receiver-method call, resolved three ways:
/// - `(recv, m)` is a grouped `(type, method)` → `recv` names the type; emit the
///   grouped method with no receiver (a type-qualified static call).
/// - else `recv`'s declared type in scope has a grouped method `m` → emit it and
///   load the receiver (a grouped instance call, resolved by the receiver's type).
/// - else → the flat method `m`, receiver loaded (a non-group / inherited call).
fn emit_recv_call(recv: &Ident, m: &Ident, args: &[Arg], ctx: &LowerCtx) -> TokenStream {
    let a = emit_args(args, ctx);
    let (recv_s, m_s) = (recv.to_string(), m.to_string());
    let declared = ctx.scope.lookup(recv);
    if declared.is_none() && ctx.groups.contains(&(recv_s.clone(), m_s.clone())) {
        let call = emit_call(&group_method_ident(&recv_s, &m_s));
        return quote! { #a #call };
    }
    if let Some(t) = declared.as_ref().and_then(group_key) {
        if ctx.groups.contains(&(t.clone(), m_s.clone())) {
            let call = emit_call(&group_method_ident(&t, &m_s));
            return quote! { #recv.load_receiver(__e); #a #call };
        }
    }
    let call = emit_call(m);
    quote! { #recv.load_receiver(__e); #a #call }
}

fn emit_method_decls(methods: &[MethodDecl]) -> syn::Result<TokenStream> {
    let mut out = TokenStream::new();
    for m in methods {
        let name = &m.name;
        let expr = &m.expr;
        let kind = call_kind(&m.kind)?;
        // Clone the token rather than move it, so the same declared method can be
        // referenced by several bodies (and, for `dotnet_class!`, still flow into
        // the returned handle struct). Method tokens are cheap-`Clone` handles.
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let #name: ::hao::dotnet::il::ManagedMethod =
                ::hao::dotnet::il::ManagedMethod::new(
                    ::core::clone::Clone::clone(&#expr),
                    #kind,
                );
        });
    }
    Ok(out)
}

/// Copy each argument into a named local: `this` (argument 0 of an instance
/// method) first, then the params from the next argument on.
fn emit_params(this: Option<&ThisParam>, params: &[(Ident, TypeToken)]) -> TokenStream {
    let mut out = TokenStream::new();
    if let Some(this) = this {
        let sig = if this.ty.bind_type().is_some() {
            quote!(__boundsig_this.clone())
        } else {
            this.ty.type_sig()
        };
        let name = this_ident();
        out.extend(quote! {
            #[allow(unused_variables)]
            let #name: ::hao::dotnet::il::ManagedLocal = {
                let __local = ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
                __e.ldarg(0);
                __local.store(__e);
                __local
            };
        });
    }
    let first_param = u16::from(this.is_some());
    for (i, (name, ty)) in params.iter().enumerate() {
        let idx = i as u16 + first_param;
        // A `bind(T)`/`register(T)` param's TypeSig is resolved in the preamble;
        // others inline.
        let sig = if ty.bind_type().is_some() {
            let b = param_boundsig_ident(name);
            quote!(#b.clone())
        } else {
            ty.type_sig()
        };
        out.extend(quote! {
            // A param may be loaded only via `ldarg` (e.g. by `boxed_params()`),
            // leaving its named local binding unused; the slot is still declared.
            #[allow(unused_variables)]
            let #name: ::hao::dotnet::il::ManagedLocal = {
                let __local = ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
                __e.ldarg(#idx);
                __local.store(__e);
                __local
            };
        });
    }
    out
}

fn emit_result_decl(mb: &ManagedBody) -> TokenStream {
    if let TypeToken::Void = mb.result {
        return quote! {
            let __result: ::hao::dotnet::il::ManagedLocal = ::hao::dotnet::il::ManagedLocal {
                index: 0,
                is_value_type: false,
                elem: ::hao::dotnet::il::ElemKind::None,
            };
            let _ = __result;
        };
    }
    // A `bind(T)` result reuses the module-resolved sig from the preamble.
    let sig = if mb.result.bind_type().is_some() {
        quote!(__boundsig_result.clone())
    } else {
        mb.result.type_sig()
    };
    match &mb.result_default {
        Some(def) => {
            let conv = mb.result.result_conv();
            quote! {
                let __result: ::hao::dotnet::il::ManagedLocal =
                    ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
                __e.ldc_i4(#def);
                #conv
                __result.store(__e);
            }
        }
        None => quote! {
            #[allow(unused_variables)]
            let __result: ::hao::dotnet::il::ManagedLocal =
                ::hao::dotnet::il::ManagedLocal::declare(__e, #sig);
        },
    }
}

fn emit_result_ret(result: &TypeToken) -> TokenStream {
    match result {
        TypeToken::Void => quote!(__e.ret();),
        _ => quote!(__result.load(__e); __e.ret();),
    }
}

fn emit_catch(catch: &Option<Catch>) -> TokenStream {
    match catch {
        None => quote!(__e.pop();),
        Some(c) => {
            let binding = &c.binding;
            let body = &c.body;
            match &c.result_binding {
                Some(r) => quote! {
                    {
                        let #r: ::hao::dotnet::il::ManagedLocal = __result;
                        let #binding: &mut ::hao::dotnet::il::Emitter = &mut *__e;
                        #body
                    }
                },
                None => quote! {
                    { let #binding: &mut ::hao::dotnet::il::Emitter = &mut *__e; #body }
                },
            }
        }
    }
}

/// The `object[]` of every param, each boxed, left on the stack: `ldc.i4 n;
/// newarr object;` then per param `dup; ldc.i4 i; ldarg i; [box <type>];
/// stelem.ref`. Shared by `let a = boxed_params();` and the `boxed_params()` arg.
fn emit_boxed_params(ctx: &LowerCtx) -> TokenStream {
    let n = ctx.params.len() as i32;
    let obj_tok = ctx.type_token(&TypeToken::Primitive(Primitive::Object));
    let mut out = quote! { __e.ldc_i4(#n); __e.newarr(#obj_tok); };
    for (i, (_, pty)) in ctx.params.iter().enumerate() {
        let idx = i as i32;
        let arg = i as u16 + u16::from(ctx.has_this);
        let box_ = if boxes_as_value(pty) {
            let tok = ctx.type_token(pty);
            quote!(__e.box_(#tok);)
        } else {
            TokenStream::new()
        };
        out.extend(quote! {
            __e.dup();
            __e.ldc_i4(#idx);
            __e.ldarg(#arg);
            #box_
            __e.stelem_ref();
        });
    }
    out
}

/// For each `new <Type>(..)` arity used, the group's constructor to `newobj`:
/// the member whose call kind (from the catalog, or a `ctor` keyword) is
/// [`Ctor`](hao::dotnet::il::CallKind::Ctor) and whose signature takes that
/// many parameters (the first imported, among several). The kind is the
/// catalog's, known only once the members are imported, so the choice is made
/// here rather than at expansion.
fn emit_new_objs(needs: &Needs, ctx: &LowerCtx) -> syn::Result<TokenStream> {
    let mut out = TokenStream::new();
    for (type_name, arity) in &needs.new_objs {
        let t = type_name.to_string();
        let Some(members) = ctx.members.get(&t) else {
            return Err(syn::Error::new(
                type_name.span(),
                format!("`new {t}(..)` needs a `{t}` group in `import {{ .. }}`"),
            ));
        };
        let candidates = members.iter().map(|m| group_method_ident(&t, m));
        let name = new_obj_ident(&t, *arity);
        let missing = format!(
            "`new {t}(..)`: the `{t}` group imports no constructor taking {arity} argument(s)"
        );
        out.extend(quote! {
            #[allow(non_snake_case)]
            // A member is a `ManagedMethod`, or a reference to one when
            // `dotnet_class!` forwards it; the typed `let` derefs either.
            let #name: ::hao::dotnet::il::ManagedMethod = [#({
                let __c: &::hao::dotnet::il::ManagedMethod = &#candidates;
                __c
            }),*]
                .into_iter()
                .find(|__m| {
                    __m.kind == ::hao::dotnet::il::CallKind::Ctor
                        && __m.token.method_sig().is_some_and(|__s| __s.params.len() == #arity)
                })
                .cloned()
                .ok_or_else(|| ::hao::error::HaoError::NotFound(#missing.to_owned()))?;
        });
    }
    Ok(out)
}

/// The resolved `TypeSig` of the bound type `T` (after registering it first
/// for `register(T)`).
fn bound_type_sig(t: &Type) -> TokenStream {
    quote!(::hao::dotnet::signature::TypeSig::class(
        __module.import_type(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME)?,
    ))
}

/// The preamble that resolves everything the lowered body recorded in
/// [`Needs`] — bound params/results, `new(..)` constructors and fields,
/// `obj.Field`/`Type::Field` tokens, cast/box/`newarr` type tokens and the
/// data-init helper methods — against `__module` (fallible — `?`).
fn emit_preamble(mb: &ManagedBody, needs: &Needs, ctx: &LowerCtx) -> syn::Result<TokenStream> {
    let mut out = emit_new_objs(needs, ctx)?;

    // Every bound param → a resolved `TypeSig`, first registering the type
    // (register(T)) if the module lacks it.
    for (name, ty) in &mb.params {
        let Some(t) = ty.bind_type() else {
            continue;
        };
        let b = param_boundsig_ident(name);
        let ensure = ensure_registered(t, ty.is_ensure());
        let sig = bound_type_sig(t);
        out.extend(quote! {
            #ensure
            #[allow(non_snake_case)]
            let #b: ::hao::dotnet::signature::TypeSig = #sig;
        });
    }

    // A `bind(T)`/`register(T)` receiver → a resolved `TypeSig` for `this`.
    if let Some(this) = &mb.this {
        if let Some(t) = this.ty.bind_type() {
            let ensure = ensure_registered(t, this.ty.is_ensure());
            let sig = bound_type_sig(t);
            out.extend(quote! {
                #ensure
                #[allow(non_snake_case)]
                let __boundsig_this: ::hao::dotnet::signature::TypeSig = #sig;
            });
        }
    }

    // A `bind(T)`/`register(T)` result type → a resolved `TypeSig` for the slot.
    if let Some(t) = mb.result.bind_type() {
        let ensure = ensure_registered(t, mb.result.is_ensure());
        let sig = bound_type_sig(t);
        out.extend(quote! {
            #ensure
            #[allow(non_snake_case)]
            let __boundsig_result: ::hao::dotnet::signature::TypeSig = #sig;
        });
    }

    // Each `new(..)`: the target's `TypeSig`, its parameterless `.ctor` and the
    // (field token, constant) pairs from `value.dotnet_object()`.
    for c in &needs.constructs {
        let (t, value) = (&c.owner, &c.value);
        let sig = construct_sig_ident(c.id);
        let ctor = construct_ctor_ident(c.id);
        let cfields = construct_fields_ident(c.id);
        let ensure = ensure_registered(t, c.is_ensure);
        let type_sig = bound_type_sig(t);
        let name = quote!(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME);
        out.extend(quote! {
            #ensure
            #[allow(non_snake_case)]
            let #sig: ::hao::dotnet::signature::TypeSig = #type_sig;
            #[allow(non_snake_case)]
            let #ctor: ::hao::dotnet::entries::Entry<::hao::dotnet::entries::Method> =
                __module.find_method(#name, ".ctor").ok_or_else(|| {
                    ::hao::error::HaoError::NotFound(::std::format!("parameterless `.ctor` on `{}`", #name))
                })?;
            #[allow(non_snake_case)]
            let #cfields: ::std::vec::Vec<(
                ::hao::dotnet::entries::Entry<::hao::dotnet::entries::Field>,
                ::hao::dotnet::il::Const,
            )> = {
                let mut __v = ::std::vec::Vec::new();
                for (__name, __val) in ::hao::dotnet::bind::DotnetObject::dotnet_object(#value).fields {
                    let __c = match __val {
                        ::hao::dotnet::bind::DotnetValue::Const(c) => c,
                        _ => return ::core::result::Result::Err(::hao::error::HaoError::NotFound(
                            ::std::format!(
                                "construct: field `{}` of `{}` is not a constant (nested objects/arrays are a follow-up)",
                                __name, #name,
                            ),
                        )),
                    };
                    let __f = __module.find_field(#name, &__name).ok_or_else(|| {
                        ::hao::error::HaoError::NotFound(::std::format!("field `{}` on `{}`", __name, #name))
                    })?;
                    __v.push((__f, __c));
                }
                __v
            };
        });
    }

    // Field tokens for every `obj.Field` access, resolved on the obj's bound type.
    for f in &needs.fields {
        let (token, owner) = (&f.token, &f.owner);
        let field_str = f.field.to_string();
        out.extend(quote! {
            #[allow(non_snake_case)]
            let #token: ::hao::dotnet::entries::Entry<::hao::dotnet::entries::Field> =
                __module.find_field(#owner, #field_str)
                    .ok_or_else(|| ::hao::error::HaoError::NotFound(::std::format!(
                        "field `{}` on `{}`", #field_str, #owner,
                    )))?;
        });
    }

    // Static field tokens for every `Type::Field`, resolved on the bound type's
    // `TypeSig` (a `types`/`import` name): its `TypeDefOrRef` → full name →
    // `find_field` (an in-module type defines the field).
    for (token, type_name, field) in &needs.static_fields {
        let field_str = field.to_string();
        let type_str = type_name.to_string();
        out.extend(quote! {
            #[allow(non_snake_case)]
            let #token: ::hao::dotnet::entries::Entry<::hao::dotnet::entries::Field> = {
                let __full = ::hao::dotnet::signature::TypeSig::type_def_or_ref(&#type_name)
                    .ok_or_else(|| ::hao::error::HaoError::NotFound(::std::format!(
                        "`{}` is not a class/value type, so it has no static field `{}`",
                        #type_str, #field_str,
                    )))?
                    .full_name();
                __module.find_field(&__full, #field_str).ok_or_else(|| {
                    ::hao::error::HaoError::NotFound(::std::format!(
                        "static field `{}` on `{}`", #field_str, __full,
                    ))
                })?
            };
        });
    }

    // Type tokens for `box`/`newarr`/`as`/`as!`/`is`/object-array auto-box: one
    // `MemberToken` per distinct type (a corlib type for a primitive, a bound
    // `TypeSig`'s `TypeDefOrRef` for a named type).
    for (key, ty) in &needs.type_tokens {
        let id = type_token_ident(key);
        let Some(resolve) = type_token_resolve(ty) else {
            continue;
        };
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let #id: ::hao::dotnet::il::MemberToken = #resolve;
        });
    }

    // Well-known method tokens for the data-init forms, imported once when used.
    if needs.type_of {
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let __gettypefromhandle: ::hao::dotnet::il::MemberToken =
                __module.import_well_known_method(
                    ::hao::dotnet::entries::well_known::WellKnownMethod::Type(
                        ::hao::dotnet::entries::well_known::TypeMethod::GetTypeFromHandle,
                    ),
                )?;
        });
    }
    if needs.init_array {
        out.extend(quote! {
            #[allow(non_snake_case, unused_variables)]
            let __init_array: ::hao::dotnet::il::MemberToken =
                __module.import_well_known_method(
                    ::hao::dotnet::entries::well_known::WellKnownMethod::RuntimeHelpers(
                        ::hao::dotnet::entries::well_known::RuntimeHelpersMethod::InitializeArray,
                    ),
                )?;
        });
    }

    Ok(out)
}

pub(crate) fn expand(mb: &ManagedBody) -> TokenStream {
    match expand_inner(mb) {
        Ok(t) => t,
        // Several errors expand to several `compile_error!`s; a block keeps them
        // one expression (diverging, so it fits any expected type).
        Err(e) => {
            let errors = e.to_compile_error();
            quote!({ #errors ::core::unreachable!() })
        }
    }
}

fn expand_inner(mb: &ManagedBody) -> syn::Result<TokenStream> {
    let ctx = LowerCtx::new(mb);
    let types = emit_type_decls(&mb.types);
    let methods = emit_method_decls(&mb.methods)?;
    let params = emit_params(mb.this.as_ref(), &mb.params);
    let result_decl = emit_result_decl(mb);
    let result_ret = emit_result_ret(&mb.result);

    // The `Emitter::build(..)` expression (the body itself). Lowering records
    // what the preamble must resolve.
    let build = if let Some(exc) = &mb.exception {
        let leave = quote!(::hao::dotnet::il::OpCode::Leave);
        let stmts = emit_stmts(&mb.body, &mb.result, &leave, false, &ctx);
        let catch = emit_catch(&mb.catch);
        quote! {{
            let __exc = #exc;
            ::hao::dotnet::il::Emitter::build(|__e| {
                #params
                #result_decl
                let __done = __e.label();
                __e.try_catch(__exc, |__e| { #stmts }, |__e| { #catch });
                __e.mark(__done);
                #result_ret
            })
        }}
    } else {
        let leave = quote!(::hao::dotnet::il::OpCode::Br);
        let stmts = emit_stmts(&mb.body, &mb.result, &leave, false, &ctx);
        quote! {
            ::hao::dotnet::il::Emitter::build(|__e| {
                #params
                #result_decl
                let __done = __e.label();
                #stmts
                __e.mark(__done);
                #result_ret
            })
        }
    };

    let needs = ctx.needs.take();
    if let Some(first) = needs.errors.first() {
        let mut combined = first.clone();
        for e in &needs.errors[1..] {
            combined.combine(e.clone());
        }
        return Err(combined);
    }

    let uses_bind = mb.params.iter().any(|(_, t)| t.bind_type().is_some())
        || mb.result.bind_type().is_some()
        || mb
            .this
            .as_ref()
            .is_some_and(|this| this.ty.bind_type().is_some());
    let Some(module) = &mb.module else {
        if uses_bind || needs.any() || !mb.imports.is_empty() {
            return Err(syn::Error::new(
                proc_macro2::Span::call_site(),
                "`import { .. }`, `bind(T)` parameters/results, `obj.Field`/`Type::Field` access, \
                 `box`/`as`/`as!`/`is`/`array(..)`/`typeof(..)`/`init_array(..)` and `new(..)` \
                 require a `module: <expr>` (or a `dotnet_class!` method, which supplies one)",
            ));
        }
        return Ok(quote! {{
            #types
            #methods
            #build
        }});
    };

    // Module present → resolve bound tokens in a fallible preamble, so the whole
    // expansion is `Result<MethodBody>`.
    let preamble = emit_preamble(mb, &needs, &ctx)?;
    let import_decls = emit_import_decls(&mb.imports)?;
    let imported = emit_imported(&mb.imported);
    Ok(quote! {{
        (|| -> ::hao::error::Result<::hao::dotnet::il::MethodBody> {
            let __module = #module;
            #import_decls
            #imported
            #types
            #methods
            #preamble
            ::core::result::Result::Ok(#build)
        })()
    }})
}
