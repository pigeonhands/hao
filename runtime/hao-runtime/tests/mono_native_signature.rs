#![cfg(feature = "mono")]
#![cfg(target_pointer_width = "64")]

//! `Runtime::native_signature` on Mono: what the runtime says of a method by
//! its code is what hao reads from its metadata, apart from where the two
//! runtimes differ. Passes without running anything where Mono is not
//! installed.

mod common;

use common::declared_structs::{
    add_method, assert_same_signature, by_value, declare_struct, declared_structs, CLASS,
};
use hao::{
    dotnet::{
        md::streams::tables_stream::TypeAttributes,
        module::{ModuleKind, TargetRuntime},
        signature::TypeSig,
    },
    Module,
};
use hao_runtime::{MonoOptions, Runtime};
use native::{DataModel, Struct, Type};

fn runtime() -> Option<Runtime> {
    match Runtime::mono(&MonoOptions::default()) {
        Ok(runtime) => Some(runtime),
        Err(error) => {
            eprintln!("skipping: {error}");
            None
        }
    }
}

#[test]
fn a_method_is_described_as_its_metadata_says() {
    let Some(runtime) = runtime() else { return };
    let declared = declared_structs("Declared", TargetRuntime::NetFramework, false);
    runtime.load_module(&declared.module).unwrap();
    for method in &declared.methods {
        let method = method.get();
        let code = runtime
            .method_pointer("Declared", &format!("Declared.{CLASS}"), &method.name)
            .unwrap() as usize;
        let described = runtime
            .native_signature(code)
            .unwrap_or_else(|error| panic!("{}: {error}", method.name));
        let from_metadata = method.native_signature().unwrap();
        assert_same_signature(&method.name, &described, &from_metadata);
    }
}

/// ```csharp
/// public struct Holder { byte tag; object item; long id; }
/// [StructLayout(LayoutKind.Auto)] public struct Auto { byte a; long b; short c; }
/// public static class Methods {
///     public static void TakeHolder(Holder h);
///     public static void TakeAuto(Auto a);
///     public static Large Named(string name);
///     public static Large Numbered(int index);
///     public static Large Behind(ref int index);
///     public static ref short Slot(int index);
///     public static void Overloaded(int id, float x);
///     public static void Overloaded(string name, float x);
/// }
/// ```
fn mono_methods() -> Module {
    let mut module = Module::new("OnMono", ModuleKind::Dll, TargetRuntime::NetFramework);
    let mut add_struct = |name: &str, layout, fields: [TypeSig; 3]| {
        let fields = fields.map(|field| (field, None));
        by_value(&declare_struct(&mut module, name, layout, (0, 0), &fields))
    };
    let sequential = TypeAttributes::SequentialLayout;
    let holder = [TypeSig::BYTE, TypeSig::OBJECT, TypeSig::INT64];
    let holder = add_struct("Holder", sequential, holder);
    let auto = [TypeSig::BYTE, TypeSig::INT64, TypeSig::INT16];
    let auto = add_struct("Auto", TypeAttributes::AutoLayout, auto);
    let large = add_struct("Large", sequential, [const { TypeSig::INT64 }; 3]);
    let class = module.add_static_class("OnMono", CLASS).unwrap();
    let add = |name: &str, returns, params| {
        add_method(&class, name, returns, params);
    };
    add("TakeHolder", TypeSig::VOID, vec![holder]);
    add("TakeAuto", TypeSig::VOID, vec![auto]);
    add("Named", large.clone(), vec![TypeSig::STRING]);
    add("Numbered", large.clone(), vec![TypeSig::INT32]);
    let int_ref = TypeSig::ByRef(Box::new(TypeSig::INT32));
    add("Behind", large, vec![int_ref]);
    let short_ref = TypeSig::ByRef(Box::new(TypeSig::INT16));
    add("Slot", short_ref, vec![TypeSig::INT32]);
    let id = vec![TypeSig::INT32, TypeSig::FLOAT32];
    add("Overloaded", TypeSig::VOID, id);
    let name = vec![TypeSig::STRING, TypeSig::FLOAT32];
    add("Overloaded", TypeSig::VOID, name);
    module
}

#[test]
fn what_only_mono_knows_is_asked_of_it() {
    let Some(runtime) = runtime() else { return };
    runtime.load_module(&mono_methods()).unwrap();
    let code = |name| {
        runtime
            .method_pointer("OnMono", "OnMono.Methods", name)
            .unwrap() as usize
    };
    let signature = |name| runtime.native_signature(code(name)).unwrap();

    // The fields are where Mono put them.
    for (method, ty) in [("TakeHolder", "OnMono.Holder"), ("TakeAuto", "OnMono.Auto")] {
        let signature = signature(method);
        let [Type::Struct(taken)] = signature.args() else {
            panic!("{signature:?}");
        };
        let header = 2 * size_of::<usize>();
        let offsets = ["f0", "f1", "f2"]
            .map(|field| runtime.field_offset("OnMono", ty, field).unwrap() - header);
        assert_eq!(taken.layout(DataModel::host()).offsets, offsets, "{ty}");
    }

    // An object goes before the pointer to return a struct through.
    let large = Struct::builder()
        .fields([Type::I64, Type::I64, Type::I64])
        .build();
    for (method, before) in [("Named", true), ("Numbered", false), ("Behind", false)] {
        let signature = signature(method);
        assert_eq!(signature.this_before_hidden_return(), before, "{method}");
        assert_eq!(signature.ret(), &Type::from(large.clone()));
    }

    assert_eq!(signature("Slot").ret(), &Type::Pointer);
    assert_eq!(
        runtime.returned_ref_type(code("Slot")).unwrap(),
        Some(Type::I16)
    );
    assert_eq!(runtime.returned_ref_type(code("Named")).unwrap(), None);

    for (parameters, first) in [
        (["int", "float"], Type::I32),
        (["string", "float"], Type::Pointer),
    ] {
        let code = runtime
            .find_method_from_loaded_sig("OnMono", "OnMono.Methods", "Overloaded", &parameters)
            .unwrap() as usize;
        let signature = runtime.native_signature(code).unwrap();
        assert_eq!(signature.args(), [first, Type::F32]);
    }

    let outside = runtime.native_signature(&runtime as *const Runtime as usize);
    assert!(
        matches!(outside, Err(hao_runtime::Error::NotFound(_))),
        "{outside:?}"
    );
}
