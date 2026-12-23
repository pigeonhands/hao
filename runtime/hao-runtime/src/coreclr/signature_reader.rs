//! What CoreCLR knows of a method by its code, for
//! [`Runtime::native_signature`](crate::Runtime::native_signature).
//!
//! The `Hao.SignatureReader` helper assembly reads it by reflection.
//! `DescribeMethod` takes a method's handle and `DescribeStruct` a type's;
//! both return lines of text. A type is three lines: how it is passed (`&`,
//! `*`, `object` or `value`), its full name and its handle, those of the
//! underlying type for an enum. Field offsets and struct sizes, which
//! reflection doesn't give, are read from the runtime's own descriptors here.

use std::ffi::c_void;

use hao::prelude::well_known::{
    BindingFlags, FieldInfoMethod, ListTMethod, MarshalMethod, MemberInfoMethod, MethodBaseMethod,
    MethodInfoMethod, ParameterInfoMethod, RuntimeFieldHandleMethod, RuntimeMethodHandleMethod,
    RuntimeTypeHandleMethod, StringMethod, SystemCollectionsGenericType, SystemReflectionType,
    SystemRuntimeInteropServicesType, SystemType, TypeMethod,
};
use hao::prelude::*;
use native::Type as NativeType;

use super::{fields::FieldDescriptor, read_cotask_utf16, CharT, CoreClr};
use crate::error::{Error, Result};
use crate::hook::method_of_code;
use crate::native_signature::{
    DescribedMethod, DescribedStruct, DescribedType, LayoutKind, StructHandle, StructSize,
};

const ASSEMBLY: &str = "Hao.SignatureReader";
const CLASS: &str = "Hao.SignatureReader";

const FIELD_FLAGS: i32 = BindingFlags::INSTANCE
    .union(BindingFlags::PUBLIC)
    .union(BindingFlags::NON_PUBLIC)
    .bits();

/// A helper that describes what a handle names: a CoTaskMem UTF-16 string, or
/// null when it threw.
type DescribeHandle = unsafe extern "system" fn(usize) -> *mut CharT;

/// As [`DescribeHandle`], taking a method's handle and that of the type
/// declaring it, or 0.
type DescribeMethodHandle = unsafe extern "system" fn(usize, usize) -> *mut CharT;

/// The helper's entry points, loaded by the first signature asked for.
pub(super) struct SignatureReader {
    describe_method: DescribeMethodHandle,
    describe_struct: DescribeHandle,
}

impl CoreClr {
    fn signature_reader(&self) -> Result<&SignatureReader> {
        static LOADING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        if let Some(reader) = self.signature_reader.get() {
            return Ok(reader);
        }
        let _loading = LOADING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(reader) = self.signature_reader.get() {
            return Ok(reader);
        }
        self.load_assembly_bytes(&assembly(self.major())?)?;
        let entry = |name| self.function_pointer(ASSEMBLY, CLASS, name);
        // SAFETY: the types are these methods' signatures.
        let reader = unsafe {
            SignatureReader {
                describe_method: std::mem::transmute::<*const c_void, DescribeMethodHandle>(entry(
                    "DescribeMethod",
                )?),
                describe_struct: std::mem::transmute::<*const c_void, DescribeHandle>(entry(
                    "DescribeStruct",
                )?),
            }
        };
        Ok(self.signature_reader.get_or_init(|| reader))
    }

    pub(crate) fn describe_method_of_code(&self, code: usize) -> Result<DescribedMethod> {
        let method = method_of_code(self, code).or_else(|error| {
            // An entry point, which is a stub in front of the code.
            // SAFETY: the reads are checked.
            match unsafe { crate::jit::resolve_jit_body(code) } {
                Ok(body) if body != code => method_of_code(self, body),
                Ok(_) | Err(_) => Err(error),
            }
        })?;
        // SAFETY: the handle of a method with code.
        unsafe { self.describe_method(method, 0) }?.ok_or_else(|| {
            Error::Other(format!(
                "the runtime can't describe the method with code at {code:#x}: it is one of a generic type, or was generated at run time"
            ))
        })
    }

