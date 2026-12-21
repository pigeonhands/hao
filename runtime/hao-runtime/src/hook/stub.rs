//! The managed stub a hooked method jumps to, one small assembly per hook.
//!
//! ```csharp
//! static class Hao.HookStub {
//!     // Same signature as the target, the instance first.
//!     static R Stub(object a, ref byte b, int c) {
//!         pinned object pinnedA = a;
//!         pinned ref byte pinnedB = ref b;
//!         pinned object root = null;
//!         object pending = null;
//!         R result = trampoline(context, &root, &pending, pinnedA, pinnedB, c);
//!         if (pending != null) ExceptionDispatchInfo.Throw((Exception)pending);
//!         return result;            // `root` when R is an object
//!     }
//!
//!     // The way back for `Original::call`.
//!     [UnmanagedCallersOnly]
//!     static void CallOriginal(void* code, ulong* args, void* result,
//!                              object* root, object* pending) {
//!         *pending = null;
//!         try { *result = ((delegate*<…, R>)code)(args[0], args[1], …); }
//!         catch (Exception e) { *pending = e; }
//!     }
//! }
//! ```
//!
//! The stub is an ordinary managed frame and `trampoline` is called through an
//! unmanaged `calli`, so while the callback runs the thread is in preemptive
//! mode and the GC can walk (and update) everything up the stack. The pinned
//! locals keep the addresses the callback holds valid for the whole call. An
//! exception never crosses the callback's native frames: it waits in `pending`,
//! in the stub's frame, until they have returned.

use hao::dotnet::il::MethodBody;
use hao::prelude::well_known::{
    ExceptionDispatchInfoMethod, SystemRuntimeInteropServicesType, SystemType,
};
use hao::prelude::*;

use super::signature::{Passed, Primitive, StructShape, TargetSignature};
use crate::error::{Error, Result};

pub(super) const CLASS: &str = "Hao.HookStub";
pub(super) const STUB: &str = "Stub";
pub(super) const CALL_ORIGINAL: &str = "CallOriginal";

/// `CallOriginal(code, args, result, root, pending)`. `args` points at one
/// 8-byte slot per argument.
pub(super) type CallOriginal =
    unsafe extern "system" fn(usize, *const u64, *mut u64, *mut usize, *mut usize);

/// Builds the stub assembly `name` for a target with `signature`, calling
/// `trampoline(context, root, pending, args…)`. The two addresses are constants
/// in the stub's code.
pub(super) fn assembly(
    major: u16,
    name: &str,
    signature: &TargetSignature,
    trampoline: usize,
    context: usize,
) -> Result<Vec<u8>> {
    let build = || -> hao::error::Result<Vec<u8>> {
        let mut module = Module::new(
            name,
            ModuleKind::Dll,
            TargetRuntime::NetCoreImplementation(major),
        );
        let args = signature
            .args
            .iter()
            .enumerate()
            .map(|(index, passed)| managed_type(&mut module, index, passed))
            .collect::<hao::error::Result<Vec<_>>>()?;
        let returns = managed_type(&mut module, args.len(), &signature.returns)?;
        let target = MethodSig::new_static(returns, args);

        let exception = module.corlib_type(SystemType::Exception)?;
        let rethrow = module.import_well_known_method(ExceptionDispatchInfoMethod::Throw)?;
        let unmanaged_callers_only = module
            .corlib_attribute(SystemRuntimeInteropServicesType::UnmanagedCallersOnlyAttribute)?;

        let class = module.add_static_class("Hao", "HookStub")?;
        class.add_method(
            Method::public_static(STUB, target.clone()).with_body(stub_body(
                signature, &target, &exception, &rethrow, trampoline, context,
            )),
        );
        class.add_method(
            Method::public_static(
                CALL_ORIGINAL,
                MethodSig::new_static(TypeSig::VOID, vec![TypeSig::NATIVE_INT; 5]),
            )
            .with_attribute(unmanaged_callers_only)
            .with_body(call_original_body(signature, &target, exception)),
        );
        module.write()
    };
    build().map_err(|e| Error::Other(format!("could not build a hook stub: {e}")))
}

