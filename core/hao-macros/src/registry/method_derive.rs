//! `#[derive(MethodRegistry)]` — a *method registry* is an enum whose variants
//! name the methods of one declaring type, each carrying its signature in a
//! `#[sig(..)]` attribute (the signature can't be an enum discriminant, since
//! those must be const expressions). One declaration serves two consumers: a
//! `RegistryImport` impl is the *static/metadata* path (resolve/import the method
//! against a parsed `Module`, building the full `MethodSig` from the signature), and
//! inherent `const fn`s — `method_name()`, `param_count()`, `declaring()` — are the
//! *runtime* path (name a native-pointer lookup with no `Module`). So a custom DLL's
//! methods import the same way hao's built-in `WellKnownMethod`s do, and the same
//! enum can drive a runtime binding.
//!
//! ```ignore
//! #[derive(MethodRegistry)]
//! #[registry(on = MyGameType::Player)]   // declaring type (any `TypeName`)
//! enum PlayerMethod {
//!     #[sig(instance "Respawn" () -> void)]
//!     Respawn,
//!     #[sig(instance "TakeDamage" (i32, { MyGameType::Vector3 }) -> bool)]
//!     TakeDamage,
//! }
//! ```
//!
//! A `#[sig(..)]` is `<kind> "<name>" ( <ty>, .. ) -> <ty>` where `<kind>` is
//! `static`/`instance`/`virtual`/`ctor` and a `<ty>` is a primitive (`i32`,
//! `string`, `void`, …), a `[<ty>]` sz-array, or `{ <TypeName expr> }` naming
//! another registry type (resolved via `RegistryImport`, so its class/valuetype is
//! derived).

use proc_macro2::TokenStream;
use quote::quote;
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::{braced, bracketed, parenthesized, DeriveInput, Expr, Ident, LitStr, Token};

/// A method's parsed `#[sig(..)]`.
struct Sig {
    kind: Ident,
    name: LitStr,
    /// Method generic parameters (`<T, U>`), referenced by `(generic T)`.
    generics: Vec<Ident>,
    params: Vec<SigType>,
    ret: SigType,
}

impl Parse for Sig {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        // `static`/`virtual` are reserved keywords, so accept them as idents.
        let kind: Ident = input.call(Ident::parse_any)?;
        match kind.to_string().as_str() {
            "static" | "instance" | "virtual" | "ctor" => {}
            _ => {
                return Err(syn::Error::new(
                    kind.span(),
                    "method kind must be static/instance/virtual/ctor",
                ))
            }
        }
        // Optional method generics: `<T, U>`.
        let mut generics = Vec::new();
        if input.peek(Token![<]) {
            input.parse::<Token![<]>()?;
            while !input.peek(Token![>]) {
                generics.push(input.parse()?);
                if input.peek(Token![,]) {
                    input.parse::<Token![,]>()?;
                }
            }
            input.parse::<Token![>]>()?;
        }
        let name: LitStr = input.parse()?;
        let content;
        parenthesized!(content in input);
        let params = content
            .parse_terminated(SigType::parse, Token![,])?
            .into_iter()
            .collect();
        input.parse::<Token![->]>()?;
        let ret: SigType = input.parse()?;
        Ok(Sig {
            kind,
            name,
            generics,
            params,
            ret,
        })
    }
}

