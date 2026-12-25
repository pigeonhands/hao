use super::super::{SystemCollectionsGenericType, WellKnownModule};
use super::*;
use crate::dotnet::il::MemberToken;
use crate::dotnet::module::Module;
use crate::dotnet::module::{ModuleKind, TargetRuntime};

/// The assembly a method's declaring type is referenced from, once it's
/// imported into a new module.
fn declaring_assembly(runtime: TargetRuntime, method: WellKnownMethod) -> String {
    let mut module = Module::new("Test", ModuleKind::Dll, runtime);
    module.import_well_known_method(method).unwrap();
    let (namespace, name) = method.declaring().full_name();
    let ty = module
        .type_refs
        .iter()
        .find(|t| t.get().namespace == namespace && t.get().name == name)
        .expect("the declaring type was referenced")
        .clone();
    let scope = ty.get().scope.clone();
    match scope {
        Some(crate::dotnet::entries::ResolutionScope::AssemblyRef(a)) => a.get().name.clone(),
        _ => panic!("an assembly scope"),
    }
}

#[test]
fn constructors_emit_newobj() {
    use crate::dotnet::il::{CallKind, EmitCall, Emitter, OpCode};
    let ctor = WellKnownMethod::from(InvalidOperationExceptionMethod::NewMessage);
    assert_eq!(ctor.default_call_kind(), CallKind::Ctor);
    let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let mut e = Emitter::new();
    e.ldstr("bad state");
    ctor.emit_call(&mut module, &mut e).unwrap();
    let body = e.finish();
    assert_eq!(body.instructions[1].opcode, OpCode::Newobj);
}

#[test]
fn generic_types_are_referenced_with_their_arity() {
    let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
    module
        .corlib_type(SystemCollectionsGenericType::List_1)
        .unwrap();
    assert!(
        module
            .type_refs
            .iter()
            .any(|t| t.get().namespace == "System.Collections.Generic" && t.get().name == "List`1"),
        "List<T> is referenced as List`1"
    );
}

#[test]
fn types_outside_corlib_come_from_their_assembly() {
    let write_line = WellKnownMethod::Console(ConsoleMethod::WriteLineStr);
    let marshal = WellKnownMethod::Marshal(MarshalMethod::FreeCoTaskMem);
    let to_string = WellKnownMethod::Object(ObjectMethod::ToString);
    // .NET reference assemblies: Console isn't in System.Runtime.
    assert_eq!(
        declaring_assembly(TargetRuntime::NetCore(9), write_line),
        "System.Console"
    );
    assert_eq!(
        declaring_assembly(TargetRuntime::NetCore(9), marshal),
        "System.Runtime.InteropServices"
    );
    assert_eq!(
        declaring_assembly(TargetRuntime::NetCore(9), to_string),
        "System.Runtime"
    );
    // System.Private.CoreLib doesn't have Console either.
    assert_eq!(
        declaring_assembly(TargetRuntime::NetCoreImplementation(9), write_line),
        "System.Console"
    );
    // The System.Collections types are in System.Runtime, not their
    // namespace's System.Collections.
    let array_list = WellKnownMethod::ArrayList(ArrayListMethod::New);
    assert_eq!(
        array_list.declaring().module(),
        WellKnownModule::SystemRuntime
    );
    assert_eq!(
        declaring_assembly(TargetRuntime::NetCore(9), array_list),
        "System.Runtime"
    );
    // .NET Framework: everything is in mscorlib.
    assert_eq!(
        declaring_assembly(TargetRuntime::NetFramework, write_line),
        "mscorlib"
    );
}

