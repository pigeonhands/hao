//! Builds the managed helpers behind
//! [`Runtime::call_with_handles_keeping_exception`](crate::Runtime::call_with_handles_keeping_exception)
//! and [`Runtime::rethrow_entry`](crate::Runtime::rethrow_entry) on Mono.
//!
//! A managed `calli` names the exact signature it calls with, so each
//! combination of argument kinds and result kind gets its own helper, in an
//! assembly of its own. All of them have one native signature: the arguments
//! arrive in an array of 8-byte slots.

use hao::prelude::well_known::{
    SystemRuntimeExceptionServicesType, SystemRuntimeInteropServicesType, SystemType,
};
use hao::prelude::*;

use crate::error::{Error, Result};

/// The type holding a shape's helper.
pub(super) const CALL_TYPE: &str = "Hao.CatchingCall";
/// `object Invoke(nint target, nint slots, nint result)`.
pub(super) const CALL_HELPER: &str = "Invoke";
/// The assembly and the type holding the rethrow helper.
pub(super) const RETHROW_TYPE: &str = "Hao.Rethrower";
/// `void Rethrow(nint exception)`.
pub(super) const RETHROW_HELPER: &str = "Rethrow";

/// How one argument slot is passed. An object is passed as the integer its
/// address is: the two travel alike, and the collector finds the address in
/// the slot array, on the calling thread's stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum SlotKind {
    Integer,
    Float32,
    Float64,
}

/// What the called method leaves in its return register, written to the 8
/// bytes at the helper's `result`. An object or a string is an
/// [`Integer`](Self::Integer): its address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum ReturnKind {
    Nothing,
    Integer,
    Float32,
    Float64,
}

/// The name of the assembly holding the helper for one shape: a letter per
/// argument, then one for the result, as `Hao.CatchingCall.IID.F` for
/// `float M(long, long, double)`.
pub(super) fn call_assembly_name(arguments: &[SlotKind], returns: ReturnKind) -> String {
    let arguments: String = arguments
        .iter()
        .map(|kind| match kind {
            SlotKind::Integer => 'I',
            SlotKind::Float32 => 'F',
            SlotKind::Float64 => 'D',
        })
        .collect();
    let returns = match returns {
        ReturnKind::Nothing => 'N',
        ReturnKind::Integer => 'I',
        ReturnKind::Float32 => 'F',
        ReturnKind::Float64 => 'D',
    };
    format!("{CALL_TYPE}.{arguments}.{returns}")
}

/// Builds the assembly [`call_assembly_name`] names:
///
/// ```csharp
/// public static class Hao.CatchingCall {
///     public static object Invoke(nint target, nint slots, nint result) {
///         try { *(R*)result = ((delegate*<A0, A1, …, R>)target)(*(A0*)slots, …); }
///         catch (Exception thrown) { return thrown; }
///         return null;
///     }
/// }
/// ```
///
/// The helper returns what `target` threw, or `null`. A shape returning
/// nothing writes nothing to `result`.
pub(super) fn call_assembly(arguments: &[SlotKind], returns: ReturnKind) -> Result<Vec<u8>> {
    let build = || -> hao::error::Result<Vec<u8>> {
        let mut module = Module::new(
            &call_assembly_name(arguments, returns),
            ModuleKind::Dll,
            TargetRuntime::NetFramework,
        );
        let exception = module.corlib_type(SystemType::Exception)?;
        let argument_type = |kind: &SlotKind| match kind {
            SlotKind::Integer => TypeSig::INT64,
            SlotKind::Float32 => TypeSig::FLOAT32,
            SlotKind::Float64 => TypeSig::FLOAT64,
        };
        let call_signature = MethodSig::new_static(
            match returns {
                ReturnKind::Nothing => TypeSig::VOID,
                ReturnKind::Integer => TypeSig::INT64,
                ReturnKind::Float32 => TypeSig::FLOAT32,
                ReturnKind::Float64 => TypeSig::FLOAT64,
            },
            arguments.iter().map(argument_type).collect(),
        );
        let body = Emitter::build(|e| {
            let thrown = e.declare_local(TypeSig::OBJECT);
            e.ldnull().stloc(thrown);
            e.try_catch(
                exception.clone(),
                |e| {
                    if returns != ReturnKind::Nothing {
                        e.ldarg(2);
                    }
                    for (index, kind) in arguments.iter().enumerate() {
                        e.ldarg(1);
                        if index > 0 {
                            e.ldc_i4(index as i32 * 8).op(OpCode::Add);
                        }
                        e.op(match kind {
                            SlotKind::Integer => OpCode::Ldind_I8,
                            SlotKind::Float32 => OpCode::Ldind_R4,
                            SlotKind::Float64 => OpCode::Ldind_R8,
                        });
                    }
                    e.ldarg(0).calli(call_signature.clone());
                    match returns {
                        ReturnKind::Nothing => {}
                        ReturnKind::Integer => {
                            e.op(OpCode::Stind_I8);
                        }
                        ReturnKind::Float32 => {
                            e.op(OpCode::Stind_R4);
                        }
                        ReturnKind::Float64 => {
                            e.op(OpCode::Stind_R8);
                        }
                    }
                },
                |e| {
                    e.stloc(thrown);
                },
            );
            e.ldloc(thrown).ret();
        });
        let class = module.add_static_class("Hao", "CatchingCall")?;
        class.add_method(
            Method::public_static(
                CALL_HELPER,
                MethodSig::new_static(TypeSig::OBJECT, vec![TypeSig::NATIVE_INT; 3]),
            )
            .with_body(body),
        );
        module.write()
    };
    build().map_err(|e| Error::Other(format!("could not build a catching call helper: {e}")))
}

