//! Builds the helper assembly for one shape of
//! [`Runtime::call_with_handles`](crate::Runtime::call_with_handles) call.
//!
//! A managed `calli` names the exact signature it calls with, so each
//! combination of argument kinds and result kind gets its own helper. All of
//! them have one native signature, whatever the shape: the arguments arrive
//! in an array of 8-byte slots.

use hao::prelude::well_known::SystemRuntimeInteropServicesType;
use hao::prelude::*;

use super::handle_helpers::HandleHelpers;
use super::{ArgumentSource, CallArg, CallResult, InvokeHelper};
use crate::error::{Error, Result};
use crate::handle_call::{HandleCallArgumentKind, HandleCallResultKind};

/// The type holding a shape's two helpers.
pub(crate) const HELPER_TYPE: &str = "Hao.HandleCall";
/// The `[UnmanagedCallersOnly]` helper, for a thread outside managed code.
pub(crate) const PREEMPTIVE_HELPER: &str = "Invoke";
/// The same body as a plain managed method, for a thread in cooperative mode.
pub(crate) const COOPERATIVE_HELPER: &str = "CoopInvoke";

/// The name of the assembly holding the helpers for one shape: a letter per
/// argument, then one for the result, as `Hao.HandleCall.HIHD.S` for
/// `string M(object, long, object, double)`.
pub(crate) fn assembly_name(
    argument_kinds: &[HandleCallArgumentKind],
    result_kind: HandleCallResultKind,
) -> String {
    let arguments: String = argument_kinds
        .iter()
        .map(|kind| match kind {
            HandleCallArgumentKind::Handle => 'H',
            HandleCallArgumentKind::Integer => 'I',
            HandleCallArgumentKind::Float32 => 'F',
            HandleCallArgumentKind::Float64 => 'D',
        })
        .collect();
    let result = match result_kind {
        HandleCallResultKind::Nothing => 'N',
        HandleCallResultKind::Integer => 'I',
        HandleCallResultKind::Float32 => 'F',
        HandleCallResultKind::Float64 => 'D',
        HandleCallResultKind::String => 'S',
        HandleCallResultKind::Handle => 'H',
    };
    format!("{HELPER_TYPE}.{arguments}.{result}")
}

/// Builds the assembly [`assembly_name`] names:
///
/// ```csharp
/// public static class Hao.HandleCall {
///     [UnmanagedCallersOnly]
///     public static int Invoke(nint target, nint slots, R* result, nint thrown, nint* exception);
///     public static int CoopInvoke(nint target, nint slots, R* result, nint thrown, nint* exception);
/// }
/// ```
///
/// Each reads its arguments out of `slots` (a handle slot's `GCHandle` gives
/// its target, `null` for 0), calls `target` with them inside `try`/`catch`,
/// and writes the result to the 8 bytes at `result`: the integer, the float,
/// a new `GCHandle` to the object, or a CoTaskMem UTF-16 copy of the string.
/// A shape returning nothing has no `result` parameter. A caught exception is
/// described at `thrown` and, where `exception` is not null, kept in a new
/// `GCHandle` written there.
pub(crate) fn assembly(
    major: u16,
    argument_kinds: &[HandleCallArgumentKind],
    result_kind: HandleCallResultKind,
) -> Result<Vec<u8>> {
    let build = || -> hao::error::Result<Vec<u8>> {
        let mut module = Module::new(
            &assembly_name(argument_kinds, result_kind),
            ModuleKind::Dll,
            TargetRuntime::NetCoreImplementation(major),
        );
        let handles = HandleHelpers::define(&mut module)?;
        let unmanaged_callers_only = module
            .corlib_attribute(SystemRuntimeInteropServicesType::UnmanagedCallersOnlyAttribute)?;
        let helper = InvokeHelper {
            name: PREEMPTIVE_HELPER.to_owned(),
            instance: false,
            args: argument_kinds
                .iter()
                .map(|kind| match kind {
                    HandleCallArgumentKind::Handle => CallArg::HandleTarget,
                    HandleCallArgumentKind::Integer => CallArg::Value(TypeSig::INT64),
                    HandleCallArgumentKind::Float32 => CallArg::Value(TypeSig::FLOAT32),
                    HandleCallArgumentKind::Float64 => CallArg::Value(TypeSig::FLOAT64),
                })
                .collect(),
            argument_source: ArgumentSource::SlotArray,
            result: match result_kind {
                HandleCallResultKind::Nothing => CallResult::Nothing,
                HandleCallResultKind::Integer => CallResult::Value(TypeSig::INT64),
                HandleCallResultKind::Float32 => CallResult::Value(TypeSig::FLOAT32),
                HandleCallResultKind::Float64 => CallResult::Value(TypeSig::FLOAT64),
                HandleCallResultKind::String => CallResult::String,
                HandleCallResultKind::Handle => CallResult::Handle,
            },
            cooperative_twin: true,
            keeps_exception: true,
        };
        let class = module.add_static_class("Hao", "HandleCall")?;
        class.add_method(
            Method::public_static(PREEMPTIVE_HELPER, helper.signature())
                .with_attribute(unmanaged_callers_only)
                .with_body(helper.body(&handles)),
        );
        class.add_method(
            Method::public_static(COOPERATIVE_HELPER, helper.signature())
                .with_body(helper.body(&handles)),
        );
        module.write()
    };
    build().map_err(|e| Error::Other(format!("could not build a handle call helper: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shape_is_named_by_its_argument_and_result_kinds() {
        use HandleCallArgumentKind::{Float32, Float64, Handle, Integer};
        assert_eq!(
            assembly_name(
                &[Handle, Integer, Handle, Float64],
                HandleCallResultKind::String
            ),
            "Hao.HandleCall.HIHD.S"
        );
        assert_eq!(
            assembly_name(&[], HandleCallResultKind::Nothing),
            "Hao.HandleCall..N"
        );
        assert_ne!(
            assembly_name(&[Float32], HandleCallResultKind::Float32),
            assembly_name(&[Float64], HandleCallResultKind::Float32)
        );
    }

    #[test]
    fn every_result_kind_builds_an_image() {
        use HandleCallArgumentKind::{Float32, Float64, Handle, Integer};
        for result_kind in [
            HandleCallResultKind::Nothing,
            HandleCallResultKind::Integer,
            HandleCallResultKind::Float32,
            HandleCallResultKind::Float64,
            HandleCallResultKind::String,
            HandleCallResultKind::Handle,
        ] {
            let bytes = assembly(9, &[Handle, Integer, Float32, Float64], result_kind).unwrap();
            assert_eq!(&bytes[..2], b"MZ", "{result_kind:?}");
        }
    }
}