#[test]
fn resolves_common_methods() {
    let mut module = Module::new(
        "Test",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(8),
    );
    for m in [
        WellKnownMethod::Console(ConsoleMethod::WriteLineStr),
        WellKnownMethod::Console(ConsoleMethod::ReadLine),
        WellKnownMethod::Object(ObjectMethod::ToString),
        // Class-typed return (System.Type), built with the module.
        WellKnownMethod::Object(ObjectMethod::GetType),
        // Class-typed return (System.Reflection.MethodInfo).
        WellKnownMethod::Type(TypeMethod::GetMethodStr),
        WellKnownMethod::Type(TypeMethod::GetFullName),
        WellKnownMethod::String(StringMethod::FormatObj),
        WellKnownMethod::String(StringMethod::ReplaceStr),
        // Constructor + class-typed parameter/return (StringBuilder).
        WellKnownMethod::StringBuilder(StringBuilderMethod::NewStr),
        WellKnownMethod::StringBuilder(StringBuilderMethod::AppendLineStr),
        WellKnownMethod::Math(MathMethod::AbsI32),
        WellKnownMethod::Convert(ConvertMethod::ToInt32Str),
        WellKnownMethod::Environment(EnvironmentMethod::GetMachineName),
        WellKnownMethod::Gc(GcMethod::SuppressFinalize),
        // nint parameter.
        WellKnownMethod::Marshal(MarshalMethod::PtrToStringAuto),
        // Value-type parameter (RuntimeMethodHandle).
        WellKnownMethod::RuntimeHelpers(RuntimeHelpersMethod::PrepareMethod),
        // Value-type return (RuntimeMethodHandle).
        WellKnownMethod::MethodBase(MethodBaseMethod::GetMethodHandle),
        // nint return.
        WellKnownMethod::RuntimeMethodHandle(RuntimeMethodHandleMethod::GetFunctionPointer),
        // Value-type parameter (BindingFlags), string.
        WellKnownMethod::Type(TypeMethod::GetMethodBF),
        // Array return.
        WellKnownMethod::AppDomain(AppDomainMethod::GetAssemblies),
        WellKnownMethod::Type(TypeMethod::GetMethodsBF),
        WellKnownMethod::MethodBase(MethodBaseMethod::GetParameters),
        // Reflection invocation / handle resolution / field access.
        WellKnownMethod::MethodBase(MethodBaseMethod::Invoke),
        WellKnownMethod::MethodBase(MethodBaseMethod::GetMethodFromHandle),
        WellKnownMethod::ConstructorInfo(ConstructorInfoMethod::Invoke),
        WellKnownMethod::FieldInfo(FieldInfoMethod::GetValue),
        WellKnownMethod::FieldInfo(FieldInfoMethod::GetFieldFromHandle),
        // Various.
        WellKnownMethod::Exception(ExceptionMethod::GetHResult),
        WellKnownMethod::Assembly(AssemblyMethod::LoadFrom),
        WellKnownMethod::Assembly(AssemblyMethod::GetName),
        WellKnownMethod::Assembly(AssemblyMethod::GetTypeStr),
        WellKnownMethod::Assembly(AssemblyMethod::GetTypes),
        WellKnownMethod::Marshal(MarshalMethod::StringToCoTaskMemUni),
        WellKnownMethod::Marshal(MarshalMethod::FreeCoTaskMem),
        WellKnownMethod::Marshal(MarshalMethod::AllocCoTaskMem),
        // A struct declaring type, returning and taking itself.
        WellKnownMethod::GcHandle(GcHandleMethod::Alloc),
        WellKnownMethod::GcHandle(GcHandleMethod::AllocOfType),
        WellKnownMethod::GcHandle(GcHandleMethod::ToIntPtr),
        WellKnownMethod::GcHandle(GcHandleMethod::FromIntPtr),
        WellKnownMethod::GcHandle(GcHandleMethod::GetTarget),
        WellKnownMethod::GcHandle(GcHandleMethod::Free),
        WellKnownMethod::AssemblyName(AssemblyNameMethod::GetName),
        WellKnownMethod::MemberInfo(MemberInfoMethod::GetDeclaringType),
        WellKnownMethod::MethodInfo(MethodInfoMethod::GetReturnType),
        WellKnownMethod::FieldInfo(FieldInfoMethod::GetFieldType),
        WellKnownMethod::RuntimeMethodHandle(RuntimeMethodHandleMethod::GetValue),
        WellKnownMethod::RuntimeTypeHandle(RuntimeTypeHandleMethod::GetValue),
        WellKnownMethod::Type(TypeMethod::GetFieldsBF),
        // Field layout lookup: Type.GetField -> FieldInfo.FieldHandle -> Value.
        WellKnownMethod::Type(TypeMethod::GetFieldBF),
        WellKnownMethod::FieldInfo(FieldInfoMethod::GetFieldHandle),
        WellKnownMethod::RuntimeFieldHandle(RuntimeFieldHandleMethod::GetValue),
        WellKnownMethod::Type(TypeMethod::GetEnumUnderlyingType),
        WellKnownMethod::Marshal(MarshalMethod::WriteIntPtr),
        WellKnownMethod::ExceptionDispatchInfo(ExceptionDispatchInfoMethod::Throw),
        WellKnownMethod::ExceptionDispatchInfo(ExceptionDispatchInfoMethod::Capture),
        WellKnownMethod::ExceptionDispatchInfo(ExceptionDispatchInfoMethod::ThrowCaptured),
        WellKnownMethod::MemberInfo(MemberInfoMethod::GetName),
        WellKnownMethod::AppDomain(AppDomainMethod::GetCurrentDomain),
        WellKnownMethod::String(StringMethod::OpEquality),
        // Constructor, object param, array-of-object return.
        WellKnownMethod::ArrayList(ArrayListMethod::New),
        WellKnownMethod::ArrayList(ArrayListMethod::Add),
        WellKnownMethod::ArrayList(ArrayListMethod::ToArray),
        // Interface methods with a class-typed return.
        WellKnownMethod::IEnumerable(IEnumerableMethod::GetEnumerator),
        WellKnownMethod::IEnumerator(IEnumeratorMethod::MoveNext),
        WellKnownMethod::IEnumerator(IEnumeratorMethod::GetCurrent),
        // Hashing: static factory/HashData and the inherited ComputeHash.
        WellKnownMethod::Sha256(Sha256Method::HashData),
        WellKnownMethod::Sha256(Sha256Method::Create),
        WellKnownMethod::Sha1(Sha1Method::HashData),
        WellKnownMethod::Md5(Md5Method::HashData),
        WellKnownMethod::HashAlgorithm(HashAlgorithmMethod::ComputeHash),
        // Compression: the decompressing-stream ctors (Stream, CompressionMode).
        WellKnownMethod::DeflateStream(DeflateStreamMethod::New),
        WellKnownMethod::GZipStream(GZipStreamMethod::New),
    ] {
        let token = module
            .import_well_known_method(m)
            .expect("well-known method resolves");
        assert!(matches!(
            token,
            MemberToken::MemberRef(_) | MemberToken::Method(_)
        ));
    }
}