    /// The method with the handle `method`. One of a generic type is only
    /// described with `declaring_type`, that type's handle (or 0): `None`
    /// when the runtime can't describe the method.
    ///
    /// # Safety
    /// The handles are ones the runtime gave, of a method and its type.
    pub(crate) unsafe fn describe_method(
        &self,
        method: usize,
        declaring_type: usize,
    ) -> Result<Option<DescribedMethod>> {
        // SAFETY: the caller's contract.
        let text = unsafe { (self.signature_reader()?.describe_method)(method, declaring_type) };
        if text.is_null() {
            return Ok(None);
        }
        let text = read_cotask_utf16(text);
        let mut lines = text.split('\n');
        let is_static = next(&mut lines)? == "static";
        if next(&mut lines)? == "generic" {
            return Err(Error::Other(
                "a generic method's compiled code can take a hidden argument for its type arguments".into(),
            ));
        }
        let is_of_a_struct = next(&mut lines)? == "struct";
        if next(&mut lines)? == "generic" && (is_static || is_of_a_struct) {
            return Err(Error::Other(
                "a static or struct method of a generic type can take a hidden argument for the type arguments".into(),
            ));
        }
        let returns = parse_type(&mut lines)?;
        let returned_ref = (next(&mut lines)? == "ref")
            .then(|| parse_type(&mut lines))
            .transpose()?;
        let mut parameters = Vec::new();
        while lines.clone().next().is_some() {
            parameters.push(parse_type(&mut lines)?);
        }
        Ok(Some(DescribedMethod {
            is_static,
            is_of_a_struct,
            parameters,
            returns,
            returned_ref,
            first_object_before_hidden_return: false,
        }))
    }

    pub(super) fn describe_struct(&self, structure: StructHandle) -> Result<DescribedStruct> {
        // SAFETY: a type's handle, from a description.
        let text = unsafe { (self.signature_reader()?.describe_struct)(structure.0) };
        if text.is_null() {
            return Err(Error::Other(
                "the runtime can't describe a struct in the signature".into(),
            ));
        }
        let text = read_cotask_utf16(text);
        let mut lines = text.split('\n');
        let namespace = next(&mut lines)?;
        let name = next(&mut lines)?;
        let name = if namespace.is_empty() {
            name.to_owned()
        } else {
            format!("{namespace}.{name}")
        };
        let declared = match next(&mut lines)? {
            "sequential" => LayoutKind::Sequential,
            "explicit" => LayoutKind::Explicit,
            _ => LayoutKind::Auto,
        };
        let size = match parse_handle(next(&mut lines)?)? {
            // SAFETY (both): the type's handle and that of an array of it.
            0 => StructSize::RoundedUpTo8(unsafe { rounded_struct_size(structure.0) }),
            array => StructSize::Exactly(unsafe { array_element_size(array) }),
        };
        let mut fields = Vec::new();
        while let Some(field) = lines.next() {
            let field = parse_handle(field)?;
            // SAFETY: a field's handle, which is its descriptor.
            let descriptor = unsafe { FieldDescriptor::read(field as *const c_void) };
            let offset = descriptor.offset_in_fields().ok_or_else(|| {
                Error::Other(format!("the runtime has not placed a field of `{name}`"))
            })?;
            fields.push((offset, parse_type(&mut lines)?));
        }
        Ok(DescribedStruct {
            name,
            declared: Some(declared),
            size,
            fields,
        })
    }
}

/// The size of an array type's elements: the low half of its method table's
/// first word.
///
/// # Safety
/// `array` is the handle of an array type.
unsafe fn array_element_size(array: usize) -> usize {
    usize::from((array as *const u16).read())
}

/// The size of a struct, rounded up to a multiple of 8: that of the boxed
/// struct, the second word of its method table, without what an object has
/// besides its fields (a header and the method table's address).
///
/// # Safety
/// `structure` is the handle of a struct.
unsafe fn rounded_struct_size(structure: usize) -> usize {
    let boxed = (structure as *const u32).add(1).read() as usize;
    boxed.saturating_sub(2 * size_of::<usize>())
}

fn next<'a>(lines: &mut std::str::Split<'a, char>) -> Result<&'a str> {
    lines
        .next()
        .ok_or_else(|| Error::Other("a type's description ends early".into()))
}

fn parse_handle(text: &str) -> Result<usize> {
    text.parse::<isize>()
        .map(|handle| handle as usize)
        .map_err(|_| Error::Other(format!("`{text}` is not a handle")))
}

