//! Display names of signature types, as a constructed type (a type spec)
//! shows in [`TypeDefOrRef::full_name`]: ``Ns.List`1<System.Int32>``,
//! `System.Byte[]`, `!0&`, `!!1*`.

use super::TypeDefOrRef;
use crate::dotnet::signature::{PrimitiveType, TypeSig};

/// `sig`'s display name, naming each class or value type with `name_of`.
pub(crate) fn type_sig_full_name(
    sig: &TypeSig,
    name_of: &dyn Fn(&TypeDefOrRef) -> String,
) -> String {
    let mut out = String::new();
    write_sig(&mut out, sig, name_of);
    out
}

fn write_sig(out: &mut String, sig: &TypeSig, name_of: &dyn Fn(&TypeDefOrRef) -> String) {
    match sig {
        TypeSig::Primitive(PrimitiveType::Void) => out.push_str("System.Void"),
        TypeSig::Primitive(primitive) => {
            out.push_str("System.");
            out.push_str(primitive.clr_name().unwrap_or_default());
        }
        TypeSig::ValueType(ty) | TypeSig::Class(ty) => out.push_str(&name_of(ty)),
        TypeSig::Ptr(element) => {
            write_sig(out, element, name_of);
            out.push('*');
        }
        TypeSig::ByRef(element) => {
            write_sig(out, element, name_of);
            out.push('&');
        }
        TypeSig::Pinned(element) => write_sig(out, element, name_of),
        TypeSig::SzArray(element) => {
            write_sig(out, element, name_of);
            out.push_str("[]");
        }
        TypeSig::Array { element, shape } => {
            write_sig(out, element, name_of);
            out.push('[');
            if shape.rank <= 1 {
                out.push('*');
            } else {
                out.push_str(&",".repeat(shape.rank as usize - 1));
            }
            out.push(']');
        }
        TypeSig::GenericInst { generic, args } => {
            write_sig(out, generic, name_of);
            out.push('<');
            for (index, arg) in args.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_sig(out, arg, name_of);
            }
            out.push('>');
        }
        TypeSig::Var(number) => out.push_str(&format!("!{number}")),
        TypeSig::MVar(number) => out.push_str(&format!("!!{number}")),
        TypeSig::FnPtr(method) => {
            out.push_str("method ");
            write_sig(out, &method.ret, name_of);
            out.push_str(" *(");
            for (index, param) in method.params.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_sig(out, param, name_of);
            }
            out.push(')');
        }
        TypeSig::Modified {
            required,
            modifier,
            ty,
        } => {
            write_sig(out, ty, name_of);
            out.push_str(if *required { " modreq(" } else { " modopt(" });
            out.push_str(&name_of(modifier));
            out.push(')');
        }
    }
}
