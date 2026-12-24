//! Builds the `Hao.Loader` helper assembly at runtime.
//!
//! The assembly is a small .NET DLL with `[UnmanagedCallersOnly]` methods
//! that give Rust access to reflection, `Assembly.LoadFrom`, and method
//! resolution — including overload-safe lookup by parameter count.
//!
//! The whole class is one `dotnet_class!` whose class-level `import {}` resolves
//! every well-known type/method the method bodies need exactly once; each body is
//! written inline and references those shared names directly. The `Invoke*`
//! helpers, one per call shape around a managed `calli`, are hand-built
//! `Emitter` bodies added to the class afterwards.
//!
//! [`handle_call_helper`] builds further assemblies with the same kind of
//! helper, one per shape of call with handles among its arguments.

use hao::prelude::well_known::{
    AppDomainMethod, AssemblyMethod, AssemblyNameMethod, BindingFlags, ExceptionMethod,
    FieldInfoMethod, GcMethod, IEnumerableMethod, IEnumeratorMethod, InterlockedMethod,
    ListTMethod, MarshalMethod, MemberInfoMethod, MethodBaseMethod, ObjectMethod,
    ParameterInfoMethod, RuntimeFieldHandleMethod, RuntimeHelpersMethod, RuntimeMethodHandleMethod,
    StringMethod, SystemCollectionsGenericType, SystemCollectionsType, SystemReflectionType,
    SystemRuntimeInteropServicesType, SystemType, TypeMethod,
};
use hao::prelude::*;

use crate::error::{Error, Result};

pub(crate) mod handle_call_helper;
pub(crate) mod object_helpers;
pub(crate) mod pin_helpers;
pub(crate) mod rethrow_helper;

const LOADER: &str = "Hao.Loader";

/// `StringComparison.Ordinal`.
const ORDINAL: i32 = 4;

const BINDING_FLAGS: i32 = BindingFlags::INSTANCE
    .union(BindingFlags::STATIC)
    .union(BindingFlags::PUBLIC)
    .union(BindingFlags::NON_PUBLIC)
    .bits();

// ---------------------------------------------------------------------------
// Invoke helpers: one `[UnmanagedCallersOnly]` entry per call shape
// ---------------------------------------------------------------------------

/// How one argument of an invoked managed method reaches its `calli`.
pub(crate) enum CallArg {
    /// A helper parameter passed through unchanged (integer, pointer or float).
    Value(TypeSig),
    /// A helper `T*` parameter whose value type is loaded (`ldobj`) and passed
    /// by value, so the JIT places it the way the managed ABI wants.
    Struct(TypeDefOrRef),
    /// A helper `nint` parameter holding a `GCHandle`, whose target object is
    /// passed.
    HandleTarget,
}

/// Where an `Invoke*` helper finds the arguments it passes on.
pub(crate) enum ArgumentSource {
    /// Each argument is a parameter of the helper, after `target`.
    Parameters,
    /// The helper takes one pointer to an array of 8-byte slots, one slot per
    /// argument: `int Name(nint target, nint slots, <result>* result, char**
    /// thrown)`. A slot holds the integer, the float's bits in its low bytes,
    /// the `GCHandle`, or the pointer to the struct.
    SlotArray,
}

/// What the invoked method returns, written through the helper's last
/// parameter (a pointer to it).
pub(crate) enum CallResult {
    /// Nothing is written (a `void` method).
    Nothing,
    /// A primitive, stored with the matching `stind`.
    Value(TypeSig),
    /// A value type, stored with `stobj`.
    Struct(TypeDefOrRef),
    /// An object, stored as a new `GCHandle` to it (0 for `null`), so the
    /// caller holds something the GC keeps up to date.
    Handle,
    /// A string, stored as a CoTaskMem UTF-16 copy of it (0 for `null`).
    String,
}

/// One `Invoke*` helper:
/// `int Name(nint target, <args>, <result>* result, char** thrown)`.
///
/// The helper enters managed code the supported way (it is
/// `[UnmanagedCallersOnly]`, so a thread in preemptive mode switches to
/// cooperative mode and an unknown thread is attached), then calls `target` with
/// a plain managed `calli` inside `try`/`catch`. It returns 0, or the caught
/// exception's `HResult` after writing a CoTaskMem UTF-16 description of the
/// exception (its type's full name, a newline, its message) to `*thrown`.
/// `*thrown` is left alone when describing the exception itself throws.
///
/// With [`keeps_exception`](Self::keeps_exception) the helper takes one more
/// parameter after `thrown`, `nint* exception`: where it is not null, the
/// helper writes a new `GCHandle` to the caught exception there before
/// describing it.
pub(crate) struct InvokeHelper {
    pub(crate) name: String,
    /// The `calli` is an instance call: the first argument is `this`. This puts
    /// a hidden return buffer after `this`, where an instance method expects it.
    pub(crate) instance: bool,
    pub(crate) args: Vec<CallArg>,
    pub(crate) argument_source: ArgumentSource,
    pub(crate) result: CallResult,
    /// Also emitted as `Coop<name>`: the same body without the
    /// `[UnmanagedCallersOnly]` prolog, for a thread already in cooperative
    /// mode, which calls its JIT entry directly.
    pub(crate) cooperative_twin: bool,
    /// The helper has the trailing `nint* exception` parameter.
    pub(crate) keeps_exception: bool,
}

