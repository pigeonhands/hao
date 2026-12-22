//! Pins the BCL well-known catalog's observable behaviour so the migration to
//! `#[derive(TypeRegistry)]` provably preserves it (names, arity, namespaces,
//! module overrides, and `from_full_name` round-trips).

use hao::dotnet::entries::well_known::{
    SystemCollectionsType, SystemReflectionType, SystemType, TypeName, WellKnown, WellKnownModule,
};

#[test]
fn value_type_flags() {
    // Structs/handles/enums are value types; classes are not.
    assert!(SystemType::RuntimeMethodHandle.is_value_type());
    assert!(SystemType::Int32.is_value_type());
    assert!(SystemReflectionType::BindingFlags.is_value_type());
    assert!(!SystemType::Object.is_value_type());
    assert!(!SystemType::Type.is_value_type());
    assert!(!SystemReflectionType::MethodInfo.is_value_type());

    // The central WellKnown aggregate delegates is_value_type to its sub-enum.
    assert!(WellKnown::System(SystemType::RuntimeMethodHandle).is_value_type());
    assert!(!WellKnown::System(SystemType::Object).is_value_type());
}

#[test]
fn sub_enum_names_and_roundtrip() {
    assert_eq!(SystemType::Object.metadata_name(), "Object");
    assert_eq!(SystemType::Object.name(), "Object");
    assert_eq!(SystemType::from_type_name("Int32"), Some(SystemType::Int32));

    // Generic arity: metadata keeps the suffix, display strips it.
    assert_eq!(SystemType::Nullable_1.metadata_name(), "Nullable`1");
    assert_eq!(SystemType::Nullable_1.name(), "Nullable");
    assert_eq!(
        SystemType::from_type_name("Nullable`1"),
        Some(SystemType::Nullable_1)
    );
    assert_eq!(SystemType::from_type_name("Nullable"), None);

    assert_eq!(
        SystemReflectionType::MethodInfo.type_name(),
        ("System.Reflection".into(), "MethodInfo".into())
    );
}

#[test]
fn aggregate_full_names_and_lookup() {
    assert_eq!(
        WellKnown::from_full_name("System", "Object"),
        Some(WellKnown::System(SystemType::Object))
    );
    assert_eq!(
        WellKnown::System(SystemType::Object).full_name(),
        ("System", "Object")
    );
    assert_eq!(
        WellKnown::System(SystemType::Nullable_1).metadata_full_name(),
        ("System", "Nullable`1")
    );
    assert_eq!(
        WellKnown::System(SystemType::Nullable_1).full_name(),
        ("System", "Nullable")
    );
    assert_eq!(WellKnown::from_full_name("System", "Nope"), None);
    assert_eq!(WellKnown::from_full_name("No.Such.Ns", "Object"), None);
}

#[test]
fn import_registry_method_matches_well_known() {
    use hao::dotnet::entries::well_known::ConsoleMethod;
    use hao::prelude::*;

    let mut module = Module::new(
        "T",
        ModuleKind::Dll,
        TargetRuntime::NetCoreImplementation(9),
    );
    // The generic registry importer yields the same member token as the
    // well-known importer for a built-in method.
    let via_registry = module
        .import_registry_method(ConsoleMethod::WriteLineStr)
        .unwrap();
    let via_wk = module
        .import_well_known_method(ConsoleMethod::WriteLineStr)
        .unwrap();
    assert_eq!(via_registry, via_wk);
}

#[test]
fn module_defaults_and_overrides() {
    // Default: System types live in System.Runtime.
    assert_eq!(
        WellKnown::System(SystemType::Object).module(),
        WellKnownModule::SystemRuntime
    );
    // Override: Console lives in System.Console, not System.Runtime.
    assert_eq!(
        WellKnown::System(SystemType::Console).module(),
        WellKnownModule::SystemConsole
    );
    // Override: ArrayList (namespace System.Collections) lives in System.Runtime.
    assert_eq!(
        WellKnown::SystemCollections(SystemCollectionsType::ArrayList).module(),
        WellKnownModule::SystemRuntime
    );
}