#[test]
fn reflection_invocation_methods_resolve_and_recognize() {
    let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
    // Unambiguously-named reflection members round-trip through recognition.
    for m in [
        WellKnownMethod::MethodBase(MethodBaseMethod::Invoke),
        WellKnownMethod::ConstructorInfo(ConstructorInfoMethod::Invoke),
        WellKnownMethod::FieldInfo(FieldInfoMethod::GetValue),
    ] {
        let token = module.import_well_known_method(m).unwrap();
        assert!(matches!(token, MemberToken::MemberRef(_)));
        assert_eq!(token.well_known_method(), Some(m));
    }
    // MethodBase.Invoke(object, object[]) -> object.
    let invoke = WellKnownMethod::MethodBase(MethodBaseMethod::Invoke);
    assert!(invoke.is_instance());
    assert_eq!(invoke.method_name(), "Invoke");
}

#[test]
fn accessors() {
    let write = WellKnownMethod::Console(ConsoleMethod::WriteLineStr);
    assert_eq!(write.method_name(), "WriteLine");
    assert!(!write.is_instance());
    assert!(WellKnownMethod::Object(ObjectMethod::ToString).is_instance());
    assert!(!WellKnownMethod::Object(ObjectMethod::ReferenceEquals).is_instance());
    // Constructors are instance methods named `.ctor`.
    let ctor = WellKnownMethod::StringBuilder(StringBuilderMethod::NewStr);
    assert_eq!(ctor.method_name(), ".ctor");
    assert!(ctor.is_instance());
    assert_eq!(
        WellKnownMethod::Environment(EnvironmentMethod::GetNewLine).method_name(),
        "get_NewLine"
    );
}