impl InvokeHelper {
    fn param_type(arg: &CallArg) -> TypeSig {
        match arg {
            CallArg::Value(ty) => ty.clone(),
            CallArg::Struct(ty) => TypeSig::Ptr(Box::new(TypeSig::ValueType(ty.clone()))),
            CallArg::HandleTarget => TypeSig::NATIVE_INT,
        }
    }

    fn call_type(arg: &CallArg) -> TypeSig {
        match arg {
            CallArg::Value(ty) => ty.clone(),
            CallArg::Struct(ty) => TypeSig::ValueType(ty.clone()),
            CallArg::HandleTarget => TypeSig::OBJECT,
        }
    }

    /// The helper's own signature.
    pub(crate) fn signature(&self) -> MethodSig {
        let mut params = vec![TypeSig::NATIVE_INT];
        match self.argument_source {
            ArgumentSource::Parameters => params.extend(self.args.iter().map(Self::param_type)),
            ArgumentSource::SlotArray => params.push(TypeSig::NATIVE_INT),
        }
        match &self.result {
            CallResult::Nothing => {}
            CallResult::Value(ty) => params.push(TypeSig::Ptr(Box::new(ty.clone()))),
            CallResult::Struct(ty) => {
                params.push(TypeSig::Ptr(Box::new(TypeSig::ValueType(ty.clone()))))
            }
            CallResult::Handle | CallResult::String => {
                params.push(TypeSig::Ptr(Box::new(TypeSig::NATIVE_INT)))
            }
        }
        params.push(TypeSig::NATIVE_INT);
        if self.keeps_exception {
            params.push(TypeSig::NATIVE_INT);
        }
        MethodSig::new_static(TypeSig::INT32, params)
    }

    /// The managed signature `target` is called with.
    fn call_signature(&self) -> MethodSig {
        let ret = match &self.result {
            CallResult::Nothing => TypeSig::VOID,
            CallResult::Value(ty) => ty.clone(),
            CallResult::Struct(ty) => TypeSig::ValueType(ty.clone()),
            CallResult::Handle => TypeSig::OBJECT,
            CallResult::String => TypeSig::STRING,
        };
        let params = self.args.iter().skip(self.instance as usize);
        let params = params.map(Self::call_type).collect();
        if self.instance {
            MethodSig::new_instance(ret, params)
        } else {
            MethodSig::new_static(ret, params)
        }
    }

    /// How many of the helper's parameters carry the arguments.
    fn argument_parameters(&self) -> u16 {
        match self.argument_source {
            ArgumentSource::Parameters => self.args.len() as u16,
            ArgumentSource::SlotArray => 1,
        }
    }

    /// Pushes argument `index` as the helper received it: the parameter, or
    /// the slot's value read as the type [`param_type`](Self::param_type)
    /// gives the argument.
    fn load_argument(&self, e: &mut Emitter, index: usize) {
        match self.argument_source {
            ArgumentSource::Parameters => {
                e.ldarg(index as u16 + 1);
            }
            ArgumentSource::SlotArray => {
                e.ldarg(1);
                if index > 0 {
                    e.ldc_i4(index as i32 * 8).op(OpCode::Add);
                }
                e.op(match &self.args[index] {
                    CallArg::Value(ty) if *ty == TypeSig::FLOAT32 => OpCode::Ldind_R4,
                    CallArg::Value(ty) if *ty == TypeSig::FLOAT64 => OpCode::Ldind_R8,
                    CallArg::Value(_) => OpCode::Ldind_I8,
                    CallArg::Struct(_) | CallArg::HandleTarget => OpCode::Ldind_I,
                });
            }
        }
    }

    pub(crate) fn body(&self, thrown: &HelperImports) -> hao::dotnet::il::MethodBody {
        let result_arg = self.argument_parameters() + 1;
        let has_result = !matches!(self.result, CallResult::Nothing);
        let thrown_arg = result_arg + has_result as u16;
        let exception_arg = thrown_arg + 1;
        let exception = &thrown.exception;
        Emitter::build(|e| {
            let code = e.declare_local(TypeSig::INT32);
            let caught = e.declare_local(TypeSig::Class(exception.clone()));
            let handle = e.declare_local(thrown.gchandle.clone());
            let returned = e.declare_local(TypeSig::OBJECT);
            e.try_catch(
                exception.clone(),
                |e| {
                    if !matches!(self.result, CallResult::Nothing) {
                        e.ldarg(result_arg);
                    }
                    for (index, arg) in self.args.iter().enumerate() {
                        self.load_argument(e, index);
                        match arg {
                            CallArg::Value(_) => {}
                            CallArg::Struct(ty) => {
                                e.ldobj(ty.clone());
                            }
                            // The handle's target, or `null` for no handle.
                            CallArg::HandleTarget => {
                                e.if_else(
                                    |e| {
                                        self.load_argument(e, index);
                                        e.call(thrown.handle_from_int_ptr.clone())
                                            .stloc(handle)
                                            .ldloca(handle)
                                            .call(thrown.handle_target.clone());
                                    },
                                    |e| {
                                        e.ldnull();
                                    },
                                );
                            }
                        }
                    }
                    e.ldarg(0);
                    e.calli(self.call_signature());
                    match &self.result {
                        CallResult::Nothing => {}
                        CallResult::Value(ty) => {
                            e.op(match ty {
                                ty if *ty == TypeSig::FLOAT32 => OpCode::Stind_R4,
                                ty if *ty == TypeSig::FLOAT64 => OpCode::Stind_R8,
                                _ => OpCode::Stind_I8,
                            });
                        }
                        CallResult::Struct(ty) => {
                            e.stobj(ty.clone());
                        }
                        CallResult::Handle => {
                            e.stloc(returned).ldloc(returned).if_else(
                                |e| {
                                    e.ldloc(returned)
                                        .call(thrown.handle_alloc.clone())
                                        .call(thrown.handle_to_int_ptr.clone());
                                },
                                |e| {
                                    e.ldc_i4(0).op(OpCode::Conv_I);
                                },
                            );
                            e.op(OpCode::Stind_I);
                        }
                        CallResult::String => {
                            e.call(thrown.to_cotask.clone()).op(OpCode::Stind_I);
                        }
                    }
                },
                |e| {
                    e.stloc(caught);
                    e.ldloc(caught).callvirt(thrown.hresult.clone()).stloc(code);
                    let exception = self.keeps_exception.then_some(exception_arg);
                    thrown.keep_and_describe(e, caught, exception, thrown_arg);
                },
            );
            e.ldloc(code).ret();
        })
    }
}

