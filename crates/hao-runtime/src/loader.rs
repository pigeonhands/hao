//! Builds the `Hao.Loader` helper assembly at runtime.
//!
//! The assembly is a small .NET DLL with `[UnmanagedCallersOnly]` methods
//! that give Rust access to reflection, `Assembly.LoadFrom`, and method
//! resolution — including overload-safe lookup by parameter count.
//!
//! The whole class is one `dotnet_class!` whose class-level `import {}` resolves
//! every well-known type/method the method bodies need exactly once; each body is
//! written inline and references those shared names directly. Two bodies that the
//! managed-body DSL can't express — the `calli` invokers and the `foreach`
//! materializer — stay hand-built `Emitter` closures.

use hao::prelude::well_known::{
    AppDomainMethod, ArrayListMethod, AssemblyMethod, AssemblyNameMethod, BindingFlags,
    ExceptionMethod, GcMethod, IEnumerableMethod, IEnumeratorMethod, MarshalMethod,
    MemberInfoMethod, MethodBaseMethod, ParameterInfoMethod, RuntimeHelpersMethod,
    RuntimeMethodHandleMethod, StringExtMethod, StringMethod, SystemCollectionsType,
    SystemReflectionType, SystemType, TypeExtMethod, TypeMethod,
};
use hao::prelude::*;

use crate::error::{Error, Result};

const LOADER: &str = "Hao.Loader";

const BINDING_FLAGS: i32 = BindingFlags::INSTANCE
    .union(BindingFlags::STATIC)
    .union(BindingFlags::PUBLIC)
    .union(BindingFlags::NON_PUBLIC)
    .bits();

// ---------------------------------------------------------------------------
// Hand-built method bodies (not expressible in `managed_body!`)
// ---------------------------------------------------------------------------

/// `long Invoke(IntPtr methodPtr, long a0..a5)` — a `calli` to the JIT'd method
/// with `SuppressGCTransition`, so the cooperative-mode thread stays pinned.
fn invoke_body(imports: &ChainImports) -> hao::dotnet::il::MethodBody {
    Emitter::build(|e| {
        for i in 1..=6u16 {
            e.ldarg(i);
        }
        e.ldarg(0);
        e.calli(MethodSig::unmanaged_suppress_gc(
            TypeSig::INT64,
            vec![TypeSig::INT64; 6],
            &imports.callconv_cdecl,
            &imports.callconv_suppress_gc,
        ));
        e.ret();
    })
}

/// `double InvokeFloat(IntPtr methodPtr, long a0..a5)` — as `Invoke`, returns `double`.
fn invoke_float_body(imports: &ChainImports) -> hao::dotnet::il::MethodBody {
    Emitter::build(|e| {
        for i in 1..=6u16 {
            e.ldarg(i);
        }
        e.ldarg(0);
        e.calli(MethodSig::unmanaged_suppress_gc(
            TypeSig::FLOAT64,
            vec![TypeSig::INT64; 6],
            &imports.callconv_cdecl,
            &imports.callconv_suppress_gc,
        ));
        e.ret();
    })
}

/// The type/method handles the hand-built `Enumerate` body needs (its `foreach`
/// is a loop the managed-body `for` — array-index only — can't express).
struct EnumImports {
    exception: TypeDefOrRef,
    arraylist_type: TypeDefOrRef,
    ienumerator_type: TypeDefOrRef,
    arraylist_ctor: MemberToken,
    arraylist_add: MemberToken,
    arraylist_to_array: MemberToken,
    get_enumerator: MemberToken,
    move_next: MemberToken,
    get_current: MemberToken,
}

impl EnumImports {
    fn resolve(module: &mut Module) -> hao::error::Result<Self> {
        Ok(Self {
            exception: module.corlib_type(SystemType::Exception)?,
            arraylist_type: module.corlib_type(SystemCollectionsType::ArrayList)?,
            ienumerator_type: module.corlib_type(SystemCollectionsType::IEnumerator)?,
            arraylist_ctor: module
                .import_well_known_method(WellKnownMethod::ArrayList(ArrayListMethod::New))?,
            arraylist_add: module
                .import_well_known_method(WellKnownMethod::ArrayList(ArrayListMethod::Add))?,
            arraylist_to_array: module
                .import_well_known_method(WellKnownMethod::ArrayList(ArrayListMethod::ToArray))?,
            get_enumerator: module.import_well_known_method(WellKnownMethod::IEnumerable(
                IEnumerableMethod::GetEnumerator,
            ))?,
            move_next: module.import_well_known_method(WellKnownMethod::IEnumerator(
                IEnumeratorMethod::MoveNext,
            ))?,
            get_current: module.import_well_known_method(WellKnownMethod::IEnumerator(
                IEnumeratorMethod::GetCurrent,
            ))?,
        })
    }
}

