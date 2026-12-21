//! The `Hao.HookTargets` helper assembly: what a hook needs to know about its
//! target, read by managed reflection.
//!
//! `Describe` finds a method and reports its handle, its declaring type's
//! handle, and how its arguments and return value are passed. `Prepare`
//! compiles a method by handle. Both are `[UnmanagedCallersOnly]`, so they are
//! entered from a thread outside managed code.

use std::ffi::c_void;

use hao::prelude::well_known::{
    AppDomainMethod, AssemblyMethod, AssemblyNameMethod, BindingFlags, FieldInfoMethod,
    ListTMethod, MarshalMethod, MemberInfoMethod, MethodBaseMethod, MethodInfoMethod,
    ParameterInfoMethod, RuntimeHelpersMethod, RuntimeMethodHandleMethod, RuntimeTypeHandleMethod,
    StringMethod, SystemCollectionsGenericType, SystemReflectionType,
    SystemRuntimeInteropServicesType, SystemType, TypeMethod,
};
use hao::prelude::*;

use crate::coreclr::CharT;
use crate::error::{Error, Result};

pub(super) const ASSEMBLY: &str = "Hao.HookTargets";
pub(super) const CLASS: &str = "Hao.HookTargets";
/// A method of the class that nothing calls, so it isn't compiled until asked
/// for.
pub(super) const NEVER_CALLED: &str = "NeverCalled";

const FIELD_FLAGS: i32 = BindingFlags::INSTANCE
    .union(BindingFlags::PUBLIC)
    .union(BindingFlags::NON_PUBLIC)
    .bits();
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