#[test]
fn everyday_codegen_targets_are_catalogued() {
    use crate::dotnet::il::CallKind;

    // Collections: List<T> item/count accessors, Dictionary<K,V> ops.
    assert_eq!(ListTMethod::GetItem.method_name(), "get_Item");
    assert_eq!(ListTMethod::GetItem.param_count(), 1);
    assert_eq!(ListTMethod::GetCount.method_name(), "get_Count");
    assert_eq!(DictionaryTMethod::SetItem.method_name(), "set_Item");
    assert_eq!(DictionaryTMethod::SetItem.param_count(), 2);
    assert_eq!(DictionaryTMethod::ContainsKey.method_name(), "ContainsKey");
    assert!(DictionaryTMethod::ContainsKey.is_instance());

    // Tasks.
    assert_eq!(TaskMethod::Wait.method_name(), "Wait");
    assert_eq!(TaskTMethod::GetResult.method_name(), "get_Result");

    // Monitor's Enter/Exit are static.
    assert!(!MonitorMethod::Enter.is_instance());
    assert!(!MonitorMethod::Exit.is_instance());
    assert_eq!(MonitorMethod::Enter.param_count(), 1);

    // Interface members are `virtual` so they invoke with `callvirt`.
    assert_eq!(IDisposableMethod::Dispose.call_kind(), CallKind::Virtual);
    assert_eq!(IEnumeratorMethod::Reset.call_kind(), CallKind::Virtual);
    // Any instance method of a reference type is called with `callvirt` (a
    // plain `call` of an abstract or interface member is invalid IL); one of a
    // value type with `call`.
    assert_eq!(StreamMethod::Read.call_kind(), CallKind::Virtual);
    assert_eq!(IEnumeratorMethod::MoveNext.call_kind(), CallKind::Virtual);
    assert_eq!(Int32Method::ToString.call_kind(), CallKind::Instance);
    let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let read = crate::dotnet::entries::well_known::RegistryImport::import_into(
        StreamMethod::Read,
        &mut module,
    )
    .unwrap();
    assert_eq!(read.kind, CallKind::Virtual);

    // The aggregate recognizes a new declaring type + name.
    assert_eq!(
        WellKnownMethod::from_declaring_and_name(
            SystemThreadingType::Monitor.to_well_known(),
            "Enter"
        ),
        Some(WellKnownMethod::Monitor(MonitorMethod::Enter))
    );

    // A non-generic static member imports end to end.
    let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let token = module
        .import_well_known_method(MonitorMethod::Enter)
        .expect("Monitor.Enter imports");
    assert!(matches!(
        token,
        MemberToken::MemberRef(_) | MemberToken::Method(_)
    ));
}

