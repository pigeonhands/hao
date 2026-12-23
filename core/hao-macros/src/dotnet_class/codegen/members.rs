//! Registration of a class's members: fields, properties, methods and constructors.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::Ident;

use super::super::parse::{Body, CtorDecl, FieldDecl, MethodDecl, PropDecl};
use super::signature_type;
use crate::type_token::TypeToken;

/// Reconstruct `params(name: ty, ..)` for forwarding into the body macros.
pub(super) fn params_section(params: &[(Ident, TypeToken)]) -> TokenStream {
    let pairs = params.iter().map(|(n, t)| quote!(#n : #t));
    quote!(params(#(#pairs),*))
}

/// `FieldFlags` for a field (`Public`, plus `Static` in a static class).
pub(super) fn field_flags(is_static: bool) -> TokenStream {
    let base = quote!(::hao::dotnet::md::streams::tables_stream::FieldFlags::Public);
    if is_static {
        quote!(#base | ::hao::dotnet::md::streams::tables_stream::FieldFlags::Static)
    } else {
        base
    }
}

/// `FieldFlags` for a property's private backing field.
pub(super) fn backing_field_flags(is_static: bool) -> TokenStream {
    let base = quote!(::hao::dotnet::md::streams::tables_stream::FieldFlags::Private);
    if is_static {
        quote!(#base | ::hao::dotnet::md::streams::tables_stream::FieldFlags::Static)
    } else {
        base
    }
}

/// Accessor (`get_`/`set_`) method flags (`Public | HideBySig | SpecialName`,
/// plus `Static` for a static property).
pub(super) fn accessor_flags(is_static: bool) -> TokenStream {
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
pub(super) fn field_op(op: TokenStream, backing: &Ident) -> TokenStream {
    quote! {
        ::hao::dotnet::il::Instruction::new(
            ::hao::dotnet::il::OpCode::#op,
            ::hao::dotnet::il::Operand::Token(#backing.clone().into()),
        )
    }
}

pub(super) fn op(op: TokenStream) -> TokenStream {
    quote!(::hao::dotnet::il::Instruction::simple(::hao::dotnet::il::OpCode::#op))
}

/// Register a field.
pub(super) fn emit_field(f: &FieldDecl, is_static: bool) -> syn::Result<TokenStream> {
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
pub(super) fn emit_prop(p: &PropDecl, is_static: bool) -> syn::Result<TokenStream> {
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
pub(super) fn pinvoke_flags(flags: &[Ident]) -> syn::Result<TokenStream> {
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
pub(super) fn emit_method(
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
        ..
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
pub(super) fn emit_ctor(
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
        Body::PInvoke { keyword_span, .. } => {
            return Err(syn::Error::new(
                *keyword_span,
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
pub(super) fn emit_default_ctor() -> TokenStream {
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
