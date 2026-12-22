#![cfg(feature = "coreclr")]

use hao::{
    dotnet::{
        entries::{
            well_known::SystemType, CustomAttribute, CustomAttributeCtor, CustomAttributeValue,
            Method, TypeDef,
        },
        il::{Instruction, MemberToken, MethodBody, OpCode},
        md::streams::tables_stream::{MethodFlags, TypeAttributes},
        module::{ModuleKind, TargetRuntime},
        signature::{MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::Runtime;

/// `static class Native.Exports { [UnmanagedCallersOnly] static int Add(int a, int b) => a + b; }`
fn exports_assembly(name: &str, runtime: TargetRuntime) -> Vec<u8> {
    let mut module = Module::new(name, ModuleKind::Dll, runtime);
    let object = module.corlib_type(SystemType::Object).unwrap();
    let attribute_name = "System.Runtime.InteropServices.UnmanagedCallersOnlyAttribute";
    let attribute = if let TargetRuntime::NetCore(major) = runtime {
        let version = hao::dotnet::entries::Version {
            major,
            ..Default::default()
        };
        module.add_assembly_ref((
            "System.Runtime.InteropServices",
            version,
            &runtime.framework_token()[..],
        ));
        module
            .import_type_from("System.Runtime.InteropServices", attribute_name)
            .unwrap()
    } else {
        module.corlib_type(attribute_name).unwrap()
    };
    let MemberToken::MemberRef(ctor) = module
        .import_method_on(
            &attribute,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap()
    else {
        unreachable!()
    };

    let exports = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "Native",
        "Exports",
        Some(object),
    ));
    let add = exports.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig,
        "Add",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
    ));
    let mut add = add.get_mut();
    add.custom_attributes.push(
        CustomAttribute::new(
            CustomAttributeCtor::MemberRef(ctor),
            &CustomAttributeValue::default(),
        )
        .unwrap(),
    );
    add.body = Some(MethodBody {
        instructions: vec![
            Instruction::ldarg(0),
            Instruction::ldarg(1),
            Instruction::simple(OpCode::Add),
            Instruction::ret(),
        ],
        ..Default::default()
    });
    drop(add);
    module.write().unwrap()
}

#[test]
fn call_generated_unmanaged_callers_only_method() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = Runtime::coreclr().unwrap();
    for (name, target) in [
        ("NativeExports", TargetRuntime::NetCore(8)),
        (
            "NativeExportsCoreLib",
            TargetRuntime::NetCoreImplementation(8),
        ),
    ] {
        runtime
            .load_assembly_bytes(name, &exports_assembly(name, target))
            .unwrap();
        let add = runtime
            .function_pointer(name, "Native.Exports", "Add")
            .unwrap();
        let add: extern "C" fn(i32, i32) -> i32 = unsafe { std::mem::transmute(add) };
        assert_eq!(add(40, 2), 42);
    }

    assert!(Runtime::coreclr()
        .unwrap()
        .function_pointer("NativeExports", "Native.Exports", "Missing")
        .is_err());
}

/// `static class Over.Picks` with `Pick<T>(int) => 1`, `Pick(int) => 2` and
/// `Pick(string) => 3`, in that order: the generic definition comes first,
/// as GodotSharp declares `GetChild<T>` before `GetChild`.
fn overloads_assembly() -> Vec<u8> {
    use hao::dotnet::{
        entries::{Entry, GenericParam},
        md::streams::tables_stream::GenericParamFlags,
        signature::SignatureFlags,
    };
    let mut module = Module::new("Overloads", ModuleKind::Dll, TargetRuntime::NetCore(8));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let picks = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "Over",
        "Picks",
        Some(object),
    ));
    let returns = |value: i32| MethodBody {
        instructions: vec![Instruction::ldc_i4(value), Instruction::ret()],
        ..Default::default()
    };
    let flags = MethodFlags::Public | MethodFlags::Static | MethodFlags::HideBySig;

    let mut generic_sig = MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]);
    generic_sig.flags |= SignatureFlags::GENERIC;
    generic_sig.generic_param_count = 1;
    let generic = picks.add_method(Method::new(flags, "Pick", generic_sig));
    generic
        .get_mut()
        .generic_params
        .push(Entry::new(GenericParam {
            number: 0,
            flags: GenericParamFlags::empty(),
            name: "T".into(),
            constraints: Vec::new(),
            custom_attributes: Vec::new(),
        }));
    generic.get_mut().body = Some(returns(1));

    let int = picks.add_method(Method::new(
        flags,
        "Pick",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
    ));
    int.get_mut().body = Some(returns(2));
    let string = picks.add_method(Method::new(
        flags,
        "Pick",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::STRING]),
    ));
    string.get_mut().body = Some(returns(3));
    // `Pair(int, int)` and `Pair(int, string)` differ in the second parameter only.
    for (second, value) in [(TypeSig::INT32, 4), (TypeSig::STRING, 5)] {
        let pair = picks.add_method(Method::new(
            flags,
            "Pair",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, second]),
        ));
        pair.get_mut().body = Some(returns(value));
    }
    drop((generic, int, string));
    module.write().unwrap()
}

