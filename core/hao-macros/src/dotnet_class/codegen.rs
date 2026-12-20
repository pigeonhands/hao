//! `dotnet_class!` code generation.
//!
//! The expansion is two-phase (see the module doc): `chain`/`expr` bodies bind
//! in the caller's context, then every member is registered inside a
//! `Result<Entry<TypeDef>>` closure. A `static class` keeps the original
//! `add_static_class` + `public_static` path; a plain `class` builds an instance
//! `TypeDef` extending `System.Object`, with instance fields/methods, auto-
//! property accessors (emitted directly as `ldfld`/`stfld` IL, since
//! `managed_body!` has no field forms), and constructors (auto default ctor when
//! none is declared).

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::Ident;

use super::parse::{Body, CtorDecl, DotnetClass, FieldDecl, Item, MethodDecl, PropDecl};
use crate::managed_body::{
    group_method_ident, import_method, import_type_sig, path_to_expr, Import,
};
use crate::type_token::TypeToken;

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

/// Lowers a class-level `import {}`: a `#resolution` that resolves each dep once
/// in the registration closure — types to a `TypeSig`-ready handle, methods to a
/// pre-built `__wkm_<name>` `ManagedMethod` (kind derived/explicit) — and a
/// `#shared_bridge` (`shared( types(..) imported(..) groups(..) )`) spliced into
/// every managed body so each names the shared deps. Group methods are forwarded
/// under their `__g_Type_M` names; the `groups(..)` registry lets the body resolve
/// `Type.M(..)` (no receiver) and `recv.M(..)` (by the receiver's type).
fn emit_shared_imports(imports: &[Import]) -> syn::Result<(TokenStream, TokenStream)> {
    // Resolve one import method into a `local` ManagedMethod + an
    // `imported(..)` entry binding `name` to it per body.
    fn method(
        name: &syn::Ident,
        local: &syn::Ident,
        kind: &Option<syn::Ident>,
        wk: TokenStream,
        type_arg_sigs: &[TokenStream],
        method_arg_sigs: &[TokenStream],
    ) -> syn::Result<(TokenStream, TokenStream)> {
        let import = import_method(kind, wk, type_arg_sigs, method_arg_sigs)?;
        let res = quote! {
            #[allow(non_snake_case)]
            let #local: ::hao::dotnet::il::ManagedMethod = #import;
        };
        Ok((res, quote!(#name = &#local)))
    }

    let mut resolution = TokenStream::new();
    let mut type_entries = Vec::new();
    let mut imported_entries = Vec::new();
    let mut group_entries = Vec::new();
    for im in imports {
        match im {
            Import::Type {
                name,
                value_type,
                ty,
            } => {
                let local = format_ident!("__wk_{}", name);
                let sig = import_type_sig(ty, *value_type);
                resolution.extend(quote! {
                    #[allow(non_snake_case)]
                    let #local: ::hao::dotnet::signature::TypeSig = #sig;
                });
                type_entries.push(quote!(#name: sig(#local)));
            }
            Import::Method {
                name,
                kind,
                wk,
                method_args,
            } => {
                let local = format_ident!("__wkm_{}", name);
                let sigs: Vec<TokenStream> = method_args.iter().map(|a| a.type_sig()).collect();
                let (res, entry) = method(name, &local, kind, quote!(#wk), &[], &sigs)?;
                resolution.extend(res);
                imported_entries.push(entry);
            }
            // A `class Type { M, .. }` group: the type (for signatures) + each
            // method bound under the body-facing `__g_Type_M` name (mangled by
            // type), plus a `groups(..)` entry naming its methods so the body
            // resolves `Type.M(..)` / `recv.M(..)` to the grouped method.
            Import::Group {
                type_name,
                ty,
                type_args,
                methods,
            } => {
                let tlocal = format_ident!("__wk_{}", type_name);
                // The (open, for a generic group) type, usable in signatures and as
                // the open of a `Name<Args>` local type. Imported through the
                // registry, which references a nested type through its enclosing
                // type and makes a struct `valuetype`.
                let sig = import_type_sig(&path_to_expr(ty.clone()), false);
                resolution.extend(quote! {
                    #[allow(non_snake_case)]
                    let #tlocal: ::hao::dotnet::signature::TypeSig = #sig;
                });
                type_entries.push(quote!(#type_name: sig(#tlocal)));
                let arg_sigs: Vec<TokenStream> = type_args.iter().map(|a| a.type_sig()).collect();
                let mut names = Vec::new();
                for (m, kind, wk) in methods {
                    let gname = group_method_ident(&type_name.to_string(), &m.to_string());
                    let local = format_ident!("__wkg_{}_{}", type_name, m);
                    let (res, entry) = method(&gname, &local, kind, quote!(#wk), &arg_sigs, &[])?;
                    resolution.extend(res);
                    imported_entries.push(entry);
                    names.push(quote!(#m));
                }
                group_entries.push(quote!(#type_name: #(#names)*));
            }
            // A bare `<Path>;` import resolves via `RegistryImport` once in the
            // registration closure (a `TypeSig` for a type, a `ManagedMethod` for a
            // method) and is shared with every body by reference, like a method.
            Import::Bare { name, path } => {
                let local = format_ident!("__reg_{}", name);
                resolution.extend(quote! {
                    #[allow(non_snake_case)]
                    let #local = ::hao::dotnet::entries::well_known::RegistryImport::import_into(
                        #path, __module,
                    )?;
                });
                imported_entries.push(quote!(#name = &#local));
            }
        }
    }
    let bridge = if type_entries.is_empty() && imported_entries.is_empty() {
        TokenStream::new()
    } else {
        quote!(shared(
            types( #(#type_entries),* )
            imported( #(#imported_entries),* )
            groups( #(#group_entries),* )
        ))
    };
    Ok((resolution, bridge))
}

/// Reconstruct `params(name: ty, ..)` for forwarding into the body macros.
fn params_section(params: &[(Ident, TypeToken)]) -> TokenStream {
    let pairs = params.iter().map(|(n, t)| quote!(#n : #t));
    quote!(params(#(#pairs),*))
}

/// `FieldFlags` for a field (`Public`, plus `Static` in a static class).
fn field_flags(is_static: bool) -> TokenStream {
    let base = quote!(::hao::dotnet::md::streams::tables_stream::FieldFlags::Public);
    if is_static {
        quote!(#base | ::hao::dotnet::md::streams::tables_stream::FieldFlags::Static)
    } else {
        base
    }
}

/// `FieldFlags` for a property's private backing field.
fn backing_field_flags(is_static: bool) -> TokenStream {
    let base = quote!(::hao::dotnet::md::streams::tables_stream::FieldFlags::Private);
    if is_static {
        quote!(#base | ::hao::dotnet::md::streams::tables_stream::FieldFlags::Static)
    } else {
        base
    }
}

/// Accessor (`get_`/`set_`) method flags (`Public | HideBySig | SpecialName`,
/// plus `Static` for a static property).
fn accessor_flags(is_static: bool) -> TokenStream {
    let base = quote! {
        ::hao::dotnet::md::streams::tables_stream::MethodFlags::Public
            | ::hao::dotnet::md::streams::tables_stream::MethodFlags::HideBySig
            | ::hao::dotnet::md::streams::tables_stream::MethodFlags::SpecialName
    };
    if is_static {
        quote!(#base | ::hao::dotnet::md::streams::tables_stream::MethodFlags::Static)
    } else {
        base
    }
}

/// A field-access instruction `<op> <backing-field-token>`.
fn field_op(op: TokenStream, backing: &Ident) -> TokenStream {
    quote! {
        ::hao::dotnet::il::Instruction::new(
            ::hao::dotnet::il::OpCode::#op,
            ::hao::dotnet::il::Operand::Token(#backing.clone().into()),
        )
    }
}

fn op(op: TokenStream) -> TokenStream {
    quote!(::hao::dotnet::il::Instruction::simple(::hao::dotnet::il::OpCode::#op))
}

/// Register a field.
fn emit_field(f: &FieldDecl, is_static: bool) -> syn::Result<TokenStream> {
    let name = &f.name;
    let name_str = name.to_string();
    let ty = signature_type(&f.ty)?;
    let flags = field_flags(is_static);
    Ok(quote! {
        #[allow(non_snake_case, unused_variables)]
        let #name = __class.add_field(::hao::dotnet::entries::Field::new(
            #flags,
            #name_str,
            ::hao::dotnet::signature::FieldSig { ty: #ty },
        ));
    })
}

/// Register an auto-property: a private backing field, a `get_`/`set_`
/// accessor pair (bodies emitted directly), and a `Property` metadata row.
fn emit_prop(p: &PropDecl, is_static: bool) -> syn::Result<TokenStream> {
    let prop_name = p.name.to_string();
    let ty = signature_type(&p.ty)?;
    let backing = format_ident!("__backing_{}", p.name);
    let get_bind = format_ident!("__get_{}", p.name);
    let set_bind = format_ident!("__set_{}", p.name);
    let get_name = format!("get_{prop_name}");
    let set_name = format!("set_{prop_name}");
    let backing_flags = backing_field_flags(is_static);
    let accessor_flags = accessor_flags(is_static);
    let has_this = !is_static;

    // getter: `[ldarg.0] ldfld/ldsfld backing; ret`
    let (get_sig, get_instrs) = if is_static {
        (
            quote!(::hao::dotnet::signature::MethodSig::new_static(#ty, ::std::vec![])),
            {
                let ldsfld = field_op(quote!(Ldsfld), &backing);
                let ret = op(quote!(Ret));
                quote!(::std::vec![#ldsfld, #ret])
            },
        )
    } else {
        (
            quote!(::hao::dotnet::signature::MethodSig::new_instance(#ty, ::std::vec![])),
            {
                let ldarg0 = op(quote!(Ldarg_0));
                let ldfld = field_op(quote!(Ldfld), &backing);
                let ret = op(quote!(Ret));
                quote!(::std::vec![#ldarg0, #ldfld, #ret])
            },
        )
    };

    // setter: `[ldarg.0] ldarg.N stfld/stsfld backing; ret`
    let setter = p.has_set.then(|| {
        let (set_sig, set_instrs) = if is_static {
            (
                quote!(::hao::dotnet::signature::MethodSig::new_static(
                    ::hao::dotnet::signature::TypeSig::VOID,
                    ::std::vec![#ty]
                )),
                {
                    let ldarg0 = op(quote!(Ldarg_0));
                    let stsfld = field_op(quote!(Stsfld), &backing);
                    let ret = op(quote!(Ret));
                    quote!(::std::vec![#ldarg0, #stsfld, #ret])
                },
            )
        } else {
            (
                quote!(::hao::dotnet::signature::MethodSig::new_instance(
                    ::hao::dotnet::signature::TypeSig::VOID,
                    ::std::vec![#ty]
                )),
                {
                    let ldarg0 = op(quote!(Ldarg_0));
                    let ldarg1 = op(quote!(Ldarg_1));
                    let stfld = field_op(quote!(Stfld), &backing);
                    let ret = op(quote!(Ret));
                    quote!(::std::vec![#ldarg0, #ldarg1, #stfld, #ret])
                },
            )
        };
        quote! {
            #[allow(non_snake_case)]
            let #set_bind = __class.add_method(
                ::hao::dotnet::entries::Method::new(#accessor_flags, #set_name, #set_sig)
                    .with_body(::hao::dotnet::il::MethodBody {
                        instructions: #set_instrs,
                        ..::core::default::Default::default()
                    }),
            );
        }
    });
    let setter_handle = if p.has_set {
        quote!(::core::option::Option::Some(#set_bind.clone()))
    } else {
        quote!(::core::option::Option::None)
    };

    Ok(quote! {
        #[allow(non_snake_case)]
        let #backing = __class.add_field(::hao::dotnet::entries::Field::new(
            #backing_flags,
            #prop_name,
            ::hao::dotnet::signature::FieldSig { ty: #ty },
        ));
        #[allow(non_snake_case)]
        let #get_bind = __class.add_method(
            ::hao::dotnet::entries::Method::new(#accessor_flags, #get_name, #get_sig)
                .with_body(::hao::dotnet::il::MethodBody {
                    instructions: #get_instrs,
                    ..::core::default::Default::default()
                }),
        );
        #setter
        __class.add_property(::hao::dotnet::entries::Property {
            name: #prop_name.into(),
            signature: ::hao::dotnet::signature::PropertySig {
                has_this: #has_this,
                ty: #ty,
                params: ::std::vec![],
            },
            getter: ::core::option::Option::Some(#get_bind.clone()),
            setter: #setter_handle,
            ..::core::default::Default::default()
        });
    })
}

/// Map P/Invoke flag keywords (`unicode`, `ansi`, `no_mangle`, `winapi`,
/// `cdecl`, `stdcall`, `last_error`, ..) to an OR of `PInvokeMapFlags`.
fn pinvoke_flags(flags: &[Ident]) -> syn::Result<TokenStream> {
    let path = quote!(::hao::dotnet::md::streams::tables_stream::PInvokeMapFlags);
    let mut mapped = Vec::new();
    for f in flags {
        let variant = match f.to_string().as_str() {
            "unicode" => quote!(CharSetUnicode),
            "ansi" => quote!(CharSetAnsi),
            "auto" => quote!(CharSetAuto),
            "no_mangle" => quote!(NoMangle),
            "winapi" => quote!(CallConvWinapi),
            "cdecl" => quote!(CallConvCdecl),
            "stdcall" => quote!(CallConvStdcall),
            "thiscall" => quote!(CallConvThiscall),
            "fastcall" => quote!(CallConvFastcall),
            "last_error" => quote!(SupportsLastError),
            other => {
                return Err(syn::Error::new(
                    f.span(),
                    format!("unknown pinvoke flag `{other}`"),
                ))
            }
        };
        mapped.push(quote!(#path::#variant));
    }
    Ok(quote!(#path::empty() #(| #mapped)*))
}

/// Register a method (static via `public_static`, or instance via `new` +
/// `new_instance` when it has a `self` receiver). A `= pinvoke(..)` body emits a
/// bodyless `extern` P/Invoke method instead.
fn emit_method(
    m: &MethodDecl,
    is_static_class: bool,
    this_bridge: &TokenStream,
    shared: &TokenStream,
) -> syn::Result<TokenStream> {
    if is_static_class && m.instance {
        return Err(syn::Error::new(
            m.name.span(),
            "an instance method (`self` receiver) is not allowed in a `static class`",
        ));
    }
    let name = &m.name;
    let name_str = name.to_string();
    let ret = signature_type(&m.ret)?;
    let param_tys = m
        .params
        .iter()
        .map(|(_, t)| signature_type(t))
        .collect::<syn::Result<Vec<_>>>()?;

    // A P/Invoke (`extern`) method: no body, forwarded to a native entry point.
    // Bound as a `MemberToken` so a sibling managed body can call it by name.
    if let Some(Body::PInvoke {
        library,
        entry_point,
        flags,
    }) = &m.body
    {
        let flags = pinvoke_flags(flags)?;
        return Ok(quote! {
            #[allow(non_snake_case, unused_variables)]
            let #name = ::hao::dotnet::il::MemberToken::Method(__class.add_method(
                ::hao::dotnet::entries::Method::new_pinvoke(
                    #name_str,
                    ::hao::dotnet::signature::MethodSig::new_static(
                        #ret,
                        ::std::vec![#(#param_tys),*],
                    ),
                    __module.add_module_ref(#library),
                    #entry_point,
                    #flags,
                ),
            ));
        });
    }

    let body_expr = match &m.body {
        Some(Body::Managed(tokens)) => {
            let params = params_section(&m.params);
            // Forward the module (so the body can use `bind(T)` / field access /
            // `construct`) and the `fn … -> ty` return type (so it never repeats
            // `result:`). A module makes `managed_body!` fallible, hence `?`.
            let ret_ty = &m.ret;
            // An instance method's body reads `this` from argument 0.
            let this = m.instance.then_some(this_bridge);
            quote!(::hao::managed_body! {
                @from_class module(&mut *__module) result(#ret_ty) #this #params #shared, #tokens
            }?)
        }
        // chain/expr: use the phase-1 binding.
        Some(Body::Chain(_)) | Some(Body::Expr(_)) => quote!(#name),
        // A P/Invoke body is emitted above via an early return.
        Some(Body::PInvoke { .. }) => unreachable!("pinvoke handled before the body match"),
        None => {
            return Err(syn::Error::new(
                m.name.span(),
                "a method needs a `= body` outside a `bind class`",
            ))
        }
    };
    let build = if m.instance {
        quote! {
            ::hao::dotnet::entries::Method::new(
                ::hao::dotnet::md::streams::tables_stream::MethodFlags::Public
                    | ::hao::dotnet::md::streams::tables_stream::MethodFlags::HideBySig,
                #name_str,
                ::hao::dotnet::signature::MethodSig::new_instance(
                    #ret,
                    ::std::vec![#(#param_tys),*],
                ),
            )
        }
    } else {
        quote! {
            ::hao::dotnet::entries::Method::public_static(
                #name_str,
                ::hao::dotnet::signature::MethodSig::new_static(
                    #ret,
                    ::std::vec![#(#param_tys),*],
                ),
            )
        }
    };
    let attr = m.unmanaged.then(|| quote! {
        __method = __method.with_attribute(__module.corlib_attribute(
            ::hao::dotnet::entries::well_known::SystemRuntimeInteropServicesType::UnmanagedCallersOnlyAttribute,
        )?);
    });
    Ok(quote! {
        #[allow(unused_mut)]
        let mut __method = #build.with_body(#body_expr);
        #attr
        #[allow(non_snake_case, unused_variables)]
        let #name = ::hao::dotnet::il::MemberToken::Method(__class.add_method(__method));
    })
}

/// Register a constructor. `idx` selects its phase-1 body binding.
fn emit_ctor(
    c: &CtorDecl,
    idx: usize,
    this_bridge: &TokenStream,
    shared: &TokenStream,
) -> syn::Result<TokenStream> {
    let param_tys = c
        .params
        .iter()
        .map(|(_, t)| signature_type(t))
        .collect::<syn::Result<Vec<_>>>()?;
    let body_expr = match &c.body {
        Body::Managed(tokens) => {
            let params = params_section(&c.params);
            // A constructor returns void; inject `result(())`, and forward the
            // module (fallible → `?`) so the body can use bound args/fields.
            quote!(::hao::managed_body! {
                @from_class module(&mut *__module) result(()) #this_bridge #params #shared, #tokens
            }?)
        }
        Body::Chain(_) | Body::Expr(_) => {
            let bind = format_ident!("__ctor_body_{}", idx);
            quote!(#bind)
        }
        Body::PInvoke { .. } => {
            return Err(syn::Error::new(
                proc_macro2::Span::call_site(),
                "a `ctor` cannot be a `pinvoke` method",
            ))
        }
    };
    Ok(quote! {
        __class.add_method(
            ::hao::dotnet::entries::Method::new_ctor(::std::vec![#(#param_tys),*])
                .with_body(#body_expr),
        );
    })
}

/// A parameterless default ctor that chains to `object::.ctor`.
fn emit_default_ctor() -> TokenStream {
    let ldarg0 = op(quote!(Ldarg_0));
    let ret = op(quote!(Ret));
    quote! {
        let __object_ctor = __module.import_method_on(
            &__object,
            ".ctor",
            ::hao::dotnet::signature::MethodSig::new_instance(
                ::hao::dotnet::signature::TypeSig::VOID,
                ::std::vec![],
            ),
        )?;
        __class.add_method(
            ::hao::dotnet::entries::Method::new_ctor(::std::vec![])
                .with_body(::hao::dotnet::il::MethodBody {
                instructions: ::std::vec![
                    #ldarg0,
                    ::hao::dotnet::il::Instruction::call(__object_ctor),
                    #ret,
                ],
                ..::core::default::Default::default()
            }),
        );
    }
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
            _ => None,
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
                _ => None,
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

/// The `MethodSig` a `bind class` method declares (receiver, return, params),
/// built against `__module`, to tell its overloads apart.
fn declared_method_sig(m: &MethodDecl) -> syn::Result<TokenStream> {
    let ret = signature_type(&m.ret)?;
    let param_tys = m
        .params
        .iter()
        .map(|(_, t)| signature_type(t))
        .collect::<syn::Result<Vec<_>>>()?;
    let ctor = if m.instance {
        quote!(new_instance)
    } else {
        quote!(new_static)
    };
    Ok(quote!(::hao::dotnet::signature::MethodSig::#ctor(
        #ret,
        ::std::vec![#(#param_tys),*],
    )))
}

/// The method of `class_expr` (an `Entry<TypeDef>`) named `name` whose signature
/// is `sig`.
fn find_declared_method(class_expr: TokenStream, name: &str, sig: TokenStream) -> TokenStream {
    quote! {{
        let __sig: ::hao::dotnet::signature::MethodSig = #sig;
        let __found = #class_expr
            .get()
            .methods
            .iter()
            .find(|__m| __m.get().name == #name && __m.get().signature == __sig)
            .cloned();
        __found
    }}
}

/// `bind class` — resolve an existing .NET type (never add it). Members are
/// signature-only: fields/props validate (and feed `DOTNET_FIELDS`) and methods
/// resolve to handles. The expression form returns the resolved `Entry<TypeDef>`;
/// `as RustName` generates a `DotnetType` binding with `bind(module)` + a handle
/// fn per declared method (but no `register`, since sig-only members can't create
/// the type).
fn expand_bind(class: &DotnetClass) -> syn::Result<TokenStream> {
    let namespace = &class.namespace;
    let type_name = class.type_name.to_string();
    let full_name = format!("{}.{}", namespace.value(), type_name);

    let field_names: Vec<String> = class
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Field(f) => Some(f.name.to_string()),
            Item::Prop(p) => Some(p.name.to_string()),
            _ => None,
        })
        .collect();
    let methods: Vec<&MethodDecl> = class
        .items
        .iter()
        .filter_map(|it| match it {
            Item::Method(m) => Some(m),
            _ => None,
        })
        .collect();

    let result_ty = quote!(
        ::hao::error::Result<::hao::dotnet::entries::Entry<::hao::dotnet::entries::TypeDef>>
    );
    let not_found =
        |what: TokenStream| quote!(::hao::error::HaoError::NotFound(::std::format!(#what)));

    if let Some(rust_name) = &class.rust_name {
        let vis = &class.vis;
        // `as` form: a resolve-only binding (its `bind()` imports an existing
        // type; each declared method becomes a handle resolver).
        let method_fns = methods
            .iter()
            .map(|m| {
                let mname = &m.name;
                let mname_str = mname.to_string();
                let err = not_found(quote!(
                    "method `{}` with the declared signature on `{}`",
                    #mname_str,
                    <Self as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME
                ));
                let type_err = not_found(quote!(
                    "type `{}`",
                    <Self as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME
                ));
                let find = find_declared_method(quote!(__class), &mname_str, declared_method_sig(m)?);
                Ok(quote! {
                    /// Resolve this method of the bound type in `module`, by its
                    /// name and declared signature.
                    #[allow(non_snake_case, dead_code)]
                    #vis fn #mname(
                        module: &mut ::hao::Module,
                    ) -> ::hao::error::Result<::hao::dotnet::entries::Entry<::hao::dotnet::entries::Method>> {
                        let __module = module;
                        let __class = __module
                            .find_type_by_full_name(<Self as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME)
                            .ok_or_else(|| #type_err)?;
                        #find.ok_or_else(|| #err)
                    }
                })
            })
            .collect::<syn::Result<Vec<_>>>()?;
        Ok(quote! {
            #[allow(non_camel_case_types, dead_code)]
            #vis struct #rust_name;
            impl ::hao::dotnet::bind::DotnetType for #rust_name {
                const DOTNET_NAME: &'static str = #full_name;
                const DOTNET_FIELDS: &'static [&'static str] = &[ #(#field_names),* ];
            }
            #[allow(dead_code)]
            impl #rust_name {
                /// Resolve the existing .NET type as a `TypeDefOrRef` in `module`.
                #[allow(non_snake_case)]
                #vis fn bind(
                    module: &mut ::hao::Module,
                ) -> ::hao::error::Result<::hao::dotnet::entries::TypeDefOrRef> {
                    module.import_type(<Self as ::hao::dotnet::bind::DotnetType>::DOTNET_NAME)
                }
                #(#method_fns)*
            }
        })
    } else {
        // Expression form: resolve the type and validate each declared member,
        // returning the resolved `Entry<TypeDef>`.
        let module = class
            .module
            .as_ref()
            .expect("bind expression form always has a module");
        let type_err = not_found(quote!("type `{}`", #full_name));
        let field_checks = field_names.iter().map(|n| {
            let err = not_found(quote!("field `{}` on `{}`", #n, #full_name));
            quote! {
                __class.get().find_field(#n).ok_or_else(|| #err)?;
            }
        });
        let method_checks = methods
            .iter()
            .map(|m| {
                let mname_str = m.name.to_string();
                let err = not_found(quote!(
                    "method `{}` with the declared signature on `{}`",
                    #mname_str,
                    #full_name
                ));
                let find =
                    find_declared_method(quote!(__class), &mname_str, declared_method_sig(m)?);
                Ok(quote! {
                    #find.ok_or_else(|| #err)?;
                })
            })
            .collect::<syn::Result<Vec<_>>>()?;
        Ok(quote! {{
            let __module = #module;
            (move || -> #result_ty {
                let __class = __module
                    .find_type_by_full_name(#full_name)
                    .ok_or_else(|| #type_err)?;
                #(#field_checks)*
                #(#method_checks)*
                ::core::result::Result::Ok(__class)
            })()
        }})
    }
}
