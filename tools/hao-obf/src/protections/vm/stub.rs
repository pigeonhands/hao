//! Replace a virtualized method's body with a stub that calls `HaoVm.Run`.
//!
//! The stub marshals the method's arguments into an `object[]`, calls
//! `Run(methodId, args)`, and converts the `object` result back to the declared
//! return type. Each slot crosses the boxed-`object[]` boundary by its
//! [`AbiClass`](super::AbiClass): an int-family value is boxed as `Int32`, a
//! `long` as `Int64`, and a reference is stored as-is. For an instance method,
//! `args[0]` is the receiver (`this`), so the VM body's `ldarg.0` finds it.

use hao::dotnet::il::OpCode;
use hao::dotnet::signature::{PrimitiveType, TypeSig};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

use super::{abi_class, AbiClass};
use crate::Result;

/// Replaces `method`'s body with the VM call stub for `method_id`.
pub fn install(
    module: &mut Module,
    method: &Entry<Method>,
    run: &Entry<Method>,
    method_id: i32,
) -> Result<()> {
    let object = module.corlib_type(SystemType::Object)?;
    let int = module.corlib_type(SystemType::Int32)?;
    let long_t = module.corlib_type(SystemType::Int64)?;
    let single_t = module.corlib_type(SystemType::Single)?;
    let double_t = module.corlib_type(SystemType::Double)?;
    let string_t = module.corlib_type(SystemType::String)?;
    let sig = method.get().signature.clone();
    let has_this = sig.has_this();
    // ABI slots, in `ldarg` order: `this` (if any) at 0, then the declared
    // params. `ldarg(slot)` in the stub matches `Ldarg(slot)` in the VM body.
    let total = sig.params.len() + has_this as usize;

    let body = Emitter::build(|e| {
        e.ldc_i4(method_id);
        e.ldc_i4(total as i32);
        e.newarr(object.clone());
        for slot in 0..total {
            e.dup().ldc_i4(slot as i32).ldarg(slot as u16);
            // `this` is a reference (a struct `this` is rejected by the gate), so
            // it needs no box; params box per their ABI class.
            if !(has_this && slot == 0) {
                let param = &sig.params[slot - has_this as usize];
                match abi_class(param) {
                    Some(AbiClass::Int) => {
                        e.box_(int.clone());
                    }
                    Some(AbiClass::Long) => {
                        e.box_(long_t.clone());
                    }
                    Some(AbiClass::Single) => {
                        e.box_(single_t.clone());
                    }
                    Some(AbiClass::Double) => {
                        e.box_(double_t.clone());
                    }
                    // Ref: store the reference directly. `None` cannot occur —
                    // the gate admitted this signature.
                    _ => {}
                }
            }
            e.op(OpCode::Stelem_Ref);
        }
        e.call(run.clone());
        // Convert the boxed `object` result to the declared return type.
        match abi_class(&sig.ret) {
            Some(AbiClass::Int) => {
                e.unbox_any(int.clone());
            }
            Some(AbiClass::Long) => {
                e.unbox_any(long_t.clone());
            }
            Some(AbiClass::Single) => {
                e.unbox_any(single_t.clone());
            }
            Some(AbiClass::Double) => {
                e.unbox_any(double_t.clone());
            }
            Some(AbiClass::Ref) => match &sig.ret {
                // `object` needs no cast; `string`/a class must `castclass` to
                // stay verifiable (`Run` is typed to return `object`).
                TypeSig::Primitive(PrimitiveType::Object) => {}
                TypeSig::Primitive(PrimitiveType::String) => {
                    e.castclass(string_t.clone());
                }
                TypeSig::Class(tdr) => {
                    e.castclass(tdr.clone());
                }
                _ => {}
            },
            None => {}
        }
        e.ret();
    });
    method.get_mut().body = Some(body);
    Ok(())
}