/// The managed type of argument `index`, declaring a struct with the same
/// fields for a struct: the runtime passes the two alike, and the stub needs no
/// access to the original type.
fn managed_type(module: &mut Module, index: usize, passed: &Passed) -> hao::error::Result<TypeSig> {
    Ok(match passed {
        Passed::Nothing => TypeSig::VOID,
        Passed::Primitive(primitive) => primitive.managed(),
        Passed::Object => TypeSig::OBJECT,
        Passed::ByRef => byref(),
        Passed::Pointer => TypeSig::NATIVE_INT,
        Passed::Struct(shape) => TypeSig::ValueType(mirror(module, index, shape)?),
        Passed::Unsupported(name) => unreachable!("the signature check refuses {name}"),
    })
}

fn mirror(
    module: &mut Module,
    index: usize,
    shape: &StructShape,
) -> hao::error::Result<TypeDefOrRef> {
    let value_type = module.corlib_type(SystemType::ValueType)?;
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed | TypeAttributes::SequentialLayout,
        "Hao",
        format!("Argument{index}"),
        Some(value_type),
    ));
    for (index, field) in shape.fields.iter().enumerate() {
        ty.add_field(Field::new(
            FieldFlags::Public,
            format!("F{index}"),
            FieldSig::new(field.managed()),
        ));
    }
    Ok(TypeDefOrRef::TypeDef(ty))
}

fn byref() -> TypeSig {
    TypeSig::ByRef(Box::new(TypeSig::U1))
}

fn pinned(ty: TypeSig) -> TypeSig {
    TypeSig::Pinned(Box::new(ty))
}

/// Turns the `bool` on the stack into exactly 0 or 1, the only values a Rust
/// `bool` can hold.
fn normalize_bool(e: &mut Emitter) {
    e.ldc_i4(0).op(OpCode::Cgt_Un);
}

fn stub_body(
    signature: &TargetSignature,
    target: &MethodSig,
    exception: &TypeDefOrRef,
    rethrow: &MemberToken,
    trampoline: usize,
    context: usize,
) -> MethodBody {
    Emitter::build(|e| {
        let root = e.declare_local(pinned(TypeSig::OBJECT));
        let pending = e.declare_local(TypeSig::OBJECT);
        e.ldc_i8(context as i64).op(OpCode::Conv_I);
        e.ldloca(root).op(OpCode::Conv_U);
        e.ldloca(pending).op(OpCode::Conv_U);

        let mut native = vec![TypeSig::NATIVE_INT; 3];
        for (index, passed) in signature.args.iter().enumerate() {
            let index = index as u16;
            native.push(match passed {
                Passed::Object | Passed::ByRef => {
                    let ty = target.params[usize::from(index)].clone();
                    let local = e.declare_local(pinned(ty));
                    e.ldarg(index).stloc(local);
                    e.ldloc(local).op(OpCode::Conv_I);
                    TypeSig::NATIVE_INT
                }
                Passed::Struct(_) => {
                    e.ldarga(index).op(OpCode::Conv_U);
                    TypeSig::NATIVE_INT
                }
                Passed::Primitive(primitive) => {
                    e.ldarg(index);
                    if *primitive == Primitive::Bool {
                        normalize_bool(e);
                    }
                    primitive.native()
                }
                Passed::Pointer => {
                    e.ldarg(index);
                    TypeSig::NATIVE_INT
                }
                Passed::Nothing | Passed::Unsupported(_) => {
                    unreachable!("the signature check refuses {passed}")
                }
            });
        }
        let native_return = match &signature.returns {
            Passed::Nothing => TypeSig::VOID,
            Passed::Primitive(primitive) => primitive.native(),
            _ => TypeSig::NATIVE_INT,
        };
        e.ldc_i8(trampoline as i64).op(OpCode::Conv_I);
        e.calli(MethodSig::native(native_return, native));

        // An object comes back in `root`; the address returned with it is not
        // something the GC would update.
        let result = match signature.returns {
            Passed::Nothing => None,
            Passed::Object => {
                e.op(OpCode::Pop);
                Some(root)
            }
            _ => {
                let result = e.declare_local(target.ret.clone());
                e.stloc(result);
                Some(result)
            }
        };
        let done = e.label();
        e.ldloc(pending).branch(OpCode::Brfalse, done);
        e.ldloc(pending).castclass(exception.clone());
        e.call(rethrow.clone());
        e.mark(done);
        if let Some(result) = result {
            e.ldloc(result);
        }
        e.ret();
    })
}

