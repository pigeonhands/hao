//! Resolution of `import { .. }` entries against `__module`, shared by
//! `managed_body!` (per body) and `dotnet_class!` (once per class).
//!
//! Every entry goes through the registry: a type through its
//! [`RegistryImport`](hao::dotnet::entries::well_known::RegistryImport) (so a
//! nested type is scoped to its enclosing type, a value type is `valuetype`, and
//! a type from another assembly references that assembly), a method through its
//! registry enum's own import and call kind (so a custom `MethodRegistry` works
//! as well as the built-in catalog).

use proc_macro2::TokenStream;
use quote::quote;
use syn::{Expr, Ident};

use super::codegen::call_kind;

/// The expression importing the registry type `ty` as a `TypeSig`. With
/// `force_value_type` (an explicit `valuetype` import) the reference is a
/// `valuetype` whatever the registry says.
pub(crate) fn import_type_sig(ty: &Expr, force_value_type: bool) -> TokenStream {
    let import = quote!(::hao::dotnet::entries::well_known::RegistryImport::import_into(
        #ty, __module,
    )?);
    if !force_value_type {
        return import;
    }
    quote! {{
        let __imported: ::hao::dotnet::signature::TypeSig = #import;
        ::hao::dotnet::signature::TypeSig::value_type(
            ::hao::dotnet::signature::TypeSig::type_def_or_ref(&__imported)
                .cloned()
                .ok_or_else(|| ::hao::error::HaoError::Import(
                    "a `valuetype` import must name a class or value type".to_owned(),
                ))?,
        )
    }}
}

/// The expression importing the registry method `method` as a `ManagedMethod`,
/// instantiated for `type_arg_sigs` (a generic-instance group's arguments) and
/// `method_arg_sigs` (a generic method's). Its call kind is the registry's,
/// unless `kind` names one explicitly.
pub(crate) fn import_method(
    kind: &Option<Ident>,
    method: TokenStream,
    type_arg_sigs: &[TokenStream],
    method_arg_sigs: &[TokenStream],
) -> syn::Result<TokenStream> {
    let import = if type_arg_sigs.is_empty() && method_arg_sigs.is_empty() {
        quote!(::hao::dotnet::entries::well_known::RegistryImport::import_into(
            #method, __module,
        )?)
    } else {
        quote!((#method).import_instantiated(
            __module,
            &[ #(#type_arg_sigs),* ],
            &[ #(#method_arg_sigs),* ],
        )?)
    };
    Ok(match kind {
        None => quote! {{
            let __imported: ::hao::dotnet::il::ManagedMethod = #import;
            __imported
        }},
        Some(k) => {
            let kind = call_kind(k)?;
            quote! {{
                let mut __imported: ::hao::dotnet::il::ManagedMethod = #import;
                __imported.kind = #kind;
                __imported
            }}
        }
    })
}