/// What the `Invoke*` helpers call: to describe a caught exception, and to
/// turn objects into `GCHandle`s and back.
pub(crate) struct HelperImports {
    pub(crate) exception: TypeDefOrRef,
    hresult: MemberToken,
    get_type: MemberToken,
    full_name: MemberToken,
    message: MemberToken,
    concat: MemberToken,
    to_cotask: MemberToken,
    pub(crate) gchandle: TypeSig,
    handle_alloc: MemberToken,
    handle_to_int_ptr: MemberToken,
    pub(crate) handle_from_int_ptr: MemberToken,
    pub(crate) handle_target: MemberToken,
    pub(crate) handle_free: MemberToken,
}

impl HelperImports {
    pub(crate) fn import(module: &mut Module) -> hao::error::Result<Self> {
        let gc_handle = SystemRuntimeInteropServicesType::GCHandle;
        let gchandle = TypeSig::ValueType(module.corlib_type(gc_handle)?);
        let nint = TypeSig::NATIVE_INT;
        Ok(Self {
            handle_alloc: module.import_corlib_method(
                gc_handle,
                "Alloc",
                MethodSig::new_static(gchandle.clone(), vec![TypeSig::OBJECT]),
            )?,
            handle_to_int_ptr: module.import_corlib_method(
                gc_handle,
                "ToIntPtr",
                MethodSig::new_static(nint.clone(), vec![gchandle.clone()]),
            )?,
            handle_from_int_ptr: module.import_corlib_method(
                gc_handle,
                "FromIntPtr",
                MethodSig::new_static(gchandle.clone(), vec![nint]),
            )?,
            handle_target: module.import_corlib_method(
                gc_handle,
                "get_Target",
                MethodSig::new_instance(TypeSig::OBJECT, vec![]),
            )?,
            handle_free: module.import_corlib_method(
                gc_handle,
                "Free",
                MethodSig::new_instance(TypeSig::VOID, vec![]),
            )?,
            gchandle,
            exception: module.corlib_type(SystemType::Exception)?,
            hresult: module.import_well_known_method(ExceptionMethod::GetHResult)?,
            get_type: module.import_well_known_method(ObjectMethod::GetType)?,
            full_name: module.import_well_known_method(TypeMethod::GetFullName)?,
            message: module.import_well_known_method(ExceptionMethod::GetMessage)?,
            concat: module.import_well_known_method(StringMethod::Concat3)?,
            to_cotask: module.import_well_known_method(MarshalMethod::StringToCoTaskMemUni)?,
        })
    }

    /// In a `catch`, with the exception in the local `caught`: writes a new
    /// `GCHandle` to it where the argument `exception_arg` points, if there
    /// is one and it is not null, and then its description where the
    /// argument `thrown_arg` points. What either throws is dropped.
    pub(crate) fn keep_and_describe(
        &self,
        e: &mut Emitter,
        caught: u16,
        exception_arg: Option<u16>,
        thrown_arg: u16,
    ) {
        e.try_catch(
            self.exception.clone(),
            |e| {
                if let Some(exception_arg) = exception_arg {
                    e.ldarg(exception_arg).if_then(|e| {
                        e.ldarg(exception_arg)
                            .ldloc(caught)
                            .call(self.handle_alloc.clone())
                            .call(self.handle_to_int_ptr.clone())
                            .op(OpCode::Stind_I);
                    });
                }
                e.ldarg(thrown_arg);
                e.ldloc(caught)
                    .callvirt(self.get_type.clone())
                    .callvirt(self.full_name.clone());
                e.ldstr("\n");
                e.ldloc(caught).callvirt(self.message.clone());
                e.call(self.concat.clone())
                    .call(self.to_cotask.clone())
                    .op(OpCode::Stind_I);
            },
            |e| {
                e.pop();
            },
        );
    }
}