fn call_original_body(
    signature: &TargetSignature,
    target: &MethodSig,
    exception: TypeDefOrRef,
) -> MethodBody {
    const CODE: u16 = 0;
    const ARGS: u16 = 1;
    const RESULT: u16 = 2;
    const ROOT: u16 = 3;
    const PENDING: u16 = 4;
    Emitter::build(|e| {
        e.ldarg(PENDING).ldnull().op(OpCode::Stind_Ref);
        e.try_catch(
            exception,
            |e| {
                // The address the result is stored to goes under the call.
                match signature.returns {
                    Passed::Nothing => {}
                    Passed::Object => {
                        e.ldarg(ROOT);
                    }
                    _ => {
                        e.ldarg(RESULT);
                    }
                }
                for (index, passed) in signature.args.iter().enumerate() {
                    e.ldarg(ARGS).ldc_i4(index as i32 * 8).op(OpCode::Add);
                    match passed {
                        Passed::Primitive(primitive) => {
                            e.op(load(*primitive));
                        }
                        Passed::Object => {
                            e.op(OpCode::Ldind_Ref);
                        }
                        Passed::ByRef | Passed::Pointer => {
                            e.op(OpCode::Ldind_I);
                        }
                        Passed::Struct(_) => {
                            let TypeSig::ValueType(ty) = &target.params[index] else {
                                unreachable!("a struct has a value type signature")
                            };
                            e.op(OpCode::Ldind_I).ldobj(ty.clone());
                        }
                        Passed::Nothing | Passed::Unsupported(_) => {
                            unreachable!("the signature check refuses {passed}")
                        }
                    }
                }
                e.ldarg(CODE).calli(target.clone());
                match &signature.returns {
                    Passed::Nothing => {}
                    Passed::Primitive(primitive) => {
                        if *primitive == Primitive::Bool {
                            normalize_bool(e);
                        }
                        e.op(store(*primitive));
                    }
                    Passed::Object => {
                        // Pinned by `root` from here on, so its address holds.
                        e.op(OpCode::Stind_Ref);
                        e.ldarg(RESULT).ldarg(ROOT).op(OpCode::Ldind_Ref);
                        e.op(OpCode::Conv_I).op(OpCode::Stind_I);
                    }
                    _ => {
                        e.op(OpCode::Stind_I);
                    }
                }
            },
            |e| {
                let caught = e.declare_local(TypeSig::OBJECT);
                e.stloc(caught);
                e.ldarg(PENDING).ldloc(caught).op(OpCode::Stind_Ref);
            },
        );
        e.ret();
    })
}

fn load(primitive: Primitive) -> OpCode {
    match primitive {
        Primitive::Bool | Primitive::U8 => OpCode::Ldind_U1,
        Primitive::Char | Primitive::U16 => OpCode::Ldind_U2,
        Primitive::I8 => OpCode::Ldind_I1,
        Primitive::I16 => OpCode::Ldind_I2,
        Primitive::I32 => OpCode::Ldind_I4,
        Primitive::U32 => OpCode::Ldind_U4,
        Primitive::I64 | Primitive::U64 => OpCode::Ldind_I8,
        Primitive::IntPtr | Primitive::UIntPtr => OpCode::Ldind_I,
        Primitive::F32 => OpCode::Ldind_R4,
        Primitive::F64 => OpCode::Ldind_R8,
    }
}

fn store(primitive: Primitive) -> OpCode {
    match primitive {
        Primitive::Bool | Primitive::I8 | Primitive::U8 => OpCode::Stind_I1,
        Primitive::Char | Primitive::I16 | Primitive::U16 => OpCode::Stind_I2,
        Primitive::I32 | Primitive::U32 => OpCode::Stind_I4,
        Primitive::I64 | Primitive::U64 => OpCode::Stind_I8,
        Primitive::IntPtr | Primitive::UIntPtr => OpCode::Stind_I,
        Primitive::F32 => OpCode::Stind_R4,
        Primitive::F64 => OpCode::Stind_R8,
    }
}