#[test]
fn nested_well_known_type_imports_and_recognizes() {
    use crate::dotnet::entries::ResolutionScope;

    let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
    // A method on the nested type System.Text.StringBuilder/AppendInterpolatedStringHandler.
    let token = module
        .import_well_known_method(AppendInterpolatedStringHandlerMethod::AppendLiteral)
        .expect("nested well-known method imports");

    // Its declaring type is referenced as a nested TypeRef: empty namespace,
    // scope = the enclosing StringBuilder TypeRef, Outer/Inner full name.
    let nested = module
        .type_refs
        .iter()
        .find(|t| t.get().name == "AppendInterpolatedStringHandler")
        .expect("the nested type is referenced")
        .clone();
    let nested = nested.get();
    assert_eq!(nested.namespace, "");
    assert_eq!(
        nested.full_name(),
        "System.Text.StringBuilder/AppendInterpolatedStringHandler"
    );
    match &nested.scope {
        Some(ResolutionScope::TypeRef(parent)) => {
            assert_eq!(parent.get().full_name(), "System.Text.StringBuilder");
        }
        other => panic!("nested type must be scoped to its enclosing TypeRef, got {other:?}"),
    }

    // And the imported token recognizes back to the nested well-known method
    // (walking the scope chain: nested TypeRef -> StringBuilder -> corlib).
    assert_eq!(
        token.well_known_method(),
        Some(WellKnownMethod::AppendInterpolatedStringHandler(
            AppendInterpolatedStringHandlerMethod::AppendLiteral
        ))
    );
}

#[test]
fn delegate_taking_members_recognize_by_overload() {
    use crate::dotnet::signature::TypeSig;
    let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let int = [TypeSig::INT32];
    for method in [
        WellKnownMethod::Enumerable(EnumerableMethod::Where),
        WellKnownMethod::Enumerable(EnumerableMethod::Count),
        WellKnownMethod::Enumerable(EnumerableMethod::CountPredicate),
        WellKnownMethod::Enumerable(EnumerableMethod::OrderBy),
    ] {
        let method_args: &[TypeSig] = if method.generic_param_count() == 2 {
            &[TypeSig::INT32, TypeSig::STRING]
        } else {
            &int
        };
        let token = module
            .import_well_known_method_generic(method, &[], method_args)
            .unwrap();
        assert_eq!(token.well_known_method(), Some(method));
    }
    for method in [
        ListTMethod::Sort,
        ListTMethod::SortComparison,
        ListTMethod::Find,
    ] {
        let token = module
            .import_well_known_method_generic(method, &int, &[])
            .unwrap();
        assert_eq!(token.well_known_method(), Some(method.into()));
    }
}

#[test]
fn generic_method_lowers_to_mvar() {
    use crate::dotnet::signature::{MemberRefSig, TypeSig};
    let m = AppendInterpolatedStringHandlerMethod::AppendFormattedT;
    // Static metadata: one method type parameter; the parameter is `!!0`.
    let wk: WellKnownMethod = m.into();
    assert_eq!(wk.generic_param_count(), 1);
    // Imported signature carries the arity and an `MVar(0)` parameter.
    let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let MemberToken::MemberRef(r) = module.import_well_known_method(m).unwrap() else {
        panic!("member ref");
    };
    let MemberRefSig::Method(sig) = r.get().signature.clone() else {
        panic!("method sig");
    };
    assert_eq!(sig.generic_param_count, 1);
    assert_eq!(sig.params, vec![TypeSig::MVar(0)]);
}

#[test]
fn generic_type_lowers_to_var_and_generic_inst() {
    use crate::dotnet::entries::TypeDefOrRef;
    use crate::dotnet::signature::{MemberRefSig, TypeSig};
    let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));

    // IEnumerator<T>.get_Current() -> T  (the type's generic param, `!0`).
    let cur = IEnumeratorTMethod::GetCurrent;
    let MemberToken::MemberRef(r) = module.import_well_known_method(cur).unwrap() else {
        panic!("member ref");
    };
    let MemberRefSig::Method(sig) = r.get().signature.clone() else {
        panic!("method sig");
    };
    assert_eq!(sig.ret, TypeSig::Var(0));

    // IEnumerable<T>.GetEnumerator() -> IEnumerator<T>  (a generic instantiation).
    let get_enum = IEnumerableTMethod::GetEnumerator;
    let MemberToken::MemberRef(r) = module.import_well_known_method(get_enum).unwrap() else {
        panic!("member ref");
    };
    let MemberRefSig::Method(sig) = r.get().signature.clone() else {
        panic!("method sig");
    };
    match sig.ret {
        TypeSig::GenericInst { generic, args } => {
            match generic.as_ref() {
                TypeSig::Class(TypeDefOrRef::TypeRef(t)) => {
                    assert_eq!(t.get().name, "IEnumerator`1")
                }
                other => panic!("open type: {other:?}"),
            }
            assert_eq!(args, vec![TypeSig::Var(0)]);
        }
        other => panic!("generic inst: {other:?}"),
    }
}

