//! Lowering of a class-level `import { .. }` block.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};

use crate::managed_body::{
    group_method_ident, import_method, import_type_sig, path_to_expr, Import,
};

/// Lowers a class-level `import {}`: a `#resolution` that resolves each dep once
/// in the registration closure — types to a `TypeSig`-ready handle, methods to a
/// pre-built `__wkm_<name>` `ManagedMethod` (kind derived/explicit) — and a
/// `#shared_bridge` (`shared( types(..) imported(..) groups(..) )`) spliced into
/// every managed body so each names the shared deps. Group methods are forwarded
/// under their `__g_Type_M` names; the `groups(..)` registry lets the body resolve
/// `Type.M(..)` (no receiver) and `recv.M(..)` (by the receiver's type).
pub(super) fn emit_shared_imports(imports: &[Import]) -> syn::Result<(TokenStream, TokenStream)> {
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
