//! What the generated helper assemblies share: a class of managed methods
//! turning `GCHandle`s into objects and back and describing a caught
//! exception. Each assembly gets its own copy, so none refers to another.

use hao::prelude::well_known::{
    ExceptionMethod, GcHandleMethod, MarshalMethod, ObjectMethod, StringMethod,
    SystemRuntimeInteropServicesType, SystemType, TypeMethod,
};
use hao::prelude::*;

/// The methods of an assembly's `Hao.HandleHelpers`, and the well-known ones
/// a hand-emitted body calls beside them.
pub(crate) struct HandleHelpers {
    pub(crate) exception: TypeDefOrRef,
    pub(crate) hresult: MemberToken,
    pub(crate) string_to_cotask: MemberToken,
    /// `object HandleTarget(nint handle)`: the handle's object, `null` for 0.
    pub(crate) handle_target: MemberToken,
    /// `object TakeHandleTarget(nint handle)`: the handle's object, freeing
    /// the handle.
    pub(crate) take_handle_target: MemberToken,
    /// `nint NewHandle(object target)`: a new handle to it, 0 for `null`.
    pub(crate) new_handle: MemberToken,
    /// `void KeepAndDescribe(Exception caught, nint exception, nint thrown)`:
    /// writes a new handle to `caught` where `exception` points, unless that
    /// is 0, then a CoTaskMem UTF-16 description (the type's full name, a
    /// newline, the message) where `thrown` points. What either throws is
    /// dropped.
    pub(crate) keep_and_describe: MemberToken,
}

impl HandleHelpers {
    /// Adds the class to `module`.
    pub(crate) fn define(module: &mut Module) -> hao::error::Result<Self> {
        let exception = module.corlib_type(SystemType::Exception)?;
        let exception_sig = TypeSig::class(exception.clone());
        let class = hao::dotnet_class! { &mut *module =>
            static class "Hao".HandleHelpers {
                import {
                    SystemType::Exception;
                    class SystemRuntimeInteropServicesType::GCHandle {
                        GcHandleMethod::Alloc,
                        GcHandleMethod::ToIntPtr,
                        GcHandleMethod::FromIntPtr,
                        GcHandleMethod::GetTarget,
                        GcHandleMethod::Free,
                    }
                    class SystemType::Type { TypeMethod::GetFullName }
                    class SystemType::String { StringMethod::Concat3 }
                    class SystemRuntimeInteropServicesType::Marshal {
                        MarshalMethod::StringToCoTaskMemUni,
                    }
                    ObjectMethod::GetType;
                    ExceptionMethod::GetMessage;
                }

                fn HandleTarget(handle: nint) -> object = managed {
                    body {
                        if !handle { return null; }
                        let opened: GCHandle = GCHandle.FromIntPtr(handle);
                        return opened.GetTarget();
                    },
                };

                fn TakeHandleTarget(handle: nint) -> object = managed {
                    body {
                        let opened: GCHandle = GCHandle.FromIntPtr(handle);
                        let target: object = opened.GetTarget();
                        opened.Free();
                        return target;
                    },
                };

                fn NewHandle(target: object) -> nint = managed {
                    body {
                        if !target { return 0; }
                        let opened: GCHandle = GCHandle.Alloc(target);
                        return GCHandle.ToIntPtr(opened);
                    },
                };

                fn KeepAndDescribe(caught: { exception_sig.clone() }, exception: nint, thrown: nint) -> () = managed {
                    methods { new_handle: static NewHandle },
                    body {
                        try {
                            if exception {
                                let kept: *nint = exception;
                                *kept = new_handle(caught);
                            }
                            let exception_type: Type = caught.GetType();
                            let type_name: string = exception_type.GetFullName();
                            let message: string = caught.GetMessage();
                            let text: string = String.Concat3(type_name, "\n", message);
                            let description: *nint = thrown;
                            *description = Marshal.StringToCoTaskMemUni(text);
                        } catch (Exception) {}
                    },
                };
            }
        }?;
        Ok(Self {
            exception,
            hresult: module.import_well_known_method(ExceptionMethod::GetHResult)?,
            string_to_cotask: module
                .import_well_known_method(MarshalMethod::StringToCoTaskMemUni)?,
            handle_target: class.HandleTarget.clone(),
            take_handle_target: class.TakeHandleTarget.clone(),
            new_handle: class.NewHandle.clone(),
            keep_and_describe: class.KeepAndDescribe.clone(),
        })
    }
}