#[test]
fn instantiated_generic_call_recognizes() {
    use crate::dotnet::entries::{Entry, TypeDefOrRef, TypeSpec};
    use crate::dotnet::signature::{MethodSig, TypeSig};

    let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
    // IEnumerable<int> as a TypeSpec: a GenericInst over the open IEnumerable`1.
    let open = module
        .corlib_type(SystemCollectionsGenericType::IEnumerable_1)
        .unwrap();
    let spec = TypeDefOrRef::TypeSpec(Entry::new(TypeSpec {
        signature: TypeSig::generic_class(open, vec![TypeSig::INT32]),
        custom_attributes: Vec::new(),
    }));
    // A call to GetEnumerator on the *instantiated* type (TypeSpec parent)
    // recognizes, resolved through the TypeSpec's open generic type.
    let token = module
        .import_method_on(
            &spec,
            "GetEnumerator",
            MethodSig::new_instance(TypeSig::OBJECT, vec![]),
        )
        .unwrap();
    assert_eq!(
        token.well_known_method(),
        Some(WellKnownMethod::IEnumerableT(
            IEnumerableTMethod::GetEnumerator
        ))
    );
}

#[test]
fn import_generic_instantiates_declaring_type() {
    // IEnumerator<int>.get_Current imported in its emittable form: the member's
    // parent is a TypeSpec for IEnumerator`1<int>, and it still recognizes.
    use crate::dotnet::entries::MemberRefParent;
    use crate::dotnet::signature::TypeSig;

    let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let token = module
        .import_well_known_method_generic(IEnumeratorTMethod::GetCurrent, &[TypeSig::INT32], &[])
        .unwrap();
    let MemberToken::MemberRef(r) = token.clone() else {
        panic!("member ref");
    };
    match &r.get().parent {
        MemberRefParent::TypeSpec(spec) => match &spec.get().signature {
            TypeSig::GenericInst { args, .. } => assert_eq!(args, &vec![TypeSig::INT32]),
            other => panic!("generic inst: {other:?}"),
        },
        other => panic!("typespec parent: {other:?}"),
    }
    assert_eq!(
        token.well_known_method(),
        Some(WellKnownMethod::IEnumeratorT(
            IEnumeratorTMethod::GetCurrent
        ))
    );
}

#[test]
fn import_generic_instantiates_method() {
    // AppendFormatted<int> imported in its emittable form: a MethodSpec with
    // instantiation [i32]. Recognition picks the overload by its parameter
    // types: the generic one, not the `object` one of the same name.
    use crate::dotnet::signature::TypeSig;

    let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let token = module
        .import_well_known_method_generic(
            AppendInterpolatedStringHandlerMethod::AppendFormattedT,
            &[],
            &[TypeSig::INT32],
        )
        .unwrap();
    let MemberToken::MethodSpec(ms) = token.clone() else {
        panic!("method spec");
    };
    assert_eq!(ms.get().instantiation, vec![TypeSig::INT32]);
    assert_eq!(
        token.well_known_method(),
        Some(WellKnownMethod::AppendInterpolatedStringHandler(
            AppendInterpolatedStringHandlerMethod::AppendFormattedT
        ))
    );
}