fn parse_type(lines: &mut std::str::Split<'_, char>) -> Result<DescribedType> {
    let (passed, name, handle) = (next(lines)?, next(lines)?, next(lines)?);
    Ok(match passed {
        "&" => DescribedType::ByRef,
        "*" => DescribedType::Pointer,
        "object" => DescribedType::Object,
        "value" => match name {
            "System.Void" => DescribedType::Void,
            "System.Boolean" => DescribedType::Boolean,
            "System.Byte" => DescribedType::Primitive(NativeType::U8),
            "System.SByte" => DescribedType::Primitive(NativeType::I8),
            "System.Char" | "System.UInt16" => DescribedType::Primitive(NativeType::U16),
            "System.Int16" => DescribedType::Primitive(NativeType::I16),
            "System.Int32" => DescribedType::Primitive(NativeType::I32),
            "System.UInt32" => DescribedType::Primitive(NativeType::U32),
            "System.Int64" => DescribedType::Primitive(NativeType::I64),
            "System.UInt64" => DescribedType::Primitive(NativeType::U64),
            "System.IntPtr" => DescribedType::Primitive(NativeType::isize()),
            "System.UIntPtr" => DescribedType::Primitive(NativeType::usize()),
            "System.Single" => DescribedType::Primitive(NativeType::F32),
            "System.Double" => DescribedType::Primitive(NativeType::F64),
            "System.TypedReference" => DescribedType::NotNative {
                type_name: name.to_owned(),
                reason: "a TypedReference has no native layout".to_owned(),
            },
            _ => DescribedType::Struct(StructHandle(parse_handle(handle)?)),
        },
        _ => {
            return Err(Error::Other(format!(
                "`{passed}` is not a way to pass a type"
            )))
        }
    })
}