/// A signature type: a primitive, a `[T]` sz-array, `{ expr }` naming a type, a
/// method/type generic parameter, or a generic instance. Shared with the
/// `FieldRegistry` derive (a field type uses the same grammar).
pub(crate) enum SigType {
    Prim(&'static str),
    Array(Box<SigType>),
    Named(Expr),
    /// `(generic T)` — a method generic parameter (→ `MVar`).
    Generic(Ident),
    /// `(typegeneric T)` — the declaring type's generic parameter (→ `Var`).
    TypeGeneric(Ident),
    /// `(byref T)` — a managed pointer, as a `ref`/`out` parameter.
    ByRef(Box<SigType>),
    /// `(inst { Open } A B ..)` — a generic instance, e.g. `List<int>`.
    Inst {
        open: Box<SigType>,
        args: Vec<SigType>,
    },
}

impl Parse for SigType {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.peek(syn::token::Bracket) {
            let inner;
            bracketed!(inner in input);
            return Ok(SigType::Array(Box::new(inner.parse()?)));
        }
        if input.peek(syn::token::Brace) {
            let inner;
            braced!(inner in input);
            return Ok(SigType::Named(inner.parse()?));
        }
        // `(generic T)` / `(typegeneric T)` / `(byref T)` / `(inst { Open } A B ..)`.
        if input.peek(syn::token::Paren) {
            let inner;
            parenthesized!(inner in input);
            let kw: Ident = inner.parse()?;
            return match kw.to_string().as_str() {
                "generic" => Ok(SigType::Generic(inner.parse()?)),
                "typegeneric" => Ok(SigType::TypeGeneric(inner.parse()?)),
                "byref" => Ok(SigType::ByRef(Box::new(inner.parse()?))),
                "inst" => {
                    let open_content;
                    braced!(open_content in inner);
                    let open = SigType::Named(open_content.parse()?);
                    let mut args = Vec::new();
                    while !inner.is_empty() {
                        args.push(inner.parse()?);
                    }
                    Ok(SigType::Inst {
                        open: Box::new(open),
                        args,
                    })
                }
                other => Err(syn::Error::new(
                    kw.span(),
                    format!("expected `generic`/`typegeneric`/`byref`/`inst`, found `{other}`"),
                )),
            };
        }
        let id: Ident = input.parse()?;
        // Map the primitive keyword to its `PrimitiveType` variant, so every
        // primitive (not only the ones with a named `TypeSig` const) is expressible.
        let prim = match id.to_string().as_str() {
            "void" => "Void",
            "bool" => "Boolean",
            "char" => "Char",
            "i8" => "I1",
            "u8" => "U1",
            "i16" => "I2",
            "u16" => "U2",
            "i32" => "I4",
            "u32" => "U4",
            "i64" => "I8",
            "u64" => "U8",
            "f32" => "R4",
            "f64" => "R8",
            "nint" => "I",
            "nuint" => "U",
            "string" => "String",
            "object" => "Object",
            other => {
                return Err(syn::Error::new(
                    id.span(),
                    format!(
                    "unknown signature type `{other}` (use a primitive, `[T]`, or `{{ Type }}`)"
                ),
                ))
            }
        };
        Ok(SigType::Prim(prim))
    }
}