#[test]
fn primitive_types_in_signatures_encode_as_primitives() {
    use crate::dotnet::signature::{MethodSig, PrimitiveType, TypeSig};
    let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
    // `ArgIterator.GetNextArg` returns a `typedref` (ELEMENT_TYPE_TYPEDBYREF),
    // not a `valuetype System.TypedReference`.
    let token = module
        .import_well_known_method(ArgIteratorMethod::GetNextArg)
        .unwrap();
    let sig = token.method_sig().unwrap();
    assert_eq!(sig.ret, TypeSig::Primitive(PrimitiveType::TypedByRef));
    // A real `GetNextArg` reference (typedref return) recognizes as it.
    let arg_iterator = module.corlib_type(SystemType::ArgIterator).unwrap();
    let real = module
        .import_method_on(
            &arg_iterator,
            "GetNextArg",
            MethodSig::new_instance(TypeSig::Primitive(PrimitiveType::TypedByRef), vec![]),
        )
        .unwrap();
    assert_eq!(
        real.well_known_method(),
        Some(ArgIteratorMethod::GetNextArg.into())
    );
}

#[test]
fn generic_type_methods_recognize() {
    // The imported generic-interface methods recognize back (by name, through
    // the open-generic TypeRef → corlib scope chain).
    let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
    for m in [
        WellKnownMethod::IEnumerableT(IEnumerableTMethod::GetEnumerator),
        WellKnownMethod::IEnumeratorT(IEnumeratorTMethod::GetCurrent),
    ] {
        let token = module.import_well_known_method(m).unwrap();
        assert_eq!(token.well_known_method(), Some(m));
    }
}

#[test]
fn nested_type_ctor_and_formatted_import() {
    // The ctor (with a StringBuilder-typed parameter, itself a well-known
    // type) and AppendFormatted import without error.
    let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
    for m in [
        AppendInterpolatedStringHandlerMethod::New,
        AppendInterpolatedStringHandlerMethod::AppendFormatted,
    ] {
        let token = module
            .import_well_known_method(m)
            .expect("nested well-known method imports");
        assert!(matches!(token, MemberToken::MemberRef(_)));
    }
}

#[test]
fn flat_interpolated_string_handler_imports_and_recognizes() {
    use DefaultInterpolatedStringHandlerMethod as M;
    let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
    // Every overload — including the generic `AppendFormatted<T>` — imports as
    // a reference on the flat (top-level) handler value type.
    for m in [
        M::New,
        M::AppendLiteral,
        M::AppendFormatted,
        M::AppendFormattedT,
        M::ToStringAndClear,
    ] {
        let token = module
            .import_well_known_method(m)
            .expect("flat well-known method imports");
        assert!(matches!(token, MemberToken::MemberRef(_)));
    }
    // The unambiguously-named methods round-trip through `well_known_method()`.
    for m in [M::New, M::AppendLiteral, M::ToStringAndClear] {
        let token = module.import_well_known_method(m).unwrap();
        assert_eq!(
            token.well_known_method(),
            Some(WellKnownMethod::DefaultInterpolatedStringHandler(m))
        );
    }
    // `AppendFormatted(object, int alignment, string format)` is the real
    // non-generic overload: its token recognizes back as it.
    let formatted = module.import_well_known_method(M::AppendFormatted).unwrap();
    assert_eq!(formatted.method_sig().map(|sig| sig.params.len()), Some(3));
    assert_eq!(
        formatted.well_known_method(),
        Some(WellKnownMethod::DefaultInterpolatedStringHandler(
            M::AppendFormatted
        ))
    );
    // The `AppendFormatted` overloads share a name; the parameter types pick
    // the generic one.
    let formatted_t = module
        .import_well_known_method(M::AppendFormattedT)
        .unwrap();
    assert_eq!(
        formatted_t.well_known_method(),
        Some(WellKnownMethod::DefaultInterpolatedStringHandler(
            M::AppendFormattedT
        ))
    );
}