/// Builds the helper assembly for .NET `major`.
fn assembly(major: u16) -> Result<Vec<u8>> {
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

        let types = hao::dotnet_class! { &mut module =>
            static class "Hao".DescribedTypes {
                import {
                    SystemType::RuntimeTypeHandle;
                    class SystemType::Type {
                        TypeMethod::GetFullName,
                        TypeMethod::GetIsByRef,
                        TypeMethod::GetIsPointer,
                        TypeMethod::GetIsFunctionPointer,
                        TypeMethod::GetIsValueType,
                        TypeMethod::GetIsEnum,
                        TypeMethod::GetEnumUnderlyingType,
                        TypeMethod::GetTypeHandle,
                    }
                    class List<object> = SystemCollectionsGenericType::List_1 {
                        ListTMethod::Add,
                    }
                    RuntimeTypeHandleMethod::GetValue;
                }

                // How a value of the type is passed.
                fn PassedAs(type_arg: { type_sig.clone() }) -> string = managed {
                    body {
                        let ty: Type = type_arg;
                        if ty.GetIsByRef() { return "&"; }
                        if ty.GetIsPointer() { return "*"; }
                        if ty.GetIsFunctionPointer() { return "*"; }
                        if ty.GetIsValueType() { return "value"; }
                        return "object";
                    },
                };

                // Adds a type's three lines.
                fn Append(lines_arg: { list_sig.clone() }, type_arg: { type_sig.clone() }) -> () = managed {
                    methods { passed_as: static PassedAs.clone() },
                    body {
                        let lines: List<object> = lines_arg;
                        let ty: Type = type_arg;
                        if ty.GetIsEnum() { ty = ty.GetEnumUnderlyingType(); }
                        let passed: string = passed_as(ty);
                        lines.Add(passed);
                        let name: string = ty.GetFullName();
                        lines.Add(name);
                        let handle: RuntimeTypeHandle = ty.GetTypeHandle();
                        let value: nint = handle.GetValue();
                        lines.Add(box value);
                    },
                };
            }
        }?;

        hao::dotnet_class! { &mut module =>
            static class "Hao".SignatureReader {
                import {
                    SystemType::RuntimeMethodHandle;
                    SystemType::RuntimeTypeHandle;
                    SystemType::RuntimeFieldHandle;
                    class SystemType::Type {
                        TypeMethod::GetName,
                        TypeMethod::GetNamespace,
                        TypeMethod::GetFieldsBF,
                        TypeMethod::GetIsByRef,
                        TypeMethod::GetIsByRefLike,
                        TypeMethod::GetIsValueType,
                        TypeMethod::GetIsGenericType,
                        TypeMethod::GetIsLayoutSequential,
                        TypeMethod::GetIsExplicitLayout,
                        TypeMethod::GetElementType,
                        TypeMethod::MakeArrayType,
                        TypeMethod::GetTypeHandle,
                        TypeMethod::GetTypeFromHandle,
                    }
                    class SystemReflectionType::MethodBase {
                        MethodBaseMethod::GetMethodFromHandle,
                        MethodBaseMethod::GetParameters,
                        MethodBaseMethod::GetIsStatic,
                        MethodBaseMethod::GetIsGenericMethod,
                        MemberInfoMethod::GetDeclaringType,
                    }
                    class SystemReflectionType::MethodInfo {
                        MethodInfoMethod::GetReturnType,
                    }
                    class SystemReflectionType::ParameterInfo {
                        ParameterInfoMethod::GetParameterType,
                    }
                    class SystemReflectionType::FieldInfo {
                        FieldInfoMethod::GetFieldType,
                        FieldInfoMethod::GetFieldHandle,
                    }
                    class SystemRuntimeInteropServicesType::Marshal {
                        MarshalMethod::StringToCoTaskMemUni,
                    }
                    class SystemType::String { StringMethod::JoinObjects }
                    class List<object> = SystemCollectionsGenericType::List_1 {
                        ListTMethod::New,
                        ListTMethod::Add,
                        ListTMethod::ToArray,
                    }
                    type_handle_value = RuntimeTypeHandleMethod::GetValue;
                    field_handle_value = RuntimeFieldHandleMethod::GetValue;
                    method_of_type = MethodBaseMethod::GetMethodFromHandleGeneric;
                    method_handle_from = RuntimeMethodHandleMethod::FromIntPtr;
                    type_handle_from = RuntimeTypeHandleMethod::FromIntPtr;
                }

                // `static` or `instance`, `generic` or `plain` for the method,
                // `struct` or `class` and `generic` or `plain` for the type
                // declaring it, the return type, `ref` and what the `ref` returned points to or
                // `value`, and the parameters' types.
                #[unmanaged_callers_only]
                fn DescribeMethod(method_handle: nint, declaring_handle: nint) -> nint = managed {
                    exception: exception.clone(),
                    methods { append: static types.Append.clone() },
                    result: nint = 0,
                    body {
                        let handle: RuntimeMethodHandle = method_handle_from(method_handle);
                        let method: MethodBase = null;
                        if declaring_handle {
                            let declaring_type: RuntimeTypeHandle = type_handle_from(declaring_handle);
                            method = method_of_type(handle, declaring_type);
                        } else {
                            // Throws for a method of a generic type.
                            method = MethodBase.GetMethodFromHandle(handle);
                        }
                        if !method { return; }
                        let lines: List<object> = new List<object>();
                        if method.GetIsStatic() {
                            lines.Add("static");
                        } else {
                            lines.Add("instance");
                        }
                        if method.GetIsGenericMethod() {
                            lines.Add("generic");
                        } else {
                            lines.Add("plain");
                        }
                        let declaring: Type = method.GetDeclaringType();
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
                        // A constructor returns nothing, and has no return type
                        // to ask for.
                        if method is MethodInfo {
                            let with_return: MethodInfo = method as! MethodInfo;
                            let returned: Type = with_return.GetReturnType();
                            append(lines, returned);
                            if returned.GetIsByRef() {
                                lines.Add("ref");
                                let referent: Type = returned.GetElementType();
                                append(lines, referent);
                            } else {
                                lines.Add("value");
                            }
                        } else {
                            lines.Add("value");
                            lines.Add("System.Void");
                            lines.Add("0");
                            lines.Add("value");
                        }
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

                // The namespace, the name, `sequential`, `explicit` or `auto`,
                // the handle of an array of the
                // struct (0 for a `ref struct`, which there are none of), and
                // each instance field's handle and type.
                #[unmanaged_callers_only]
                fn DescribeStruct(struct_handle: nint) -> nint = managed {
                    exception: exception.clone(),
                    methods { append: static types.Append.clone() },
                    result: nint = 0,
                    body {
                        let handle: RuntimeTypeHandle = type_handle_from(struct_handle);
                        let ty: Type = Type.GetTypeFromHandle(handle);
                        let lines: List<object> = new List<object>();
                        let namespace: string = ty.GetNamespace();
                        lines.Add(namespace);
                        let name: string = ty.GetName();
                        lines.Add(name);
                        if ty.GetIsLayoutSequential() {
                            lines.Add("sequential");
                        } else {
                            if ty.GetIsExplicitLayout() {
                                lines.Add("explicit");
                            } else {
                                lines.Add("auto");
                            }
                        }
                        if ty.GetIsByRefLike() {
                            lines.Add("0");
                        } else {
                            let array: Type = ty.MakeArrayType();
                            let array_handle: RuntimeTypeHandle = array.GetTypeHandle();
                            let array_value: nint = array_handle.type_handle_value();
                            lines.Add(box array_value);
                        }
                        let fields: [FieldInfo] = ty.GetFieldsBF(const FIELD_FLAGS);
                        for field: FieldInfo in fields {
                            let field_handle: RuntimeFieldHandle = field.GetFieldHandle();
                            let field_value: nint = field_handle.field_handle_value();
                            lines.Add(box field_value);
                            let field_type: Type = field.GetFieldType();
                            append(lines, field_type);
                        }
                        let all: [object] = lines.ToArray();
                        let joined: string = String.JoinObjects("\n", all);
                        result = Marshal.StringToCoTaskMemUni(joined);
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