#[test]
fn find_method_skips_generic_definitions_and_matches_the_first_param() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = Runtime::coreclr().unwrap();
    runtime
        .load_assembly_bytes("Overloads", &overloads_assembly())
        .unwrap();

    // The generic `Pick<T>(int)` comes first but can't be prepared; the
    // lookup skips it for `Pick(int)`.
    let pick_int = runtime
        .find_method_from_loaded("Overloads", "Over.Picks", "Pick", 1)
        .expect("Pick(int) despite Pick<T>(int) before it");
    let pick_int: extern "C" fn(i32) -> i32 = unsafe { std::mem::transmute(pick_int) };
    assert_eq!(pick_int(0), 2);

    // The first parameter's type picks between same-count overloads.
    let by_int = runtime
        .find_method_from_loaded_typed("Overloads", "Over.Picks", "Pick", 1, "System.Int32")
        .unwrap();
    let by_string = runtime
        .find_method_from_loaded_typed("Overloads", "Over.Picks", "Pick", 1, "System.String")
        .unwrap();
    assert_eq!(by_int as usize, pick_int as usize);
    assert_ne!(by_string, by_int);
    assert!(runtime
        .find_method_from_loaded_typed("Overloads", "Over.Picks", "Pick", 1, "System.Double")
        .is_err());

    // The whole parameter list picks between overloads that share a first
    // parameter; C# aliases name the same types.
    let pair = |params: &[&str]| {
        runtime
            .find_method_from_loaded_sig("Overloads", "Over.Picks", "Pair", params)
            .map(|pointer| {
                let pair: extern "C" fn(i32, usize) -> i32 =
                    unsafe { std::mem::transmute(pointer) };
                pair(0, 0)
            })
    };
    assert_eq!(pair(&["System.Int32", "System.Int32"]).unwrap(), 4);
    assert_eq!(pair(&["System.Int32", "System.String"]).unwrap(), 5);
    assert_eq!(pair(&["int", "string"]).unwrap(), 5);
    assert!(pair(&["System.Int32", "System.Double"]).is_err());
    assert!(
        pair(&["System.Int32"]).is_err(),
        "one type is not the whole list"
    );
}

/// The loader's `Enumerate` helper is now built with `List<object>` (newobj +
/// generic `Add`/`ToArray` callvirts). JIT-compiling it proves that
/// generic-instance IL is valid.
#[test]
fn loader_enumerate_with_generic_list_jits() {
    let runtime = Runtime::coreclr().unwrap();
    runtime.warm_enumerate().unwrap();
}

/// A lookup that found nothing is answered from memory until the runtime
/// loads another assembly; it has to be looked up again after that.
#[test]
fn a_method_missing_before_its_assembly_loads_is_found_after() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = Runtime::coreclr().unwrap();
    let name = "LoadedLater";
    let find = || runtime.find_method_from_loaded(name, "Native.Exports", "Add", 2);
    for _ in 0..3 {
        assert!(matches!(find(), Err(hao_runtime::Error::NotFound(_))));
    }
    runtime
        .load_assembly_bytes(
            name,
            &exports_assembly(name, TargetRuntime::NetCoreImplementation(8)),
        )
        .unwrap();
    find().expect("the method is there once its assembly is loaded");
    // The method that still isn't there stays missing across further loads.
    let missing = || runtime.find_method_from_loaded(name, "Native.Exports", "Subtract", 2);
    assert!(missing().is_err());
    let other = "LoadedLaterStill";
    runtime
        .load_assembly_bytes(
            other,
            &exports_assembly(other, TargetRuntime::NetCoreImplementation(8)),
        )
        .unwrap();
    assert!(missing().is_err());
}

/// Field offsets are read from the runtime's field descriptors; these corlib
/// fields have a layout known independently (a string's length directly
/// follows its header; a list holds its array, then its count).
#[test]
fn field_offset_matches_known_corlib_layouts() {
    if hao_runtime::find_dotnet_root().is_none() {
        eprintln!("skipping: .NET is not installed");
        return;
    }
    let runtime = Runtime::coreclr().unwrap();
    let corlib = "System.Private.CoreLib";
    let pointer = std::mem::size_of::<usize>();

    assert_eq!(
        runtime
            .field_offset(corlib, "System.String", "_stringLength")
            .unwrap(),
        pointer
    );
    let list = "System.Collections.Generic.List`1";
    assert_eq!(
        runtime.field_offset(corlib, list, "_items").unwrap(),
        pointer
    );
    assert_eq!(
        runtime.field_offset(corlib, list, "_size").unwrap(),
        2 * pointer
    );

    // A static field has no place in an object; a missing one isn't found.
    assert!(runtime
        .field_offset(corlib, "System.String", "Empty")
        .is_err());
    assert!(runtime
        .field_offset(corlib, "System.String", "_noSuchField")
        .is_err());
}