/// `object[] Enumerate(object enumerable)` — materializes any `IEnumerable` into
/// a plain `object[]` (compiler-generated iterators / LINQ chains have no layout
/// native code can read):
///
/// ```csharp
/// try { var list = new ArrayList();
///       foreach (var x in (IEnumerable)enumerable) list.Add(x);
///       return list.ToArray(); }
/// catch (Exception) { return null; }
/// ```
///
/// Deliberately NOT `[UnmanagedCallersOnly]`: it stays callable from a
/// cooperative-mode (game) thread via its JIT entry.
fn enumerate_body(t: &EnumImports) -> hao::dotnet::il::MethodBody {
    use hao::dotnet::signature::TypeSig;
    Emitter::build(|e| {
        let list = e.declare_local(TypeSig::class(t.arraylist_type.clone()));
        let en = e.declare_local(TypeSig::class(t.ienumerator_type.clone()));
        let result = e.declare_local(TypeSig::sz_array(TypeSig::OBJECT));
        e.try_catch(
            t.exception.clone(),
            |e| {
                e.newobj(&t.arraylist_ctor).stloc(list);
                e.ldarg(0).callvirt(&t.get_enumerator).stloc(en);
                e.while_loop(
                    |e| {
                        e.ldloc(en).callvirt(&t.move_next);
                    },
                    |e| {
                        e.ldloc(list)
                            .ldloc(en)
                            .callvirt(&t.get_current)
                            .callvirt(&t.arraylist_add)
                            .pop(); // ArrayList.Add returns the insert index
                    },
                );
                e.ldloc(list).callvirt(&t.arraylist_to_array).stloc(result);
            },
            |e| {
                e.pop(); // discard the exception; result stays null
            },
        );
        e.ldloc(result).ret();
    })
}

// ---------------------------------------------------------------------------
// Assembly builder
// ---------------------------------------------------------------------------