/// Adds what counts assembly loads into a native counter:
///
/// ```csharp
/// public static nint LoadCounter;
///
/// static void OnAssemblyLoad(object sender, AssemblyLoadEventArgs args)
///     => Interlocked.Increment(ref *(long*)LoadCounter);
///
/// [UnmanagedCallersOnly]
/// public static void WatchAssemblyLoads(nint counter) {
///     LoadCounter = counter;
///     AppDomain.CurrentDomain.AssemblyLoad += OnAssemblyLoad;
/// }
/// ```
///
/// The event is raised for every assembly, whichever load context takes it.
fn add_assembly_load_watch(
    module: &mut Module,
    loader: &hao::dotnet::entries::Entry<TypeDef>,
    unmanaged_callers_only: CustomAttributeCtor,
) -> hao::error::Result<()> {
    let handler_type = module.corlib_type("System.AssemblyLoadEventHandler")?;
    let event_args = module.corlib_type("System.AssemblyLoadEventArgs")?;
    let handler_constructor = module.import_corlib_method(
        "System.AssemblyLoadEventHandler",
        ".ctor",
        MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::OBJECT, TypeSig::NATIVE_INT]),
    )?;
    let subscribe = module.import_corlib_method(
        SystemType::AppDomain,
        "add_AssemblyLoad",
        MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::Class(handler_type)]),
    )?;
    let current_domain = module.import_well_known_method(AppDomainMethod::GetCurrentDomain)?;
    let increment = module.import_well_known_method(InterlockedMethod::IncrementI64)?;

    let counter = loader.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "LoadCounter",
        FieldSig::new(TypeSig::NATIVE_INT),
    ));
    let on_load = loader.add_method(
        Method::public_static(
            "OnAssemblyLoad",
            MethodSig::new_static(
                TypeSig::VOID,
                vec![TypeSig::OBJECT, TypeSig::Class(event_args)],
            ),
        )
        .with_body(Emitter::build(|e| {
            e.ldsfld(counter.clone()).call(increment).pop().ret();
        })),
    );
    loader.add_method(
        Method::public_static(
            "WatchAssemblyLoads",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::NATIVE_INT]),
        )
        .with_attribute(unmanaged_callers_only)
        .with_body(Emitter::build(|e| {
            e.ldarg(0)
                .stsfld(counter.clone())
                .call(current_domain)
                .ldnull()
                .ldftn(on_load.clone())
                .newobj(handler_constructor)
                .callvirt(subscribe)
                .ret();
        })),
    );
    Ok(())
}

/// `public struct Hao.<name> { public float F0, F1, …; }`: a value type with
/// `count` float fields, laid out (and so passed) like any managed
/// struct of that many `float`s.
fn float_struct(module: &mut Module, name: &str, count: usize) -> hao::error::Result<TypeDefOrRef> {
    let value_type = module.corlib_type(SystemType::ValueType)?;
    let ty = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed | TypeAttributes::SequentialLayout,
        "Hao",
        name,
        Some(value_type),
    ));
    for index in 0..count {
        ty.add_field(Field::new(
            FieldFlags::Public,
            format!("F{index}"),
            FieldSig::new(TypeSig::FLOAT32),
        ));
    }
    Ok(TypeDefOrRef::TypeDef(ty))
}

/// Every `Invoke*` helper the loader exports. The integer-argument helpers pass
/// six `long` slots; a method taking fewer ignores the rest.
fn invoke_helpers(module: &mut Module) -> hao::error::Result<Vec<InvokeHelper>> {
    let float2 = float_struct(module, "Float2", 2)?;
    let float3 = float_struct(module, "Float3", 3)?;
    let float4 = float_struct(module, "Float4", 4)?;
    let integers = || {
        (0..6)
            .map(|_| CallArg::Value(TypeSig::INT64))
            .collect::<Vec<_>>()
    };
    let this_and = |value: CallArg| vec![CallArg::Value(TypeSig::INT64), value];
    let helper = |name: &str, instance, args, result| InvokeHelper {
        name: name.to_owned(),
        instance,
        args,
        argument_source: ArgumentSource::Parameters,
        result,
        cooperative_twin: false,
        keeps_exception: false,
    };
    let with_twin = |name: &str, args, result| InvokeHelper {
        name: name.to_owned(),
        instance: false,
        args,
        argument_source: ArgumentSource::Parameters,
        result,
        cooperative_twin: true,
        keeps_exception: false,
    };
    let handle_then_integers = || {
        let mut args = integers();
        args[0] = CallArg::HandleTarget;
        args
    };
    let mut helpers = vec![
        with_twin("InvokeI64", integers(), CallResult::Value(TypeSig::INT64)),
        with_twin("InvokeF64", integers(), CallResult::Value(TypeSig::FLOAT64)),
        with_twin("InvokeHandle", integers(), CallResult::Handle),
        with_twin("InvokeString", integers(), CallResult::String),
        with_twin(
            "InvokeOnHandle",
            handle_then_integers(),
            CallResult::Value(TypeSig::INT64),
        ),
        with_twin(
            "InvokeOnHandleReturningHandle",
            handle_then_integers(),
            CallResult::Handle,
        ),
        with_twin(
            "InvokeOnHandleReturningString",
            handle_then_integers(),
            CallResult::String,
        ),
        helper(
            "InvokeF32",
            false,
            integers(),
            CallResult::Value(TypeSig::FLOAT32),
        ),
        helper("InvokeF32x4", false, integers(), CallResult::Struct(float4)),
        helper(
            "InvokeF32x2",
            true,
            vec![CallArg::Value(TypeSig::INT64)],
            CallResult::Struct(float2.clone()),
        ),
        helper(
            "InvokeF32x3",
            true,
            vec![CallArg::Value(TypeSig::INT64)],
            CallResult::Struct(float3.clone()),
        ),
        helper(
            "InvokeWithF32",
            false,
            this_and(CallArg::Value(TypeSig::FLOAT32)),
            CallResult::Nothing,
        ),
        helper(
            "InvokeWithF64",
            false,
            this_and(CallArg::Value(TypeSig::FLOAT64)),
            CallResult::Nothing,
        ),
        helper(
            "InvokeWithF32x2",
            false,
            this_and(CallArg::Struct(float2)),
            CallResult::Nothing,
        ),
        helper(
            "InvokeWithF32x3",
            false,
            this_and(CallArg::Struct(float3)),
            CallResult::Nothing,
        ),
    ];
    // A float after the integers is placed by its position on some calling
    // conventions, so these pass exactly the integers the method takes: one
    // helper per integer count.
    for float in [FloatArgument::F32, FloatArgument::F64] {
        for integer_count in 0..=MAX_INTEGERS_BEFORE_FLOAT {
            let mut args: Vec<CallArg> = (0..integer_count)
                .map(|_| CallArg::Value(TypeSig::INT64))
                .collect();
            args.push(CallArg::Value(float.type_sig()));
            helpers.push(with_twin(
                &float_argument_helper_name(float, integer_count),
                args,
                CallResult::Nothing,
            ));
        }
    }
    Ok(helpers)
}