/// A method on an instantiated generic *struct* references its declaring type
/// as `valuetype` (`List<int>.Enumerator::MoveNext`); a generic class stays
/// `class` (`List<int>::Add`).
#[test]
fn generic_struct_method_parent_is_a_value_type() {
    use hao::dotnet::entries::TypeDefOrRef;
    use hao::dotnet::il::MemberToken;
    use hao::dotnet::module::{ModuleKind, TargetRuntime};
    use hao::dotnet::signature::TypeSig;
    use hao::prelude::well_known::{ListEnumeratorMethod, ListTMethod};
    use hao::Module;

    let mut module = Module::new("P", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let mut parent = |m: hao::prelude::well_known::WellKnownMethod| {
        let MemberToken::MemberRef(r) = module
            .import_well_known_method_generic(m, &[TypeSig::INT32], &[])
            .unwrap()
        else {
            panic!("expected a MemberRef");
        };
        let parent = r.get().parent.clone();
        let TypeDefOrRef::TypeSpec(spec) = parent.as_type().expect("a type parent") else {
            panic!("expected a TypeSpec parent");
        };
        let TypeSig::GenericInst { generic, .. } = spec.get().signature.clone() else {
            panic!("expected a generic instance");
        };
        *generic
    };
    assert!(matches!(
        parent(ListEnumeratorMethod::MoveNext.into()),
        TypeSig::ValueType(_)
    ));
    assert!(matches!(parent(ListTMethod::Add.into()), TypeSig::Class(_)));
}

/// Structs and enums outside the primitives are value types too, so a signature
/// naming one (`Split(char, StringSplitOptions)`, a `KeyValuePair<,>` local)
/// encodes `valuetype`, as the runtime requires to bind it.
#[test]
fn library_structs_and_enums_are_value_types() {
    use hao::dotnet::entries::well_known::{
        SystemCollectionsGenericType, SystemGlobalizationType, SystemIoType,
        SystemRuntimeCompilerServicesType, SystemThreadingTasksType, SystemThreadingType,
    };
    assert!(SystemType::StringComparison.is_value_type());
    assert!(SystemType::StringSplitOptions.is_value_type());
    assert!(SystemType::ValueTuple_2.is_value_type());
    assert!(SystemType::ReadOnlySpan_1.is_value_type());
    assert!(SystemType::DateTimeOffset.is_value_type());
    assert!(SystemGlobalizationType::NumberStyles.is_value_type());
    assert!(SystemCollectionsGenericType::KeyValuePair_2.is_value_type());
    assert!(SystemThreadingType::CancellationToken.is_value_type());
    assert!(SystemThreadingTasksType::ValueTask_1.is_value_type());
    assert!(SystemRuntimeCompilerServicesType::AsyncTaskMethodBuilder_1.is_value_type());
    assert!(SystemIoType::SeekOrigin.is_value_type());
    // Their reference-type neighbours stay classes.
    assert!(!SystemType::ArgumentException.is_value_type());
    assert!(!SystemThreadingType::CancellationTokenSource.is_value_type());
    assert!(!SystemThreadingTasksType::Task_1.is_value_type());
}

#[test]
fn well_known_fields_import_and_recognize() {
    use hao::dotnet::entries::well_known::{
        BitConverterField, IntPtrField, StringField, TypeField, WellKnownField,
    };
    use hao::prelude::{Module, ModuleKind, TargetRuntime};
    let mut module = Module::new("F", ModuleKind::Dll, TargetRuntime::NetCore(9));
    for field in [
        WellKnownField::from(StringField::Empty),
        BitConverterField::IsLittleEndian.into(),
        IntPtrField::Zero.into(),
        TypeField::EmptyTypes.into(),
    ] {
        let token = module.import_well_known_field(field).unwrap();
        assert_eq!(token.well_known_field(), Some(field), "{field:?}");
        assert!(field.is_static());
    }
    // `IntPtr.Zero` and `UIntPtr.Zero` share a name; the declaring type decides.
    let uzero = module
        .import_well_known_field(hao::dotnet::entries::well_known::UIntPtrField::Zero)
        .unwrap();
    assert!(matches!(
        uzero.well_known_field(),
        Some(WellKnownField::UIntPtr(_))
    ));
    // A method token isn't a field.
    let concat = module
        .import_well_known_method(hao::prelude::well_known::StringMethod::Concat2)
        .unwrap();
    assert_eq!(concat.well_known_field(), None);
}

#[test]
fn every_modeled_exception_type_has_its_constructors() {
    use hao::dotnet::entries::well_known::{
        ArgumentNullExceptionMethod, FormatExceptionMethod, WellKnownMethod,
    };
    use hao::prelude::{Module, ModuleKind, TargetRuntime};
    let mut module = Module::new("E", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let format = module
        .import_well_known_method(FormatExceptionMethod::NewMessage)
        .unwrap();
    assert!(format.is_ctor());
    assert!(matches!(
        format.well_known_method(),
        Some(WellKnownMethod::FormatException(_))
    ));
    let null = module
        .import_well_known_method(ArgumentNullExceptionMethod::NewInner)
        .unwrap();
    assert_eq!(null.method_sig().unwrap().params.len(), 2);

    // Every exception type's constructors read as one cross-type view, and back.
    use hao::dotnet::entries::well_known::{
        ExceptionConstructor, ExceptionConstructorKind, ExceptionMethod, SystemType,
    };
    let ctor = ExceptionConstructor::try_from(format.well_known_method().unwrap()).unwrap();
    assert_eq!(
        ctor,
        ExceptionConstructor {
            exception: SystemType::FormatException.into(),
            kind: ExceptionConstructorKind::NewMessage,
        }
    );
    assert_eq!(
        ctor.method(),
        Some(WellKnownMethod::FormatException(
            FormatExceptionMethod::NewMessage
        ))
    );
    // The argument exceptions' name-taking overloads: only on the types that
    // have them.
    use hao::dotnet::entries::well_known::ArgumentOutOfRangeExceptionMethod;
    let out_of_range = module
        .import_well_known_method(ArgumentOutOfRangeExceptionMethod::NewParamNameValueMessage)
        .unwrap();
    assert_eq!(out_of_range.method_sig().unwrap().params.len(), 3);
    let ctor = ExceptionConstructor::try_from(out_of_range.well_known_method().unwrap()).unwrap();
    assert_eq!(
        ctor,
        ExceptionConstructor {
            exception: SystemType::ArgumentOutOfRangeException.into(),
            kind: ExceptionConstructorKind::NewParamNameValueMessage,
        }
    );
    assert_eq!(
        ctor.method(),
        Some(WellKnownMethod::ArgumentOutOfRangeException(
            ArgumentOutOfRangeExceptionMethod::NewParamNameValueMessage
        ))
    );
    let missing = ExceptionConstructor {
        exception: SystemType::InvalidOperationException.into(),
        kind: ExceptionConstructorKind::NewParamNameMessage,
    };
    assert_eq!(missing.method(), None);

    let base = ExceptionConstructor::try_from(WellKnownMethod::Exception(ExceptionMethod::New));
    assert_eq!(base.map(|c| c.exception), Ok(SystemType::Exception.into()));

    // Exception types outside `System` share the same constructors.
    use hao::dotnet::entries::well_known::{
        KeyNotFoundExceptionMethod, SwitchExpressionExceptionMethod, SystemCollectionsGenericType,
        SystemRuntimeCompilerServicesType,
    };
    let key_not_found = module
        .import_well_known_method(KeyNotFoundExceptionMethod::NewMessage)
        .unwrap();
    let ctor = ExceptionConstructor::try_from(key_not_found.well_known_method().unwrap()).unwrap();
    assert_eq!(
        ctor.exception,
        SystemCollectionsGenericType::KeyNotFoundException.into()
    );
    assert_eq!(
        ctor.method(),
        Some(WellKnownMethod::KeyNotFoundException(
            KeyNotFoundExceptionMethod::NewMessage
        ))
    );
    let unmatched = module
        .import_well_known_method(SwitchExpressionExceptionMethod::NewUnmatchedValue)
        .unwrap();
    assert_eq!(
        ExceptionConstructor::try_from(unmatched.well_known_method().unwrap()),
        Ok(ExceptionConstructor {
            exception: SystemRuntimeCompilerServicesType::SwitchExpressionException.into(),
            kind: ExceptionConstructorKind::NewUnmatchedValue,
        })
    );
    assert!(ExceptionConstructor::try_from(WellKnownMethod::Exception(
        ExceptionMethod::GetMessage
    ))
    .is_err());
}

#[test]
fn overloads_resolve_by_parameter_types() {
    use hao::dotnet::entries::well_known::{ConvertMethod, MathMethod, WellKnownMethod};
    use hao::prelude::{Module, ModuleKind, TargetRuntime};
    let mut module = Module::new("O", ModuleKind::Dll, TargetRuntime::NetCore(9));
    // Same name, same arity, different parameter types: each token names its own row.
    for method in [
        MathMethod::MaxI32,
        MathMethod::MaxI64,
        MathMethod::MaxF64,
        MathMethod::MaxU32,
    ] {
        let token = module.import_well_known_method(method).unwrap();
        assert_eq!(
            token.well_known_method(),
            Some(WellKnownMethod::Math(method))
        );
    }
    // A named parameter type (`object`, `string`) tells overloads apart too.
    for method in [
        ConvertMethod::ToInt64Str,
        ConvertMethod::ToInt64Obj,
        ConvertMethod::ToInt64Base,
    ] {
        let token = module.import_well_known_method(method).unwrap();
        assert_eq!(
            token.well_known_method(),
            Some(WellKnownMethod::Convert(method))
        );
    }
}

#[test]
fn an_unlisted_overload_is_not_recognized_as_a_listed_one() {
    use hao::dotnet::entries::well_known::{MathMethod, SystemType, WellKnownMethod};
    use hao::dotnet::signature::{MethodSig, TypeSig};
    use hao::prelude::{Module, ModuleKind, TargetRuntime};
    let mut module = Module::new("O", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let native_int = TypeSig::Primitive(hao::dotnet::signature::PrimitiveType::I);
    // `Math.Abs(nint)` isn't in the catalog: it must not pass for `Abs(int)`.
    let abs_native = module
        .import_corlib_method(
            SystemType::Math,
            "Abs",
            MethodSig::new_static(native_int.clone(), vec![native_int]),
        )
        .unwrap();
    assert_eq!(abs_native.well_known_method(), None);
    // The name-only lookup still finds the first `Abs`.
    assert_eq!(
        WellKnownMethod::from_declaring_and_name(SystemType::Math.into(), "Abs"),
        Some(WellKnownMethod::Math(MathMethod::AbsI32))
    );
}

#[test]
fn reflection_emit_and_runtime_members_import_and_recognize() {
    use hao::dotnet::entries::well_known::{
        AssemblyMethod, ConstructorInfoMethod, DynamicILInfoMethod, DynamicMethodMethod,
        MethodBaseMethod, ThreadStaticAttributeMethod, TypeInitializationExceptionMethod,
        WellKnownMethod,
    };
    use hao::dotnet::entries::{MemberRefParent, ResolutionScope};
    use hao::prelude::{MemberToken, Module, ModuleKind, TargetRuntime};

    let mut module = Module::new("Emit", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let methods: Vec<WellKnownMethod> = [
        DynamicMethodMethod::New,
        DynamicMethodMethod::NewRestrictedSkipVisibility,
        DynamicMethodMethod::NewOwnerType,
        DynamicMethodMethod::NewOwnerModule,
        DynamicMethodMethod::GetILGenerator,
        DynamicMethodMethod::GetDynamicILInfo,
        DynamicMethodMethod::CreateDelegate,
        DynamicMethodMethod::CreateDelegateTarget,
        DynamicMethodMethod::Invoke,
    ]
    .map(WellKnownMethod::from)
    .into_iter()
    .chain(
        [
            DynamicILInfoMethod::SetCode,
            DynamicILInfoMethod::SetLocalSignature,
            DynamicILInfoMethod::SetExceptions,
            DynamicILInfoMethod::GetDynamicMethod,
            DynamicILInfoMethod::GetTokenForSignature,
            DynamicILInfoMethod::GetTokenForDynamicMethod,
            DynamicILInfoMethod::GetTokenForFieldHandle,
            DynamicILInfoMethod::GetTokenForFieldHandleInType,
            DynamicILInfoMethod::GetTokenForMethodHandle,
            DynamicILInfoMethod::GetTokenForMethodHandleInType,
            DynamicILInfoMethod::GetTokenForTypeHandle,
            DynamicILInfoMethod::GetTokenForString,
        ]
        .map(WellKnownMethod::from),
    )
    .chain([
        TypeInitializationExceptionMethod::New.into(),
        TypeInitializationExceptionMethod::GetTypeName.into(),
        ThreadStaticAttributeMethod::New.into(),
        MethodBaseMethod::Invoke.into(),
        MethodBaseMethod::InvokeWithBinder.into(),
        ConstructorInfoMethod::Invoke.into(),
        ConstructorInfoMethod::InvokeWithBinder.into(),
        AssemblyMethod::LoadBytes.into(),
        AssemblyMethod::GetEntryPoint.into(),
    ])
    .collect();
    for method in methods {
        let token = module.import_well_known_method(method).unwrap();
        // Each overload is recognized as itself, not a same-named sibling.
        assert_eq!(token.well_known_method(), Some(method), "{method:?}");
    }

    // DynamicMethod is referenced from the Lightweight facade on .NET.
    let token = module
        .import_well_known_method(DynamicMethodMethod::GetDynamicILInfo)
        .unwrap();
    let MemberToken::MemberRef(reference) = token else {
        panic!("a member reference");
    };
    let MemberRefParent::TypeRef(parent) = reference.get().parent.clone() else {
        panic!("a type reference parent");
    };
    let Some(ResolutionScope::AssemblyRef(assembly)) = parent.get().scope.clone() else {
        panic!("an assembly scope");
    };
    assert_eq!(assembly.get().name, "System.Reflection.Emit.Lightweight");
}

#[test]
fn binding_flags_include_do_not_wrap_exceptions() {
    use hao::dotnet::entries::well_known::BindingFlags;
    assert_eq!(BindingFlags::DO_NOT_WRAP_EXCEPTIONS.bits(), 0x0200_0000);
}

#[test]
fn primitive_char_convert_and_linq_overloads_round_trip() {
    use hao::dotnet::entries::well_known::{
        BooleanMethod, CharMethod, ConvertMethod, DoubleMethod, EnumerableMethod, Int16Method,
        SByteMethod, SingleMethod, UInt16Method, UInt64Method, WellKnownMethod,
    };
    use hao::dotnet::il::CallKind;
    use hao::dotnet::signature::TypeSig;
    use hao::prelude::{Module, ModuleKind, TargetRuntime};
    let mut module = Module::new("W", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let methods: [WellKnownMethod; 16] = [
        SByteMethod::TryParseStyles.into(),
        Int16Method::Parse.into(),
        UInt16Method::ToStringFormat.into(),
        UInt64Method::TryParse.into(),
        DoubleMethod::ParseStylesProvider.into(),
        DoubleMethod::IsNegative.into(),
        SingleMethod::IsNaN.into(),
        SingleMethod::TryParse.into(),
        BooleanMethod::TryParse.into(),
        CharMethod::IsPunctuationAt.into(),
        CharMethod::ConvertToUtf32.into(),
        ConvertMethod::ToSingleStr.into(),
        ConvertMethod::FromBase64CharArray.into(),
        ConvertMethod::ToBase64StringRange.into(),
        EnumerableMethod::SumInt64.into(),
        EnumerableMethod::SumDouble.into(),
    ];
    for method in methods {
        let token = module.import_well_known_method(method).unwrap();
        // Each overload is recognized as itself, not a same-named sibling.
        assert_eq!(token.well_known_method(), Some(method), "{method:?}");
    }

    // The generic Enumerable operators import as a MethodSpec of arity 1.
    for method in [
        EnumerableMethod::Contains,
        EnumerableMethod::ElementAtOrDefault,
        EnumerableMethod::LastOrDefault,
        EnumerableMethod::Skip,
        EnumerableMethod::Max,
    ] {
        let method = WellKnownMethod::from(method);
        assert_eq!(method.generic_param_count(), 1);
        let token = module
            .import_well_known_method_generic(method, &[], &[TypeSig::INT32])
            .unwrap();
        assert_eq!(token.well_known_method(), Some(method), "{method:?}");
    }

    // An instance method on a primitive calls with `call`, not `callvirt`.
    assert_eq!(
        WellKnownMethod::from(DoubleMethod::ToString).default_call_kind(),
        CallKind::Instance
    );
}
