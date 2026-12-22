//! `dotnet_class!` code generation.
//!
//! The expansion is two-phase (see the module doc): `chain`/`expr` bodies bind
//! in the caller's context, then every member is registered inside a
//! `Result<Entry<TypeDef>>` closure. A `static class` goes through
//! `add_static_class` + `public_static`; a plain `class` builds an instance
//! `TypeDef` extending `System.Object`, with instance fields/methods, auto-
//! property accessors (emitted directly as `ldfld`/`stfld` IL, since
//! `managed_body!` has no field forms), and constructors (auto default ctor when
//! none is declared).

mod bind;
mod imports;
mod members;

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::Ident;

use super::parse::{Body, DotnetClass, Item};
use crate::type_token::TypeToken;
use bind::expand_bind;
use imports::emit_shared_imports;
use members::{emit_ctor, emit_default_ctor, emit_field, emit_method, emit_prop, params_section};

/// The `TypeSig` a signature type denotes inside the registration closure. A
/// `bind(T)`/`register(T)` resolves against `__module` (registering `T` first
/// for `register`); a bare name or generic instance has nothing to resolve
/// against in a class signature.
fn signature_type(ty: &TypeToken) -> syn::Result<TokenStream> {
    let bound_name = |t: &syn::Type| quote!(<#t as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME);
    Ok(match ty {
        TypeToken::Bind(t) => {
            let name = bound_name(t);
            quote!(::hao::dotnet::signature::TypeSig::of_type(&__module.import_type(#name)?))
        }
        TypeToken::Register(t) => {
            let name = bound_name(t);
            quote!({
                if __module.find_type_by_full_name(#name).is_none() {
                    <#t>::register(__module)?;
                }
                ::hao::dotnet::signature::TypeSig::of_type(&__module.import_type(#name)?)
            })
        }
        TypeToken::Array(elem) => {
            let elem = signature_type(elem)?;
            quote!(::hao::dotnet::signature::TypeSig::sz_array(#elem))
        }
        TypeToken::Ptr(inner) => {
            let inner = signature_type(inner)?;
            quote!(::hao::dotnet::signature::TypeSig::ptr(#inner))
        }
        TypeToken::ByRef(inner) => {
            let inner = signature_type(inner)?;
            quote!(::hao::dotnet::signature::TypeSig::ByRef(::std::boxed::Box::new(#inner)))
        }
        TypeToken::Named(id) => {
            return Err(syn::Error::new(
                id.span(),
                format!("unsupported type token `{id}` (use a primitive, `[T]`, `&T`, `*T`, `bind(T)` or `{{ TypeSig expr }}`)"),
            ))
        }
        TypeToken::Generic { open_type, .. } => {
            return Err(syn::Error::new(
                open_type.span(),
                "a generic instance needs `{ TypeSig expr }` in a class signature",
            ))
        }
        TypeToken::Primitive(_) | TypeToken::Expr(_) | TypeToken::Void => ty.type_sig(),
    })
}

pub fn expand(class: &DotnetClass) -> syn::Result<TokenStream> {
    if class.bind {
        return expand_bind(class);
    }
    let namespace = &class.namespace;
    let type_name = class.type_name.to_string();
    let is_static = class.is_static;

    // Phase 1: bind chain/expr bodies in the caller's context.
    let mut binds = TokenStream::new();
    let mut ctor_idx = 0usize;
    for item in &class.items {
        match item {
            Item::Method(m) => match &m.body {
                Some(Body::Chain(tokens)) => {
                    let name = &m.name;
                    let params = params_section(&m.params);
                    binds.extend(quote! {
                        #[allow(non_snake_case)]
                        let #name = ::hao::callchain! { @from_class #params, #tokens };
                    });
                }
                Some(Body::Expr(expr)) => {
                    let name = &m.name;
                    binds.extend(quote! {
                        #[allow(non_snake_case)]
                        let #name = #expr;
                    });
                }
                Some(Body::Managed(_)) | Some(Body::PInvoke { .. }) | None => {}
            },
            Item::Ctor(c) => {
                let bind = format_ident!("__ctor_body_{}", ctor_idx);
                match &c.body {
                    Body::Chain(tokens) => {
                        let params = params_section(&c.params);
                        binds.extend(quote! {
                            let #bind = ::hao::callchain! { @from_class #params, #tokens };
                        });
                    }
                    Body::Expr(expr) => {
                        binds.extend(quote!(let #bind = #expr;));
                    }
                    Body::Managed(_) | Body::PInvoke { .. } => {}
                }
                ctor_idx += 1;
            }
            Item::Field(_) | Item::Prop(_) => {}
        }
    }

    // Class-level `import {}`: resolve once, share with every managed body.
    let (import_resolution, shared_bridge) = emit_shared_imports(&class.imports)?;

    // The receiver an instance `managed {}` body binds as `this`: the class
    // being defined, named so `this.Field` resolves against it.
    let full_name = if namespace.value().is_empty() {
        type_name.clone()
    } else {
        format!("{}.{}", namespace.value(), type_name)
    };
    let this_bridge = quote!(this(
        {
            ::hao::dotnet::signature::TypeSig::class(
                ::hao::dotnet::entries::TypeDefOrRef::TypeDef(__class.clone()),
            )
        },
        #full_name
    ));

    // Phase 2: register the fields first (so any method body can resolve
    // `this.Field`), then every other member in declaration order.
    let mut members = TokenStream::new();
    for item in &class.items {
        if let Item::Field(f) = item {
            members.extend(emit_field(f, is_static)?);
        }
    }
    let mut has_ctor = false;
    let mut ctor_idx = 0usize;
    for item in &class.items {
        match item {
            Item::Field(_) => {}
            Item::Prop(p) => members.extend(emit_prop(p, is_static)?),
            Item::Method(m) => {
                members.extend(emit_method(m, is_static, &this_bridge, &shared_bridge)?)
            }
            Item::Ctor(c) => {
                if is_static {
                    return Err(syn::Error::new(
                        class.type_name.span(),
                        "a `ctor` is not allowed in a `static class`",
                    ));
                }
                has_ctor = true;
                members.extend(emit_ctor(c, ctor_idx, &this_bridge, &shared_bridge)?);
                ctor_idx += 1;
            }
        }
    }

    // Type creation differs by kind; the instance form also needs `object` for
    // `extends` and (when auto-generating a default ctor) the base `.ctor`.
    let create = if is_static {
        quote!(let __class = __module.add_static_class(#namespace, #type_name)?;)
    } else {
        quote! {
            let __object = __module.corlib_type(
                ::hao::dotnet::entries::well_known::SystemType::Object,
            )?;
            let __class = __module.add_type(::hao::dotnet::entries::TypeDef::new(
                ::hao::dotnet::md::streams::tables_stream::TypeAttributes::Public
                    | ::hao::dotnet::md::streams::tables_stream::TypeAttributes::BeforeFieldInit,
                #namespace,
                #type_name,
                ::core::option::Option::Some(__object.clone()),
            ));
        }
    };
    let default_ctor = (!is_static && !has_ctor).then(emit_default_ctor);

    let result_ty = quote!(
        ::hao::error::Result<::hao::dotnet::entries::Entry<::hao::dotnet::entries::TypeDef>>
    );
    let registration = quote! {
        #create
        #import_resolution
        #members
        #default_ctor
        ::core::result::Result::Ok(__class)
    };

    // The expression form returns a handle struct instead of a bare
    // `Entry<TypeDef>`: it `Deref`s to the type (so `.get()`/`.add_method()` etc.
    // keep working) and carries one field per declared method (its `MemberToken`),
    // so a caller writes `class.Scrub` instead of searching `class.get().methods`.
    // The method bindings it names are the `let #name = MemberToken::Method(..)`
    // that `emit_method` already produces. Block-local, so the fixed name is
    // unique per expansion.
    let method_names: Vec<&Ident> = class
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Method(m) => Some(&m.name),
            Item::Field(_) | Item::Prop(_) | Item::Ctor(_) => None,
        })
        .collect();
    let entry_ty = quote!(::hao::dotnet::entries::Entry<::hao::dotnet::entries::TypeDef>);
    let handle_def = quote! {
        #[allow(non_camel_case_types, non_snake_case, dead_code)]
        struct __DotnetClass {
            ty: #entry_ty,
            #(#method_names: ::hao::dotnet::il::MemberToken,)*
        }
        impl ::core::ops::Deref for __DotnetClass {
            type Target = #entry_ty;
            fn deref(&self) -> &Self::Target { &self.ty }
        }
        impl ::core::ops::DerefMut for __DotnetClass {
            fn deref_mut(&mut self) -> &mut Self::Target { &mut self.ty }
        }
        impl ::core::convert::From<__DotnetClass> for #entry_ty {
            fn from(c: __DotnetClass) -> Self { c.ty }
        }
    };
    let handle_result_ty = quote!(::hao::error::Result<__DotnetClass>);
    let handle_registration = quote! {
        #create
        #import_resolution
        #members
        #default_ctor
        ::core::result::Result::Ok(__DotnetClass {
            ty: __class,
            // Field-init shorthand: each method is a local of the same name.
            #(#method_names,)*
        })
    };

    if let Some(rust_name) = &class.rust_name {
        // Item form: generate the binding type (its .NET name + field names) plus
        // `register(module)`, which runs the same registration as the expression
        // form but takes the module as a parameter.
        let field_names: Vec<String> = class
            .items
            .iter()
            .filter_map(|it| match it {
                Item::Field(f) => Some(f.name.to_string()),
                Item::Prop(p) => Some(p.name.to_string()),
                Item::Ctor(_) | Item::Method(_) => None,
            })
            .collect();
        let vis = &class.vis;
        Ok(quote! {
            #[allow(non_camel_case_types, dead_code)]
            #vis struct #rust_name;
            impl ::hao::dotnet::bind::DotnetType for #rust_name {
                const DOTNET_NAME: &'static str = #full_name;
                const DOTNET_FIELDS: &'static [&'static str] = &[ #(#field_names),* ];
            }
            #[allow(dead_code)]
            impl #rust_name {
                /// Define the .NET type in `module`, returning its `Entry`.
                #[allow(non_snake_case)]
                #vis fn register(module: &mut ::hao::Module) -> #result_ty {
                    #binds
                    let __module = module;
                    (move || -> #result_ty {
                        #registration
                    })()
                }

                /// Resolve the .NET type as a `TypeDefOrRef` in `module` (importing
                /// a reference if it is not defined there) — for an existing type,
                /// where `register` would instead create one.
                #[allow(non_snake_case)]
                #vis fn bind(
                    module: &mut ::hao::Module,
                ) -> ::hao::error::Result<::hao::dotnet::entries::TypeDefOrRef> {
                    module.import_type(
                        <Self as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME,
                    )
                }
            }
        })
    } else {
        let module = class
            .module
            .as_ref()
            .expect("expression form always has a module");
        Ok(quote! {{
            #binds
            #handle_def
            let __module = #module;
            (move || -> #handle_result_ty {
                #handle_registration
            })()
        }})
    }
}