/// Builds the assembly `Hao.Rethrower`:
///
/// ```csharp
/// public static class Hao.Rethrower {
///     public static void Rethrow(nint exception) {
///         GCHandle handle = GCHandle.FromIntPtr(exception);
///         object thrown = handle.Target;
///         handle.Free();
///         ExceptionDispatchInfo.Capture((Exception)thrown).Throw();
///     }
/// }
/// ```
pub(super) fn rethrow_assembly() -> Result<Vec<u8>> {
    let build = || -> hao::error::Result<Vec<u8>> {
        let mut module = Module::new(RETHROW_TYPE, ModuleKind::Dll, TargetRuntime::NetFramework);
        let exception = module.corlib_type(SystemType::Exception)?;
        let gc_handle = SystemRuntimeInteropServicesType::GCHandle;
        let gchandle = TypeSig::ValueType(module.corlib_type(gc_handle)?);
        let from_int_ptr = module.import_corlib_method(
            gc_handle,
            "FromIntPtr",
            MethodSig::new_static(gchandle.clone(), vec![TypeSig::NATIVE_INT]),
        )?;
        let target = module.import_corlib_method(
            gc_handle,
            "get_Target",
            MethodSig::new_instance(TypeSig::OBJECT, vec![]),
        )?;
        let free = module.import_corlib_method(
            gc_handle,
            "Free",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )?;
        let dispatch_info = SystemRuntimeExceptionServicesType::ExceptionDispatchInfo;
        let dispatch_info_type = TypeSig::Class(module.corlib_type(dispatch_info)?);
        let capture = module.import_corlib_method(
            dispatch_info,
            "Capture",
            MethodSig::new_static(dispatch_info_type, vec![TypeSig::Class(exception.clone())]),
        )?;
        let throw = module.import_corlib_method(
            dispatch_info,
            "Throw",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )?;
        let class = module.add_static_class("Hao", "Rethrower")?;
        class.add_method(
            Method::public_static(
                RETHROW_HELPER,
                MethodSig::new_static(TypeSig::VOID, vec![TypeSig::NATIVE_INT]),
            )
            .with_body(Emitter::build(|e| {
                let handle = e.declare_local(gchandle.clone());
                let thrown = e.declare_local(TypeSig::OBJECT);
                e.ldarg(0).call(from_int_ptr.clone()).stloc(handle);
                e.ldloca(handle).call(target.clone()).stloc(thrown);
                e.ldloca(handle).call(free.clone());
                e.ldloc(thrown)
                    .castclass(exception.clone())
                    .call(capture.clone())
                    .callvirt(throw.clone())
                    .ret();
            })),
        );
        module.write()
    };
    build().map_err(|e| Error::Other(format!("could not build the rethrow helper: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shape_is_named_by_its_slots_and_what_it_returns() {
        assert_eq!(
            call_assembly_name(
                &[SlotKind::Integer, SlotKind::Integer, SlotKind::Float64],
                ReturnKind::Float32
            ),
            "Hao.CatchingCall.IID.F"
        );
        assert_eq!(
            call_assembly_name(&[], ReturnKind::Nothing),
            "Hao.CatchingCall..N"
        );
    }

    #[test]
    fn every_helper_builds_an_image() {
        let arguments = [SlotKind::Integer, SlotKind::Float32, SlotKind::Float64];
        for returns in [
            ReturnKind::Nothing,
            ReturnKind::Integer,
            ReturnKind::Float32,
            ReturnKind::Float64,
        ] {
            let bytes = call_assembly(&arguments, returns).unwrap();
            assert_eq!(&bytes[..2], b"MZ", "{returns:?}");
        }
        assert_eq!(&rethrow_assembly().unwrap()[..2], b"MZ");
    }
}