/// The type of the trailing floating-point argument of an
/// `InvokeVoid{F32,F64}After<n>` helper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FloatArgument {
    /// `float` (`System.Single`).
    F32,
    /// `double` (`System.Double`).
    F64,
}

impl FloatArgument {
    fn type_sig(self) -> TypeSig {
        match self {
            FloatArgument::F32 => TypeSig::FLOAT32,
            FloatArgument::F64 => TypeSig::FLOAT64,
        }
    }
}

/// The most integer arguments an `InvokeVoid{F32,F64}After<n>` helper passes
/// before the float.
pub(crate) const MAX_INTEGERS_BEFORE_FLOAT: usize = 6;

/// The name of the helper that calls a `void` method taking `integer_count`
/// integer arguments and then one `float`: `InvokeVoidF32After2` for
/// `void M(long, long, float)`. Its cooperative twin is `Coop` + this name.
pub(crate) fn float_argument_helper_name(float: FloatArgument, integer_count: usize) -> String {
    let float = match float {
        FloatArgument::F32 => "F32",
        FloatArgument::F64 => "F64",
    };
    format!("InvokeVoid{float}After{integer_count}")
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
/// - `int Invoke*(IntPtr target, .., T* result, char** thrown)` — call a
///   JIT-compiled method from a thread outside managed code (see
///   [`InvokeHelper`]). `InvokeHandle` and `InvokeString` hand an object result
///   back as a `GCHandle` or a copied string, `InvokeOnHandle` passes the
///   target of a `GCHandle` as the first argument, and
///   `InvokeOnHandleReturningHandle` and `InvokeOnHandleReturningString` do
///   both. `InvokeVoidF32After<n>` and `InvokeVoidF64After<n>` (`n` from 0 to
///   6) call a `void` method taking `n` integers and then one `float` or
///   `double`.
/// - `void FreeHandle(IntPtr handle)` — frees such a `GCHandle`.
/// - `object Identity(object value)` — returns its argument, for the handle
///   helpers to root an object given by address or read a handle's target.
/// - `ReadObjectField`, `WriteObjectField`, `SameObject`, `EnumerateHandles` —
///   what a handle's object holds, read, written, compared and walked (see
///   [`object_helpers`]).
/// - `PinObject`, `PinDuring` — a pinning `GCHandle`, and a native callback
///   made while the object is held by a pinned local (see [`pin_helpers`]).
/// - `void Rethrow(nint exception)` — frees a `GCHandle` to an exception and
///   throws the exception again with the stack trace it has (see
///   [`rethrow_helper`]).
pub fn loader_assembly(major: u16) -> Result<Vec<u8>> {
    let build = || -> hao::error::Result<Vec<u8>> {
        let mut module = Module::new(
            LOADER,
            ModuleKind::Dll,
            TargetRuntime::NetCoreImplementation(major),
        );

        // Resolved outside the macro: the catch type (every try/catch body)
        // and what the hand-built invoke helpers need.
        let exception = module.corlib_type(SystemType::Exception)?;
        let thrown = HelperImports::import(&mut module)?;
        let helpers = invoke_helpers(&mut module)?;
        let unmanaged_callers_only = module
            .corlib_attribute(SystemRuntimeInteropServicesType::UnmanagedCallersOnlyAttribute)?;

        // ── Assemble the Hao.Loader class ─────────────────────────────────
        let loader = hao::dotnet_class! { &mut module =>
            static class "Hao".Loader {
                // Every well-known type/method the bodies below call, imported
                // once and shared by all of them.
                import {
                    // Bare `Path;` imports a registry type or method; its
                    // class/valuetype and call kind are derived from the catalog.
                    SystemType::RuntimeMethodHandle;
                    SystemType::RuntimeFieldHandle;

                    class SystemType::Type {
                        TypeMethod::GetTypeStatic,
                        TypeMethod::GetMethodBF,
                        TypeMethod::GetMethodsBF,
                        TypeMethod::GetFieldBF,
                        TypeMethod::GetFullName,
                    }
                    class SystemReflectionType::Assembly {
                        AssemblyMethod::LoadFrom,
                        AssemblyMethod::GetTypeStr,
                        AssemblyMethod::GetTypes,
                        AssemblyMethod::GetName,
                    }
                    class SystemReflectionType::AssemblyName {
                        AssemblyNameMethod::GetName,
                    }
                    class SystemType::AppDomain {
                        AppDomainMethod::GetCurrentDomain,
                        AppDomainMethod::GetAssemblies,
                    }
                    // `MethodBase` methods, keyed under `MethodInfo`: the receivers
                    // are `MethodInfo`s (which inherit them), so they resolve by the
                    // receiver's own declared type.
                    class SystemReflectionType::MethodInfo {
                        MethodBaseMethod::GetMethodHandle,
                        MethodBaseMethod::GetParameters,
                        MethodBaseMethod::GetIsGenericMethodDefinition,
                    }
                    class SystemReflectionType::ParameterInfo {
                        ParameterInfoMethod::GetParameterType,
                    }
                    class SystemReflectionType::FieldInfo {
                        FieldInfoMethod::GetFieldHandle,
                    }
                    class SystemRuntimeInteropServicesType::Marshal {
                        MarshalMethod::PtrToStringAuto,
                        MarshalMethod::StringToCoTaskMemUni,
                    }
                    class SystemType::String {
                        StringMethod::JoinObjects,
                        StringMethod::Concat3,
                    }
                    class SystemType::GC {
                        GcMethod::TryStartNoGCRegion,
                        GcMethod::EndNoGCRegion,
                    }
                    class List<object> = SystemCollectionsGenericType::List_1 {
                        ListTMethod::New,
                        ListTMethod::Add,
                        ListTMethod::ToArray,
                    }
                    class SystemCollectionsType::IEnumerator {
                        IEnumeratorMethod::MoveNext,
                        IEnumeratorMethod::GetCurrent,
                    }

                    // Single methods: bare where the catalog name is wanted
                    // (`GetName` on a `MethodInfo` — inherited from `MemberInfo` —
                    // `GetLength` on a `string`, `GetFunctionPointer` on the
                    // value-type handle), aliased where a clearer local name helps.
                    MemberInfoMethod::GetName;
                    StringMethod::GetLength;
                    StringMethod::StartsWithComparison;
                    RuntimeMethodHandleMethod::GetFunctionPointer;
                    RuntimeFieldHandleMethod::GetValue;
                    get_enumerator = IEnumerableMethod::GetEnumerator;
                    string_equals = StringMethod::OpEquality;
                    prepare = RuntimeHelpersMethod::PrepareMethod;
                    hresult = ExceptionMethod::GetHResult;
                }

                // `try { Assembly.LoadFrom(PtrToStringAuto(path)); 0 }
                //  catch (Exception e) { e.HResult }`
                #[unmanaged_callers_only]
                fn LoadFrom(path: nint) -> i32 = managed {
                    exception: exception.clone(),
                    result: i32 = 0,
                    body {
                        let path_str: string = Marshal.PtrToStringAuto(path);
                        _ = Assembly.LoadFrom(path_str);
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
                        let type_str: string = Marshal.PtrToStringAuto(full_name);
                        let found: Type = Type.GetTypeStatic(type_str);
                        let name_str: string = Marshal.PtrToStringAuto(name);
                        let method: MethodInfo = found.GetMethodBF(name_str, const BINDING_FLAGS);
                        let handle: RuntimeMethodHandle = method.GetMethodHandle();
                        prepare(handle);
                        result = handle.GetFunctionPointer();
                    },
                };

                // Iterates `AppDomain.CurrentDomain.GetAssemblies()`, matches by
                // name, then `Type.GetMethod`. 0 on failure.
                #[unmanaged_callers_only]
                fn GetMethodFromLoaded(type_name_ptr: nint, method_name_ptr: nint, asm_name_ptr: nint) -> nint = managed {
                    exception: exception.clone(),
                    result: nint = 0,
                    body {
                        let type_name: string = Marshal.PtrToStringAuto(type_name_ptr);
                        let method_name: string = Marshal.PtrToStringAuto(method_name_ptr);
                        let asm_name: string = Marshal.PtrToStringAuto(asm_name_ptr);
                        let domain: AppDomain = AppDomain.GetCurrentDomain();
                        let assemblies: [Assembly] = domain.GetAssemblies();
                        for current: Assembly in assemblies {
                            let an: AssemblyName = current.GetName();
                            let current_name: string = an.GetName();
                            if !string_equals(current_name, asm_name) { continue; }
                            let found: Type = current.GetTypeStr(type_name);
                            if !found { continue; }
                            let method: MethodInfo = found.GetMethodBF(method_name, const BINDING_FLAGS);
                            if !method { continue; }
                            let handle: RuntimeMethodHandle = method.GetMethodHandle();
                            prepare(handle);
                            return handle.GetFunctionPointer();
                        }
                    },
                };

                // The runtime's field descriptor (`FieldInfo.FieldHandle.Value`)
                // of a field declared on a type in a loaded assembly, found the
                // same way as `GetMethodFromLoaded` finds a method. 0 when the
                // assembly, type or field is missing.
                #[unmanaged_callers_only]
                fn GetFieldFromLoaded(type_name_ptr: nint, field_name_ptr: nint, asm_name_ptr: nint) -> nint = managed {
                    exception: exception.clone(),
                    result: nint = 0,
                    body {
                        let type_name: string = Marshal.PtrToStringAuto(type_name_ptr);
                        let field_name: string = Marshal.PtrToStringAuto(field_name_ptr);
                        let asm_name: string = Marshal.PtrToStringAuto(asm_name_ptr);
                        let domain: AppDomain = AppDomain.GetCurrentDomain();
                        let assemblies: [Assembly] = domain.GetAssemblies();
                        for current: Assembly in assemblies {
                            let an: AssemblyName = current.GetName();
                            let current_name: string = an.GetName();
                            if !string_equals(current_name, asm_name) { continue; }
                            let found: Type = current.GetTypeStr(type_name);
                            if !found { continue; }
                            let field: FieldInfo = found.GetFieldBF(field_name, const BINDING_FLAGS);
                            if !field { continue; }
                            let handle: RuntimeFieldHandle = field.GetFieldHandle();
                            return handle.GetValue();
                        }
                    },
                };

                // Like `GetMethodFromLoaded` but `GetMethods()` + name/param-count
                // (and optional leading-parameter-types) filter, so overloads
                // resolve correctly. Generic method definitions are skipped.
                // `leading_types_ptr` lists type full names, each followed by a
                // newline.
                #[unmanaged_callers_only]
                fn FindMethodFromLoaded(type_name_ptr: nint, method_name_ptr: nint, asm_name_ptr: nint, param_count: i32, leading_types_ptr: nint) -> nint = managed {
                    exception: exception.clone(),
                    result: nint = 0,
                    body {
                        let type_name: string = Marshal.PtrToStringAuto(type_name_ptr);
                        let method_name: string = Marshal.PtrToStringAuto(method_name_ptr);
                        let asm_name: string = Marshal.PtrToStringAuto(asm_name_ptr);
                        // Null when the pointer is 0: any parameter types match.
                        let leading_types: string = Marshal.PtrToStringAuto(leading_types_ptr);
                        let domain: AppDomain = AppDomain.GetCurrentDomain();
                        let assemblies: [Assembly] = domain.GetAssemblies();
                        for current: Assembly in assemblies {
                            let an: AssemblyName = current.GetName();
                            let current_name: string = an.GetName();
                            if !string_equals(current_name, asm_name) { continue; }
                            let found: Type = current.GetTypeStr(type_name);
                            if !found { continue; }
                            let methods: [MethodInfo] = found.GetMethodsBF(const BINDING_FLAGS);
                            for candidate: MethodInfo in methods {
                                let candidate_name: string = candidate.GetName();
                                if !string_equals(candidate_name, method_name) { continue; }
                                // Generic method definitions can't be prepared.
                                if candidate.GetIsGenericMethodDefinition() { continue; }
                                let parameters: [ParameterInfo] = candidate.GetParameters();
                                let arity: i32 = parameters.Length;
                                if arity != param_count { continue; }
                                // The candidate's own list, spelled the same
                                // way, has to start with the one asked for.
                                if leading_types {
                                    let parameter_types: string = "";
                                    for parameter: ParameterInfo in parameters {
                                        let parameter_type: Type = parameter.GetParameterType();
                                        let full_name: string = parameter_type.GetFullName();
                                        parameter_types = String.Concat3(parameter_types, full_name, "\n");
                                    }
                                    if !parameter_types.StartsWithComparison(leading_types, const ORDINAL) { continue; }
                                }
                                let handle: RuntimeMethodHandle = candidate.GetMethodHandle();
                                prepare(handle);
                                return handle.GetFunctionPointer();
                            }
                        }
                    },
                };

                // `\n`-separated type full names from a loaded assembly, as a
                // CoTaskMem UTF-16 string. 0 on failure / no types.
                #[unmanaged_callers_only]
                fn GetTypeNames(asm_name_ptr: nint) -> nint = managed {
                    exception: exception.clone(),
                    result: nint = 0,
                    body {
                        let asm_name: string = Marshal.PtrToStringAuto(asm_name_ptr);
                        let names: List<object> = new List<object>();
                        let domain: AppDomain = AppDomain.GetCurrentDomain();
                        let assemblies: [Assembly] = domain.GetAssemblies();
                        for current: Assembly in assemblies {
                            let an: AssemblyName = current.GetName();
                            let current_name: string = an.GetName();
                            if !string_equals(current_name, asm_name) { continue; }
                            let types: [Type] = current.GetTypes();
                            for ty: Type in types {
                                let name: string = ty.GetFullName();
                                if !name { continue; }
                                names.Add(name);
                            }
                            // One join, not a concatenation per name.
                            let all: [object] = names.ToArray();
                            let joined: string = String.JoinObjects("\n", all);
                            if joined.GetLength() {
                                result = Marshal.StringToCoTaskMemUni(joined);
                            }
                            return;
                        }
                    },
                };

                // `\n`-separated method names of a type in a loaded assembly, as a
                // CoTaskMem UTF-16 string. 0 on failure.
                #[unmanaged_callers_only]
                fn GetMethodNames(type_name_ptr: nint, asm_name_ptr: nint) -> nint = managed {
                    exception: exception.clone(),
                    result: nint = 0,
                    body {
                        let type_name: string = Marshal.PtrToStringAuto(type_name_ptr);
                        let asm_name: string = Marshal.PtrToStringAuto(asm_name_ptr);
                        let names: List<object> = new List<object>();
                        let domain: AppDomain = AppDomain.GetCurrentDomain();
                        let assemblies: [Assembly] = domain.GetAssemblies();
                        for current: Assembly in assemblies {
                            let an: AssemblyName = current.GetName();
                            let current_name: string = an.GetName();
                            if !string_equals(current_name, asm_name) { continue; }
                            let found: Type = current.GetTypeStr(type_name);
                            if !found { continue; }
                            let methods: [MethodInfo] = found.GetMethodsBF(const BINDING_FLAGS);
                            for candidate: MethodInfo in methods {
                                let name: string = candidate.GetName();
                                names.Add(name);
                            }
                            let all: [object] = names.ToArray();
                            let joined: string = String.JoinObjects("\n", all);
                            if joined.GetLength() {
                                result = Marshal.StringToCoTaskMemUni(joined);
                            }
                            return;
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
                        result = GC.TryStartNoGCRegion(budget);
                    },
                };

                // `GC.EndNoGCRegion()` in a try/catch; ignores the
                // `InvalidOperationException` when no region is active.
                #[unmanaged_callers_only]
                fn ResumeGC() -> () = managed {
                    exception: exception.clone(),
                    body {
                        GC.EndNoGCRegion();
                    },
                };

                // NOT unmanaged_callers_only: called from a cooperative-mode
                // thread via its JIT entry, so it must not carry the UCO prolog.
                //
                // `try { var list = new List<object>();
                //        foreach (var x in (IEnumerable)enumerable) list.Add(x);
                //        return list.ToArray(); }
                //  catch (Exception) { return null; }`
                fn Enumerate(enumerable: object) -> [object] = managed {
                    exception: exception.clone(),
                    body {
                        let list: List<object> = new List<object>();
                        let en: IEnumerator = enumerable.get_enumerator();
                        while en.MoveNext() {
                            let cur: object = en.GetCurrent();
                            list.Add(cur); // List<object>.Add(object) returns void
                        }
                        result = list.ToArray();
                    },
                    catch |_e| {}, // discard; result stays null
                };

                // Allocates a managed string from a native `char_t` buffer and
                // returns the object itself, so its address crosses back to Rust
                // like `Enumerate`'s array does. NOT unmanaged_callers_only, so
                // a cooperative-mode thread can call its JIT entry (resolved with
                // `method_pointer`) directly; other threads go through `InvokeI64`.
                //
                // `result` is typed `object` so the string reference is returned
                // as its raw address; the catch leaves it null on failure.
                fn AllocString(utf16: nint) -> object = managed {
                    exception: exception.clone(),
                    body {
                        result = Marshal.PtrToStringAuto(utf16);
                    },
                    catch |_e| {},
                };
            }
        }?;
        for helper in &helpers {
            loader.add_method(
                Method::public_static(helper.name.as_str(), helper.signature())
                    .with_attribute(unmanaged_callers_only.clone())
                    .with_body(helper.body(&thrown)),
            );
            // A thread already in cooperative mode (a raw detour) can't enter
            // an `[UnmanagedCallersOnly]` method, and a managed exception from
            // a direct call would unwind into its native frames. The twin's
            // `catch` reports the exception through the return value instead.
            if helper.cooperative_twin {
                loader.add_method(
                    Method::public_static(format!("Coop{}", helper.name), helper.signature())
                        .with_body(helper.body(&thrown)),
                );
            }
        }
        // `static void FreeHandle(nint handle) => GCHandle.FromIntPtr(handle).Free();`
        // Not `[UnmanagedCallersOnly]`: called like any other method, through
        // the invoke helpers or directly, by the thread's GC mode.
        loader.add_method(
            Method::public_static(
                "FreeHandle",
                MethodSig::new_static(TypeSig::VOID, vec![TypeSig::NATIVE_INT]),
            )
            .with_body(Emitter::build(|e| {
                let handle = e.declare_local(thrown.gchandle.clone());
                e.ldarg(0)
                    .call(thrown.handle_from_int_ptr.clone())
                    .stloc(handle)
                    .ldloca(handle)
                    .call(thrown.handle_free.clone())
                    .ret();
            })),
        );
        // `static object Identity(object value) => value;`
        // Called through the handle helpers, which root what it returns or
        // pass it a handle's target: a handle to the object at an address, the
        // address of a handle's object, or a second handle to that object.
        loader.add_method(
            Method::public_static(
                "Identity",
                MethodSig::new_static(TypeSig::OBJECT, vec![TypeSig::OBJECT]),
            )
            .with_body(Emitter::build(|e| {
                e.ldarg(0).ret();
            })),
        );
        object_helpers::add_object_helpers(&mut module, &loader, &thrown)?;
        pin_helpers::add_pin_helpers(&mut module, &loader, &thrown)?;
        rethrow_helper::add_rethrow_helper(&mut module, &loader, &thrown)?;
        add_assembly_load_watch(&mut module, &loader, unmanaged_callers_only.clone())?;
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
