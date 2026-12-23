//! The `Hao.HookTargets` helper assembly: what a hook needs to know about its
//! target, read by managed reflection.
//!
//! `Find` finds a method by name and reports its handle and its declaring
//! type's. `Prepare` compiles a method by handle. Both are `[UnmanagedCallersOnly]`, so they are
//! entered from a thread outside managed code.

use std::ffi::c_void;

use hao::prelude::well_known::{
    AppDomainMethod, AssemblyMethod, AssemblyNameMethod, BindingFlags, MarshalMethod,
    MemberInfoMethod, MethodBaseMethod, RuntimeHelpersMethod, RuntimeMethodHandleMethod,
    RuntimeTypeHandleMethod, StringMethod, SystemReflectionType, SystemRuntimeInteropServicesType,
    SystemType, TypeMethod,
};
use hao::prelude::*;

use crate::coreclr::CharT;
use crate::error::{Error, Result};

pub(super) const ASSEMBLY: &str = "Hao.HookTargets";
pub(super) const CLASS: &str = "Hao.HookTargets";
/// A method of the class that nothing calls, so it isn't compiled until asked
/// for.
pub(super) const NEVER_CALLED: &str = "NeverCalled";

const METHOD_FLAGS: i32 = BindingFlags::STATIC
    .union(BindingFlags::INSTANCE)
    .union(BindingFlags::PUBLIC)
    .union(BindingFlags::NON_PUBLIC)
    .bits();

/// The runtime's own identities of a method and of the type declaring it.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Handles {
    /// `RuntimeMethodHandle.Value`.
    pub(super) method: usize,
    /// `RuntimeTypeHandle.Value` of the declaring type.
    pub(super) declaring_type: usize,
}

/// `Find(typeName, assemblyName, methodName, handles)`: fills in `handles`, or
/// returns 0 when there is no such method.
pub(super) type Find =
    unsafe extern "system" fn(*const CharT, *const CharT, *const CharT, *mut Handles) -> isize;

/// `Prepare(methodHandle)`: compiles the method; its entry point, or null.
pub(super) type Prepare = unsafe extern "system" fn(usize) -> *mut c_void;

/// Builds the helper assembly for .NET `major`.
pub(super) fn assembly(major: u16) -> Result<Vec<u8>> {
    let build = || -> hao::error::Result<Vec<u8>> {
        let mut module = Module::new(
            ASSEMBLY,
            ModuleKind::Dll,
            TargetRuntime::NetCoreImplementation(major),
        );
        let exception = module.corlib_type(SystemType::Exception)?;
        let type_sig = &TypeSig::Class(module.corlib_type(SystemType::Type)?);
        let lookup = hao::dotnet_class! { &mut module =>
            static class "Hao".TypeLookup {
                import {
                    class SystemType::Type { TypeMethod::GetTypeStatic }
                    class SystemReflectionType::Assembly {
                        AssemblyMethod::GetTypeStr,
                        AssemblyMethod::GetName,
                    }
                    class SystemReflectionType::AssemblyName { AssemblyNameMethod::GetName }
                    class SystemType::AppDomain {
                        AppDomainMethod::GetCurrentDomain,
                        AppDomainMethod::GetAssemblies,
                    }
                    string_equals = StringMethod::OpEquality;
                    concat = StringMethod::Concat3;
                }
                // The type by assembly-qualified name, or from a loaded assembly
                // of that name in any load context; null when there is none.
                fn FindType(type_name: string, assembly_name: string) -> { type_sig.clone() } = managed {
                    body {
                        let qualified: string = concat(type_name, ", ", assembly_name);
                        let direct: Type = Type.GetTypeStatic(qualified);
                        if direct { return direct; }
                        let domain: AppDomain = AppDomain.GetCurrentDomain();
                        let assemblies: [Assembly] = domain.GetAssemblies();
                        for current: Assembly in assemblies {
                            let identity: AssemblyName = current.GetName();
                            let current_name: string = identity.GetName();
                            if !string_equals(current_name, assembly_name) { continue; }
                            let found: Type = current.GetTypeStr(type_name);
                            if found { return found; }
                        }
                        return null;
                    },
                };
            }
        }?;

        hao::dotnet_class! { &mut module =>
            static class "Hao".HookTargets {
                import {
                    SystemType::RuntimeMethodHandle;
                    SystemType::RuntimeTypeHandle;

                    class SystemType::Type {
                        TypeMethod::GetMethodBF,
                        TypeMethod::GetTypeHandle,
                    }
                    class SystemReflectionType::MethodInfo {
                        MethodBaseMethod::GetMethodHandle,
                        MemberInfoMethod::GetDeclaringType,
                    }
                    class SystemRuntimeInteropServicesType::Marshal {
                        MarshalMethod::PtrToStringAuto,
                        MarshalMethod::WriteIntPtr,
                    }
                    RuntimeMethodHandleMethod::GetFunctionPointer;
                    method_handle_value = RuntimeMethodHandleMethod::GetValue;
                    type_handle_value = RuntimeTypeHandleMethod::GetValue;
                    method_handle_from = RuntimeMethodHandleMethod::FromIntPtr;
                    prepare = RuntimeHelpersMethod::PrepareMethod;
                }

                #[unmanaged_callers_only]
                fn Find(type_name_ptr: nint, assembly_name_ptr: nint, method_name_ptr: nint, handles: nint) -> nint = managed {
                    exception: exception.clone(),
                    methods {
                        find_type: static lookup.FindType.clone(),
                    },
                    result: nint = 0,
                    body {
                        let type_name: string = Marshal.PtrToStringAuto(type_name_ptr);
                        let assembly_name: string = Marshal.PtrToStringAuto(assembly_name_ptr);
                        let method_name: string = Marshal.PtrToStringAuto(method_name_ptr);
                        let found: Type = find_type(type_name, assembly_name);
                        if !found { return; }
                        let method: MethodInfo = found.GetMethodBF(method_name, const METHOD_FLAGS);
                        if !method { return; }

                        let method_handle: RuntimeMethodHandle = method.GetMethodHandle();
                        let method_value: nint = method_handle.method_handle_value();
                        Marshal.WriteIntPtr(handles, 0, method_value);
                        let declaring: Type = method.GetDeclaringType();
                        let type_handle: RuntimeTypeHandle = declaring.GetTypeHandle();
                        let type_value: nint = type_handle.type_handle_value();
                        Marshal.WriteIntPtr(handles, 8, type_value);
                        result = 1;
                    },
                };

                fn NeverCalled() -> i32 = managed {
                    body { return 0; },
                };

                #[unmanaged_callers_only]
                fn Prepare(method: nint) -> nint = managed {
                    exception: exception.clone(),
                    result: nint = 0,
                    body {
                        let handle: RuntimeMethodHandle = method_handle_from(method);
                        // A virtual method gets its entry point when something
                        // first asks for it, and preparing one that has none
                        // yet compiles nothing.
                        _ = handle.GetFunctionPointer();
                        prepare(handle);
                        result = handle.GetFunctionPointer();
                    },
                };
            }
        }?;
        module.write()
    };
    build().map_err(|e| Error::Other(format!("could not build {ASSEMBLY}: {e}")))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_helper_assembly_builds() {
        for major in [8, 9, 10] {
            let bytes = super::assembly(major).unwrap();
            assert_eq!(&bytes[..2], b"MZ", ".NET {major}");
        }
    }
}