impl SigType {
    /// An expression of type `Result<TypeSig>` (named types resolve against the
    /// module via `RegistryImport`, hence fallible). `method_g` / `type_g` are the
    /// method's and declaring type's generic parameter lists, for resolving
    /// `(generic T)` → `MVar` and `(typegeneric T)` → `Var` by index.
    /// A `bool` expression: whether `__sig` (a `&TypeSig` in scope) is this type.
    /// A named registry type matches by namespace and name, so no module is needed.
    pub(crate) fn to_type_check(
        &self,
        method_g: &[Ident],
        type_g: &[Ident],
    ) -> syn::Result<TokenStream> {
        let index = |name: &Ident, list: &[Ident], what: &str| {
            list.iter()
                .position(|g| g == name)
                .map(|i| i as u32)
                .ok_or_else(|| syn::Error::new(name.span(), format!("unknown {what} `{name}`")))
        };
        let sig = quote!(::hao::dotnet::signature::TypeSig);
        let check = match self {
            SigType::Prim(variant) => {
                let v = Ident::new(variant, proc_macro2::Span::call_site());
                quote!(::core::matches!(
                    __sig,
                    #sig::Primitive(::hao::dotnet::signature::PrimitiveType::#v)
                ))
            }
            SigType::Array(inner) => {
                let inner = inner.to_type_check(method_g, type_g)?;
                quote!(match __sig {
                    #sig::SzArray(__inner) => { let __sig: &#sig = __inner; #inner }
                    _ => false,
                })
            }
            SigType::ByRef(inner) => {
                let inner = inner.to_type_check(method_g, type_g)?;
                quote!(match __sig {
                    #sig::ByRef(__inner) => { let __sig: &#sig = __inner; #inner }
                    _ => false,
                })
            }
            SigType::Named(expr) => {
                quote!(::hao::dotnet::entries::well_known::sig_names_type(__sig, #expr))
            }
            SigType::Generic(name) => {
                let idx = index(name, method_g, "method generic")?;
                quote!(::core::matches!(__sig, #sig::MVar(#idx)))
            }
            SigType::TypeGeneric(name) => {
                let idx = index(name, type_g, "type generic")?;
                quote!(::core::matches!(__sig, #sig::Var(#idx)))
            }
            SigType::Inst { open, args } => {
                let open = open.to_type_check(method_g, type_g)?;
                let count = args.len();
                let args = args
                    .iter()
                    .map(|a| a.to_type_check(method_g, type_g))
                    .collect::<syn::Result<Vec<_>>>()?;
                let indices = 0..count;
                quote!(match __sig {
                    #sig::GenericInst { generic: __generic, args: __args } => ({
                        let __sig: &#sig = __generic;
                        #open
                    } && __args.len() == #count
                        #( && { let __sig: &#sig = &__args[#indices]; #args } )*),
                    _ => false,
                })
            }
        };
        // Custom modifiers (`modreq(InAttribute) T&`) don't change the type
        // matched, at any level.
        Ok(quote!({ let __sig: &#sig = __sig.unmodified(); #check }))
    }

    pub(crate) fn to_type_sig(
        &self,
        method_g: &[Ident],
        type_g: &[Ident],
    ) -> syn::Result<TokenStream> {
        let index = |name: &Ident, list: &[Ident], what: &str| {
            list.iter()
                .position(|g| g == name)
                .map(|i| i as u32)
                .ok_or_else(|| syn::Error::new(name.span(), format!("unknown {what} `{name}`")))
        };
        Ok(match self {
            SigType::Prim(variant) => {
                let v = Ident::new(variant, proc_macro2::Span::call_site());
                quote!(::core::result::Result::Ok(
                    ::hao::dotnet::signature::TypeSig::Primitive(
                        ::hao::dotnet::signature::PrimitiveType::#v
                    )
                ))
            }
            SigType::Array(inner) => {
                let inner = inner.to_type_sig(method_g, type_g)?;
                quote!((#inner).map(::hao::dotnet::signature::TypeSig::sz_array))
            }
            SigType::Named(expr) => {
                // A registry type → its TypeSig (class/valuetype derived; a `System`
                // primitive as its element type).
                quote!(::hao::dotnet::entries::well_known::RegistryImport::import_into(#expr, module)
                    .map(::hao::dotnet::entries::well_known::primitive_sig))
            }
            SigType::ByRef(inner) => {
                let inner = inner.to_type_sig(method_g, type_g)?;
                quote!((#inner).map(|ty| ::hao::dotnet::signature::TypeSig::ByRef(::std::boxed::Box::new(ty))))
            }
            SigType::Generic(name) => {
                let idx = index(name, method_g, "method generic")?;
                quote!(::core::result::Result::Ok(::hao::dotnet::signature::TypeSig::MVar(#idx)))
            }
            SigType::TypeGeneric(name) => {
                let idx = index(name, type_g, "type generic")?;
                quote!(::core::result::Result::Ok(::hao::dotnet::signature::TypeSig::Var(#idx)))
            }
            SigType::Inst { open, args } => {
                let open = open.to_type_sig(method_g, type_g)?;
                let args = args
                    .iter()
                    .map(|a| a.to_type_sig(method_g, type_g))
                    .collect::<syn::Result<Vec<_>>>()?;
                quote!({
                    let generic = (#open)?;
                    let args = ::std::vec![ #( (#args)? ),* ];
                    ::core::result::Result::<_, ::hao::error::HaoError>::Ok(
                        ::hao::dotnet::signature::TypeSig::GenericInst {
                            generic: ::std::boxed::Box::new(generic),
                            args,
                        },
                    )
                })
            }
        })
    }
}

pub fn expand(input: &DeriveInput) -> syn::Result<TokenStream> {
    let name = &input.ident;

    // Container `#[registry(on = <TypeName expr>, type_generics(T, U))]`: the
    // declaring type, and its generic parameters (referenced by `(typegeneric T)`).
    let mut on: Option<Expr> = None;
    let mut type_generics: Vec<Ident> = Vec::new();
    // `member_of = <WellKnownMethod variant ctor>` — generate `From<Self>` into that
    // aggregate (e.g. `member_of = WellKnownMethod::Console`), so a built-in catalog
    // group folds into `WellKnownMethod` with no hand-written glue.
    let mut member_of: Option<Expr> = None;
    for attr in &input.attrs {
        if attr.path().is_ident("registry") {
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("on") {
                    on = Some(meta.value()?.parse()?);
                    Ok(())
                } else if meta.path.is_ident("type_generics") {
                    meta.parse_nested_meta(|g| {
                        type_generics.push(g.path.require_ident()?.clone());
                        Ok(())
                    })
                } else if meta.path.is_ident("member_of") {
                    member_of = Some(meta.value()?.parse()?);
                    Ok(())
                } else {
                    Err(meta.error(
                        "unknown `registry` attribute (expected `on`, `type_generics`, `member_of`)",
                    ))
                }
            })?;
        }
    }
    let on = on.ok_or_else(|| {
        syn::Error::new_spanned(name, "MethodRegistry needs `#[registry(on = <Type>)]`")
    })?;

    let syn::Data::Enum(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            name,
            "MethodRegistry can only be derived for enums",
        ));
    };

    // The declaring type, recovered from the `on` *variant* expression (e.g.
    // `GodotType::GD` → the type `GodotType`), so the runtime accessors can hand it
    // back for a native-lookup binding. Only when `on` is a path with >= 2 segments;
    // otherwise `declaring()` is omitted (the metadata/`RegistryImport` path still
    // works regardless).
    let declaring_type: Option<syn::Path> = match &on {
        Expr::Path(ep) if ep.path.segments.len() >= 2 => {
            let mut p = ep.path.clone();
            p.segments = p
                .segments
                .iter()
                .take(p.segments.len() - 1)
                .cloned()
                .collect();
            Some(p)
        }
        _ => None,
    };

    // Per variant: its `#[sig(..)]`.
    let mut sig_arms = Vec::new();
    let mut callkind_arms = Vec::new();
    let mut name_arms = Vec::new();
    let mut count_arms = Vec::new();
    let mut is_instance_arms = Vec::new();
    let mut generic_count_arms = Vec::new();
    let mut from_name_arms = Vec::new();
    let mut params_arms = Vec::new();
    let mut return_arms = Vec::new();
    // Variants by metadata name, in declaration order: the name-keyed lookups
    // match on the name first and try only that name's overloads.
    let mut overloads: Vec<(syn::LitStr, Vec<&syn::Ident>)> = Vec::new();
    for variant in &data.variants {
        let vname = &variant.ident;
        let sig_attr = variant
            .attrs
            .iter()
            .find(|a| a.path().is_ident("sig"))
            .ok_or_else(|| syn::Error::new_spanned(variant, "each variant needs a `#[sig(..)]`"))?;
        let sig: Sig = sig_attr.parse_args()?;
        let name_lit = &sig.name;
        // Runtime (native-lookup) data: the method name and its arity (optional
        // parameters included — the user lists them, as `this` is implicit).
        let param_count = proc_macro2::Literal::i32_unsuffixed(sig.params.len() as i32);
        name_arms.push(quote!(Self::#vname => #name_lit,));
        count_arms.push(quote!(Self::#vname => #param_count,));
        from_name_arms.push(quote!(#name_lit => ::core::option::Option::Some(Self::#vname),));
        let kind = &sig.kind;
        let call_kind = match kind.to_string().as_str() {
            "static" => quote!(::hao::dotnet::il::CallKind::Static),
            // `call` only on a value-type receiver; any other instance method takes
            // `callvirt`, which an abstract or interface member requires.
            "instance" => quote!(
                if ::hao::dotnet::entries::well_known::TypeName::is_value_type(&#on) {
                    ::hao::dotnet::il::CallKind::Instance
                } else {
                    ::hao::dotnet::il::CallKind::Virtual
                }
            ),
            "virtual" => quote!(::hao::dotnet::il::CallKind::Virtual),
            "ctor" => quote!(::hao::dotnet::il::CallKind::Ctor),
            _ => unreachable!("validated in Sig::parse"),
        };
        let has_this = kind != "static";
        // Aggregate-support data: a method is "instance" if it has a receiver
        // (anything but `static`); its method-generic arity.
        is_instance_arms.push(quote!(Self::#vname => #has_this,));
        let gpc = proc_macro2::Literal::u32_unsuffixed(sig.generics.len() as u32);
        generic_count_arms.push(quote!(Self::#vname => #gpc,));
        let ret = sig.ret.to_type_sig(&sig.generics, &type_generics)?;
        let params = sig
            .params
            .iter()
            .map(|p| p.to_type_sig(&sig.generics, &type_generics))
            .collect::<syn::Result<Vec<_>>>()?;
        let sig_ctor = if has_this {
            quote!(::hao::dotnet::signature::MethodSig::new_instance)
        } else {
            quote!(::hao::dotnet::signature::MethodSig::new_static)
        };
        let generic_count = sig.generics.len() as u32;
        callkind_arms.push(quote!(Self::#vname => #call_kind,));
        let checks = sig
            .params
            .iter()
            .map(|p| p.to_type_check(&sig.generics, &type_generics))
            .collect::<syn::Result<Vec<_>>>()?;
        let indices = 0..checks.len();
        let arity = checks.len();
        params_arms.push(quote! {
            Self::#vname => params.len() == #arity
                #( && { let __sig: &::hao::dotnet::signature::TypeSig = &params[#indices]; #checks } )*,
        });
        match overloads
            .iter_mut()
            .find(|(name, _)| name.value() == name_lit.value())
        {
            Some((_, variants)) => variants.push(vname),
            None => overloads.push((name_lit.clone(), vec![vname])),
        }
        let return_check = sig.ret.to_type_check(&sig.generics, &type_generics)?;
        return_arms.push(quote! {
            Self::#vname => { let __sig: &::hao::dotnet::signature::TypeSig = ret; #return_check },
        });
        sig_arms.push(quote! {
            Self::#vname => {
                let ret = (#ret)?;
                let params = ::std::vec![ #( (#params)? ),* ];
                #[allow(unused_mut)]
                let mut signature = #sig_ctor(ret, params);
                signature.generic_param_count = #generic_count;
                ::core::result::Result::Ok(signature)
            }
        });
    }

    let overload_arms = overloads.iter().map(|(name_lit, variants)| {
        quote! {
            #name_lit => {
                #(
                    if Self::#variants.matches_params(params) {
                        return ::core::option::Option::Some(Self::#variants);
                    }
                )*
                ::core::option::Option::None
            }
        }
    });
    let signature_arms = overloads.iter().map(|(name_lit, variants)| {
        quote! {
            #name_lit => {
                #(
                    if Self::#variants.matches_params(params)
                        && Self::#variants.matches_return(ret)
                    {
                        return ::core::option::Option::Some(Self::#variants);
                    }
                )*
            }
        }
    });

    // The declaring-type accessor, when `on` is a path we could split (all real
    // uses are, e.g. `GodotType::GD`). `.module()`/`.full_name()` on the returned
    // value name the type for a native lookup — `&'static str` for a custom-assembly
    // registry such as hao-godot's `GodotType`.
    let declaring_fn = declaring_type.as_ref().map(|ty| {
        quote! {
            /// The declaring type (the `on` type) as a value: call `.full_name()` and
            /// `.module()` on it to name a native lookup. Every variant shares it.
            pub const fn declaring(&self) -> #ty {
                #on
            }
        }
    });

    // The trait, when the declaring type's registry is known.
    let trait_impl = declaring_type.as_ref().map(|ty| {
        quote! {
            impl ::hao::dotnet::entries::well_known::MethodRegistry for #name {
                type Declaring = #ty;

                fn declaring(&self) -> #ty {
                    #on
                }

                fn method_name(&self) -> &'static str {
                    <#name>::method_name(self)
                }

                fn is_instance(&self) -> bool {
                    <#name>::is_instance(self)
                }

                fn param_count(&self) -> i32 {
                    <#name>::param_count(self)
                }

                fn generic_param_count(&self) -> u32 {
                    <#name>::generic_param_count(self)
                }

                fn from_declaring_name_and_params(
                    declaring: #ty,
                    name: &str,
                    params: &[::hao::dotnet::signature::TypeSig],
                ) -> ::core::option::Option<Self> {
                    // A registry of fieldless variants: same variant, same type.
                    if ::core::mem::discriminant(&declaring) != ::core::mem::discriminant(&#on) {
                        return ::core::option::Option::None;
                    }
                    <#name>::from_name_and_params(name, params)
                }

                fn from_declaring_name_and_signature(
                    declaring: #ty,
                    name: &str,
                    params: &[::hao::dotnet::signature::TypeSig],
                    ret: &::hao::dotnet::signature::TypeSig,
                ) -> ::core::option::Option<Self> {
                    if ::core::mem::discriminant(&declaring) != ::core::mem::discriminant(&#on) {
                        return ::core::option::Option::None;
                    }
                    <#name>::from_name_and_signature(name, params, ret)
                }
            }
        }
    });

    // `From<Self> for WellKnownMethod`, folding a built-in catalog group into the
    // aggregate (e.g. `WellKnownMethod::Console(self)`).
    let member_of_impl = member_of.as_ref().map(|variant| {
        quote! {
            impl ::core::convert::From<#name>
                for ::hao::dotnet::entries::well_known::WellKnownMethod
            {
                fn from(v: #name) -> Self {
                    #variant(v)
                }
            }
        }
    });

    Ok(quote! {
        #trait_impl

        impl #name {
            /// The method's metadata name.
            pub const fn method_name(&self) -> &'static str {
                match self {
                    #(#name_arms)*
                }
            }

            /// The parameter count (optional parameters included; `this` not counted)
            /// — the arity used to pick an overload in a runtime lookup.
            pub const fn param_count(&self) -> i32 {
                match self {
                    #(#count_arms)*
                }
            }

            /// Whether the method has a receiver (anything but `static`).
            pub const fn is_instance(&self) -> bool {
                match self {
                    #(#is_instance_arms)*
                }
            }

            /// The number of method generic parameters.
            pub const fn generic_param_count(&self) -> u32 {
                match self {
                    #(#generic_count_arms)*
                }
            }

            /// The first method whose metadata name is `name` (overloads share a
            /// name; the first declared wins — callers disambiguate by arity).
            pub fn from_name(name: &str) -> ::core::option::Option<Self> {
                #[allow(unreachable_patterns)]
                match name {
                    #(#from_name_arms)*
                    _ => ::core::option::Option::None,
                }
            }

            /// Whether `params` are this method's parameter types (named types
            /// compared by namespace and name).
            pub fn matches_params(&self, params: &[::hao::dotnet::signature::TypeSig]) -> bool {
                #[allow(unused_variables)]
                match self {
                    #(#params_arms)*
                }
            }

            /// The overload named `name` whose parameters are `params`; `None` when
            /// no overload's parameters match (see [`Self::from_name`] for a
            /// name-only lookup).
            pub fn from_name_and_params(
                name: &str,
                params: &[::hao::dotnet::signature::TypeSig],
            ) -> ::core::option::Option<Self> {
                match name {
                    #(#overload_arms)*
                    _ => ::core::option::Option::None,
                }
            }

            /// Whether `ret` is this method's return type.
            pub fn matches_return(&self, ret: &::hao::dotnet::signature::TypeSig) -> bool {
                #[allow(unused_variables)]
                match self {
                    #(#return_arms)*
                }
            }

            /// The overload named `name` whose parameters are `params` and whose
            /// return type is `ret`, which tells apart overloads differing only in
            /// what they return (`op_Explicit`). Short of that, as
            /// [`Self::from_name_and_params`].
            pub fn from_name_and_signature(
                name: &str,
                params: &[::hao::dotnet::signature::TypeSig],
                ret: &::hao::dotnet::signature::TypeSig,
            ) -> ::core::option::Option<Self> {
                match name {
                    #(#signature_arms)*
                    _ => return ::core::option::Option::None,
                }
                Self::from_name_and_params(name, params)
            }

            /// The method's call kind: `static` → `Static`, `virtual` → `Virtual`,
            /// `ctor` → `Ctor`, and `instance` → `Instance` (`call`) on a value type
            /// but `Virtual` (`callvirt`) on a reference type.
            pub fn call_kind(&self) -> ::hao::dotnet::il::CallKind {
                match self {
                    #(#callkind_arms)*
                }
            }

            /// The method's `MethodSig` (return + parameters, generic arity), with its
            /// named signature types resolved against `module`.
            pub fn method_sig(
                &self,
                module: &mut ::hao::Module,
            ) -> ::hao::error::Result<::hao::dotnet::signature::MethodSig> {
                match self {
                    #(#sig_arms)*
                }
            }

            /// Imports the method as a callable `ManagedMethod` (with its call
            /// kind), instantiated for `type_args` (the declaring type's) and
            /// `method_args` (the method's own); either may be empty, and with
            /// both empty this is the plain `RegistryImport` form.
            pub fn import_instantiated(
                self,
                module: &mut ::hao::Module,
                type_args: &[::hao::dotnet::signature::TypeSig],
                method_args: &[::hao::dotnet::signature::TypeSig],
            ) -> ::hao::error::Result<::hao::dotnet::il::ManagedMethod> {
                let signature = self.method_sig(module)?;
                // The declaring type resolves through its own `RegistryImport`, so a
                // nested one is scoped to its enclosing type and a custom DLL's
                // resolves against its assembly.
                let declaring = ::hao::dotnet::entries::well_known::RegistryImport::import_into(
                    #on, module,
                )?;
                let token = module.import_instantiated_method(
                    &declaring,
                    self.method_name(),
                    signature,
                    type_args,
                    method_args,
                )?;
                ::core::result::Result::Ok(::hao::dotnet::il::ManagedMethod::new(
                    token,
                    self.call_kind(),
                ))
            }

            #declaring_fn
        }

        #member_of_impl

        impl ::hao::dotnet::entries::well_known::RegistryImport for #name {
            type Imported = ::hao::dotnet::il::ManagedMethod;
            fn import_into(
                self,
                module: &mut ::hao::Module,
            ) -> ::hao::error::Result<Self::Imported> {
                self.import_instantiated(module, &[], &[])
            }
        }
    })
}