/// `Describe(typeName, assemblyName, methodName, handles)`: the method's
/// description (see [`super::signature`]) as a CoTaskMem UTF-16 string, or null
/// when there is no such method. Fills in `handles`.
pub(super) type Describe =
    unsafe extern "system" fn(*const CharT, *const CharT, *const CharT, *mut Handles) -> *mut CharT;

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
        let list = module.corlib_type(SystemCollectionsGenericType::List_1)?;
        let list_sig = &TypeSig::GenericInst {
            generic: Box::new(TypeSig::Class(list)),
            args: vec![TypeSig::OBJECT],
        };

        let method = |class: &Entry<TypeDef>, name: &str| {
            MemberToken::Method(
                class
                    .get()
                    .find_method(name)
                    .expect("declared in the class"),
            )
        };

        let names = hao::dotnet_class! { &mut module =>
            static class "Hao".TypeNames {
                import {
                    class SystemType::Type {
                        TypeMethod::GetFullName,
                        TypeMethod::GetIsByRef,
                        TypeMethod::GetIsPointer,
                        TypeMethod::GetIsFunctionPointer,
                        TypeMethod::GetIsValueType,
                        TypeMethod::GetIsEnum,
                        TypeMethod::GetEnumUnderlyingType,
                    }
                }

                // How a value of the type is passed: `&`, `*`, `object`, or the
                // full name of a value type (of an enum's underlying type).
                fn PassedAs(type_arg: { type_sig.clone() }) -> string = managed {
                    body {
                        let ty: Type = type_arg;
                        if ty.GetIsByRef() { return "&"; }
                        if ty.GetIsPointer() { return "*"; }
                        if ty.GetIsFunctionPointer() { return "*"; }
                        if ty.GetIsEnum() {
                            let underlying: Type = ty.GetEnumUnderlyingType();
                            return underlying.GetFullName();
                        }
                        if ty.GetIsValueType() { return ty.GetFullName(); }
                        return "object";
                    },
                };
            }
        }?;
        let passed_as = method(&names, "PassedAs");

        let shapes = hao::dotnet_class! { &mut module =>
            static class "Hao".TypeShapes {
                import {
                    class SystemType::Type {
                        TypeMethod::GetFieldsBF,
                        TypeMethod::GetIsValueType,
                        TypeMethod::GetIsPrimitive,
                        TypeMethod::GetIsEnum,
                        TypeMethod::GetIsGenericType,
                        TypeMethod::GetIsLayoutSequential,
                    }
                    class SystemReflectionType::FieldInfo {
                        FieldInfoMethod::GetFieldType,
                    }
                    class List<object> = SystemCollectionsGenericType::List_1 {
                        ListTMethod::Add,
                    }
                    size_of = MarshalMethod::SizeOfType;
                }

                // Adds how the type is passed and, for a plain struct, `{`, its
                // size, how each field would be passed, and `}`.
                fn Append(lines_arg: { list_sig.clone() }, type_arg: { type_sig.clone() }) -> () = managed {
                    methods { passed_as: static passed_as.clone() },
                    body {
                        let lines: List<object> = lines_arg;
                        let ty: Type = type_arg;
                        let name: string = passed_as(ty);
                        lines.Add(name);
                        if !ty.GetIsValueType() { return; }
                        if ty.GetIsPrimitive() { return; }
                        if ty.GetIsEnum() { return; }
                        if ty.GetIsGenericType() { return; }
                        if !ty.GetIsLayoutSequential() { return; }
                        let fields: [FieldInfo] = ty.GetFieldsBF(const FIELD_FLAGS);
                        let field_count: i32 = fields.Length;
                        if !field_count { return; }
                        lines.Add("{");
                        let size: i32 = size_of(ty);
                        lines.Add(box size);
                        for field: FieldInfo in fields {
                            let field_type: Type = field.GetFieldType();
                            let field_name: string = passed_as(field_type);
                            lines.Add(field_name);
                        }
                        lines.Add("}");
                    },
                };
            }
        }?;
        let append = method(&shapes, "Append");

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
        let find_type = method(&lookup, "FindType");

        hao::dotnet_class! { &mut module =>
            static class "Hao".HookTargets {
                import {
                    SystemType::RuntimeMethodHandle;
                    SystemType::RuntimeTypeHandle;

                    class SystemType::Type {
                        TypeMethod::GetMethodBF,
                        TypeMethod::GetIsValueType,
                        TypeMethod::GetIsGenericType,
                        TypeMethod::GetTypeHandle,
                    }
                    class SystemReflectionType::MethodInfo {
                        MethodBaseMethod::GetMethodHandle,
                        MethodBaseMethod::GetParameters,
                        MethodBaseMethod::GetIsStatic,
                        MethodInfoMethod::GetReturnType,
                        MemberInfoMethod::GetDeclaringType,
                    }
                    class SystemReflectionType::ParameterInfo {
                        ParameterInfoMethod::GetParameterType,
                    }
                    class SystemRuntimeInteropServicesType::Marshal {
                        MarshalMethod::PtrToStringAuto,
                        MarshalMethod::StringToCoTaskMemUni,
                        MarshalMethod::WriteIntPtr,
                    }
                    class SystemType::String {
                        StringMethod::JoinObjects,
                    }
                    class List<object> = SystemCollectionsGenericType::List_1 {
                        ListTMethod::New,
                        ListTMethod::Add,
                        ListTMethod::ToArray,
                    }
                    RuntimeMethodHandleMethod::GetFunctionPointer;
                    method_handle_value = RuntimeMethodHandleMethod::GetValue;
                    type_handle_value = RuntimeTypeHandleMethod::GetValue;
                    method_handle_from = RuntimeMethodHandleMethod::FromIntPtr;
                    prepare = RuntimeHelpersMethod::PrepareMethod;
                }

                #[unmanaged_callers_only]
                fn Describe(type_name_ptr: nint, assembly_name_ptr: nint, method_name_ptr: nint, handles: nint) -> nint = managed {
                    exception: exception.clone(),
                    methods {
                        find_type: static find_type.clone(),
                        append: static append.clone(),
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

                        let lines: List<object> = new List<object>();
                        if method.GetIsStatic() {
                            lines.Add("static");
                        } else {
                            lines.Add("instance");
                        }
                        if declaring.GetIsValueType() {
                            lines.Add("struct");
                        } else {
                            lines.Add("class");
                        }
                        if declaring.GetIsGenericType() {
                            lines.Add("generic");
                        } else {
                            lines.Add("plain");
                        }
                        let return_type: Type = method.GetReturnType();
                        append(lines, return_type);
                        let parameters: [ParameterInfo] = method.GetParameters();
                        for parameter: ParameterInfo in parameters {
                            let parameter_type: Type = parameter.GetParameterType();
                            append(lines, parameter_type);
                        }
                        let all: [object] = lines.ToArray();
                        let joined: string = String.JoinObjects("\n", all);
                        result = Marshal.StringToCoTaskMemUni(joined);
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