/// Builds the `Hao.Loader` assembly with `[UnmanagedCallersOnly]` helpers:
///
/// - `int LoadFrom(IntPtr path)` — `Assembly.LoadFrom`, HResult on failure.
/// - `IntPtr GetMethod(IntPtr fullName, IntPtr name)` — resolve via
///   `Type.GetType`, JIT-compile, return native pointer (0 on failure).
/// - `IntPtr GetMethodFromLoaded(IntPtr typeName, IntPtr methodName,
///   IntPtr asmName)` — like `GetMethod` but iterates loaded assemblies.
/// - `IntPtr FindMethodFromLoaded(IntPtr typeName, IntPtr methodName,
///   IntPtr asmName, int paramCount, IntPtr firstParam)` — overload-safe:
///   matches by name, parameter count and (if given) first parameter type
///   via `GetMethods()`, skipping generic method definitions.
/// - `IntPtr GetTypeNames(IntPtr asmName)` / `GetMethodNames(..)` — CoTaskMem
///   UTF-16 `\n`-separated names from a loaded assembly.
pub fn loader_assembly(major: u16) -> Result<Vec<u8>> {
    let build = || -> hao::error::Result<Vec<u8>> {
        let mut module = Module::new(
            LOADER,
            ModuleKind::Dll,
            TargetRuntime::NetCoreImplementation(major),
        );

        // Resolved outside the macro: the `calli` modifier types (hand-built
        // invokers), the catch type (every try/catch body), and the handles the
        // hand-built `Enumerate` needs.
        let imports = ChainImports::resolve(&mut module)?;
        let exception = module.corlib_type(SystemType::Exception)?;
        let enum_imports = EnumImports::resolve(&mut module)?;

        // ── Assemble the Hao.Loader class ─────────────────────────────────
        hao::dotnet_class! { &mut module =>
            static class "Hao".Loader {
                // Every well-known type/method the bodies below call, imported
                // once and shared by all of them.
                import {
                    type Type = SystemType::Type;
                    type MethodInfo = SystemReflectionType::MethodInfo;
                    type MethodHandle: valuetype = SystemType::RuntimeMethodHandle;
                    type Assembly = SystemReflectionType::Assembly;
                    type AssemblyName = SystemReflectionType::AssemblyName;
                    type AppDomain = SystemType::AppDomain;
                    type ParameterInfo = SystemReflectionType::ParameterInfo;

                    static   to_string = MarshalMethod::PtrToStringAuto;
                    virtual  hresult = ExceptionMethod::GetHResult;
                    static   load_from = AssemblyMethod::LoadFrom;
                    static   get_type = TypeExtMethod::GetTypeStatic;
                    virtual  get_method = TypeExtMethod::GetMethodBF;
                    virtual  method_handle = MethodBaseMethod::GetMethodHandle;
                    static   prepare = RuntimeHelpersMethod::PrepareMethod;
                    instance function_pointer = RuntimeMethodHandleMethod::GetFunctionPointer;
                    static   get_current_domain = AppDomainMethod::GetCurrentDomain;
                    virtual  get_assemblies = AppDomainMethod::GetAssemblies;
                    virtual  get_asm_name = AssemblyMethod::GetName;
                    virtual  get_name_prop = AssemblyNameMethod::GetName;
                    virtual  asm_get_type = AssemblyMethod::GetTypeStr;
                    static   string_equals = StringExtMethod::OpEquality;
                    virtual  get_methods = TypeExtMethod::GetMethodsBF;
                    virtual  get_member_name = MemberInfoMethod::GetName;
                    virtual  get_parameters = MethodBaseMethod::GetParameters;
                    virtual  is_generic_definition = MethodBaseMethod::GetIsGenericMethodDefinition;
                    virtual  parameter_type = ParameterInfoMethod::GetParameterType;
                    virtual  type_full_name = TypeMethod::GetFullName;
                    virtual  asm_get_types = AssemblyMethod::GetTypes;
                    static   string_concat = StringMethod::Concat2;
                    static   marshal_to_cotask = MarshalMethod::StringToCoTaskMemUni;
                    virtual  get_length = StringMethod::GetLength;
                    static   try_start = GcMethod::TryStartNoGCRegion;
                    static   end_no_gc = GcMethod::EndNoGCRegion;
                }

                // `try { Assembly.LoadFrom(PtrToStringAuto(path)); 0 }
                //  catch (Exception e) { e.HResult }`
                #[unmanaged_callers_only]
                fn LoadFrom(path: nint) -> i32 = managed {
                    exception: exception.clone(),
                    result: i32 = 0,
                    body {
                        let path_str: string = to_string(path);
                        _ = load_from(path_str);
                    },
                    catch |e, r| {
                        hresult.emit_call(e); // the exception object is the receiver
                        r.store(e);
                    },
                };

                // `Type.GetType(full).GetMethod(name, flags)` → PrepareMethod +
                // GetFunctionPointer. 0 on any exception.
                #[unmanaged_callers_only]
                fn GetMethod(full_name: nint, name: nint) -> nint = managed {
                    exception: exception.clone(),
                    result: nint = 0,
                    body {
                        let type_str: string = to_string(full_name);
                        let found: Type = get_type(type_str);
                        let name_str: string = to_string(name);
                        let method: MethodInfo = found.get_method(name_str, const BINDING_FLAGS);
                        let handle: MethodHandle = method.method_handle();
                        prepare(handle);
                        result = handle.function_pointer();
                    },
                };

                // Iterates `AppDomain.CurrentDomain.GetAssemblies()`, matches by
                // name, then `Type.GetMethod`. 0 on failure.
                #[unmanaged_callers_only]
                fn GetMethodFromLoaded(type_name_ptr: nint, method_name_ptr: nint, asm_name_ptr: nint) -> nint = managed {
                    exception: exception.clone(),
                    types {
                        Assemblies: array(Assembly),
                    },
                    result: nint = 0,
                    body {
                        let type_name: string = to_string(type_name_ptr);
                        let method_name: string = to_string(method_name_ptr);
                        let asm_name: string = to_string(asm_name_ptr);
                        let domain: AppDomain = get_current_domain();
                        let assemblies: Assemblies = domain.get_assemblies();
                        for current: Assembly in assemblies {
                            let an: AssemblyName = current.get_asm_name();
                            let current_name: string = an.get_name_prop();
                            if string_equals(current_name, asm_name) {
                                let found: Type = current.asm_get_type(type_name);
                                if found {
                                    let method: MethodInfo = found.get_method(method_name, const BINDING_FLAGS);
                                    if method {
                                        let handle: MethodHandle = method.method_handle();
                                        prepare(handle);
                                        result = handle.function_pointer();
                                        return;
                                    }
                                }
                            }
                        }
                    },
                };

                // Like `GetMethodFromLoaded` but `GetMethods()` + name/param-count
                // (and optional first-parameter-type) filter, so overloads resolve
                // correctly. Generic method definitions are skipped.
                #[unmanaged_callers_only]
                fn FindMethodFromLoaded(type_name_ptr: nint, method_name_ptr: nint, asm_name_ptr: nint, param_count: i32, first_param_ptr: nint) -> nint = managed {
                    exception: exception.clone(),
                    types {
                        Assemblies: array(Assembly),
                        Methods: array(MethodInfo),
                        Parameters: array(ParameterInfo),
                    },
                    result: nint = 0,
                    body {
                        let type_name: string = to_string(type_name_ptr);
                        let method_name: string = to_string(method_name_ptr);
                        let asm_name: string = to_string(asm_name_ptr);
                        // Null when `firstParam` is 0: any first parameter matches.
                        let first_param: string = to_string(first_param_ptr);
                        let domain: AppDomain = get_current_domain();
                        let assemblies: Assemblies = domain.get_assemblies();
                        for current: Assembly in assemblies {
                            let an: AssemblyName = current.get_asm_name();
                            let current_name: string = an.get_name_prop();
                            if string_equals(current_name, asm_name) {
                                let found: Type = current.asm_get_type(type_name);
                                if found {
                                    let methods: Methods = found.get_methods(const BINDING_FLAGS);
                                    for candidate: MethodInfo in methods {
                                        let candidate_name: string = candidate.get_member_name();
                                        if string_equals(candidate_name, method_name) {
                                            if candidate.is_generic_definition() {
                                            } else {
                                                let parameters: Parameters = candidate.get_parameters();
                                                let arity: i32 = len(parameters);
                                                if arity == param_count {
                                                    // first_ok = first_param == null
                                                    //   || (arity > 0 && parameters[0].ParameterType.FullName == first_param)
                                                    let first_ok: i32 = len(parameters);
                                                    raw |e| {
                                                        first_param.load(e);
                                                        e.if_else(
                                                            |e| {
                                                                arity.load(e);
                                                                e.if_else(
                                                                    |e| {
                                                                        parameters.load(e);
                                                                        e.ldc_i4(0);
                                                                        e.op(hao::dotnet::il::OpCode::Ldelem_Ref);
                                                                        parameter_type.emit_call(e);
                                                                        type_full_name.emit_call(e);
                                                                        first_param.load(e);
                                                                        string_equals.emit_call(e);
                                                                        first_ok.store(e);
                                                                    },
                                                                    |e| {
                                                                        e.ldc_i4(0);
                                                                        first_ok.store(e);
                                                                    },
                                                                );
                                                            },
                                                            |e| {
                                                                e.ldc_i4(1);
                                                                first_ok.store(e);
                                                            },
                                                        );
                                                    }
                                                    if first_ok {
                                                        let handle: MethodHandle = candidate.method_handle();
                                                        prepare(handle);
                                                        result = handle.function_pointer();
                                                        return;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    },
                };

                // `\n`-separated type full names from a loaded assembly, as a
                // CoTaskMem UTF-16 string. 0 on failure / no types.
                #[unmanaged_callers_only]
                fn GetTypeNames(asm_name_ptr: nint) -> nint = managed {
                    exception: exception.clone(),
                    types {
                        Assemblies: array(Assembly),
                        Types: array(Type),
                    },
                    result: nint = 0,
                    body {
                        let asm_name: string = to_string(asm_name_ptr);
                        let acc: string = str "";
                        let domain: AppDomain = get_current_domain();
                        let assemblies: Assemblies = domain.get_assemblies();
                        for current: Assembly in assemblies {
                            let an: AssemblyName = current.get_asm_name();
                            let current_name: string = an.get_name_prop();
                            if string_equals(current_name, asm_name) {
                                let types: Types = current.asm_get_types();
                                for ty: Type in types {
                                    let name: string = ty.type_full_name();
                                    if name {
                                        if acc.get_length() {
                                            acc = string_concat(acc, str "\n");
                                        }
                                        acc = string_concat(acc, name);
                                    }
                                }
                                if acc.get_length() {
                                    result = marshal_to_cotask(acc);
                                }
                                return;
                            }
                        }
                    },
                };

                // `\n`-separated method names of a type in a loaded assembly, as a
                // CoTaskMem UTF-16 string. 0 on failure.
                #[unmanaged_callers_only]
                fn GetMethodNames(type_name_ptr: nint, asm_name_ptr: nint) -> nint = managed {
                    exception: exception.clone(),
                    types {
                        Assemblies: array(Assembly),
                        Methods: array(MethodInfo),
                    },
                    result: nint = 0,
                    body {
                        let type_name: string = to_string(type_name_ptr);
                        let asm_name: string = to_string(asm_name_ptr);
                        let acc: string = str "";
                        let domain: AppDomain = get_current_domain();
                        let assemblies: Assemblies = domain.get_assemblies();
                        for current: Assembly in assemblies {
                            let an: AssemblyName = current.get_asm_name();
                            let current_name: string = an.get_name_prop();
                            if string_equals(current_name, asm_name) {
                                let found: Type = current.asm_get_type(type_name);
                                if found {
                                    let methods: Methods = found.get_methods(const BINDING_FLAGS);
                                    for candidate: MethodInfo in methods {
                                        let name: string = candidate.get_member_name();
                                        if acc.get_length() {
                                            acc = string_concat(acc, str "\n");
                                        }
                                        acc = string_concat(acc, name);
                                    }
                                    if acc.get_length() {
                                        result = marshal_to_cotask(acc);
                                    }
                                    return;
                                }
                            }
                        }
                    },
                };

                // `GC.TryStartNoGCRegion(budget)` in a try/catch; 1 on success, 0
                // on failure (the result store converts the bool to 1/0).
                #[unmanaged_callers_only]
                fn SuppressGC(budget: i64) -> i64 = managed {
                    exception: exception.clone(),
                    result: i64 = 0,
                    body {
                        result = try_start(budget);
                    },
                };

                // `GC.EndNoGCRegion()` in a try/catch; ignores the
                // `InvalidOperationException` when no region is active.
                #[unmanaged_callers_only]
                fn ResumeGC() -> () = managed {
                    exception: exception.clone(),
                    body {
                        end_no_gc();
                    },
                };

                #[unmanaged_callers_only]
                fn Invoke(method_ptr: nint, a0: i64, a1: i64, a2: i64, a3: i64, a4: i64, a5: i64) -> i64 =
                    invoke_body(&imports);
                #[unmanaged_callers_only]
                fn InvokeFloat(method_ptr: nint, a0: i64, a1: i64, a2: i64, a3: i64, a4: i64, a5: i64) -> f64 =
                    invoke_float_body(&imports);
                // NOT unmanaged_callers_only: called from a cooperative-mode
                // thread via its JIT entry, so it must not carry the UCO prolog.
                fn Enumerate(enumerable: object) -> [object] =
                    enumerate_body(&enum_imports);
            }
        }?;
        module.write()
    };
    build().map_err(|e| Error::Other(format!("could not build the loader assembly: {}", e)))
}

#[cfg(test)]
mod tests {
    use super::loader_assembly;

    // The loader (including the hand-emitted `Enumerate` IL body) builds to a
    // valid PE image for every supported target runtime. Catches malformed IL
    // or bad member tokens at test time, without a live CLR.
    #[test]
    fn loader_assembly_builds() {
        for major in [8u16, 9, 10] {
            let bytes = loader_assembly(major)
                .unwrap_or_else(|e| panic!(".NET {major}: loader build failed: {e}"));
            assert!(bytes.len() > 512, ".NET {major}: suspiciously small image");
            assert_eq!(&bytes[..2], b"MZ", ".NET {major}: not a PE image");
        }
    }
}
