//! `import { .. }` entries in `managed_body!` and `dotnet_class!` resolve
//! through the type and method registries: a type lands in the assembly the
//! registry places it in (scoped to its enclosing type when nested), and a
//! method from any `MethodRegistry` takes that registry's call kind.

use hao::dotnet::entries::well_known::{
    ListNestedType, RegistryImport, SystemCollectionsType, SystemType,
};
use hao::dotnet::entries::{ResolutionScope, TypeDefOrRef};
use hao::dotnet::il::{CallKind, MemberToken, OpCode, Operand};
use hao::dotnet::module::{ModuleKind, TargetRuntime};
use hao::dotnet::signature::TypeSig;
use hao::Module;

fn test_module() -> Module {
    Module::new("ImportTest", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

/// The assembly a type reference resolves in, following nesting outward.
fn home_assembly(ty: &TypeDefOrRef) -> String {
    let TypeDefOrRef::TypeRef(r) = ty else {
        panic!("expected a TypeRef, got {ty:?}");
    };
    match r.get().scope.clone() {
        Some(ResolutionScope::AssemblyRef(a)) => a.get().name.clone(),
        Some(ResolutionScope::TypeRef(outer)) => home_assembly(&TypeDefOrRef::TypeRef(outer)),
        other => panic!("unexpected scope {other:?}"),
    }
}

/// The type token a `ldtoken`/`box`-style instruction carries.
fn token_type(op: &Operand) -> TypeDefOrRef {
    match op {
        Operand::Token(MemberToken::TypeRef(t)) => TypeDefOrRef::TypeRef(t.clone()),
        other => panic!("expected a type token, got {other:?}"),
    }
}

#[test]
fn type_imports_resolve_like_the_registry() {
    let mut module = test_module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            type Con = SystemType::Console;
            type Handle = SystemType::RuntimeMethodHandle;
            type Enumerator = ListNestedType::Enumerator;
            class SystemCollectionsType::Hashtable;
        }
        params(),
        result: (),
        body {
            raw |e| {
                e.ldtoken(MemberToken::from(Con.type_def_or_ref().unwrap().clone()));
                e.ldtoken(MemberToken::from(Hashtable.type_def_or_ref().unwrap().clone()));
                // A registry value type imports as `valuetype` without being told.
                assert!(matches!(Handle, TypeSig::ValueType(_)), "{Handle:?}");
                e.ldtoken(MemberToken::from(Enumerator.type_def_or_ref().unwrap().clone()));
            }
        }
    }
    .unwrap();
    let tokens: Vec<TypeDefOrRef> = body
        .instructions
        .iter()
        .filter(|i| i.opcode == OpCode::Ldtoken)
        .map(|i| token_type(&i.operand))
        .collect();
    let mut expected_module = test_module();
    for (got, want) in tokens.iter().zip([
        RegistryImport::import_into(SystemType::Console, &mut expected_module),
        RegistryImport::import_into(SystemCollectionsType::Hashtable, &mut expected_module),
    ]) {
        let want = want.unwrap();
        let want = want.type_def_or_ref().unwrap();
        assert_eq!(got.full_name(), want.full_name());
        assert_eq!(home_assembly(got), home_assembly(want));
    }
    assert_eq!(home_assembly(&tokens[0]), "System.Console");
    // A nested type is scoped to its enclosing type, not a flat corlib name.
    assert_eq!(
        tokens[2].full_name(),
        "System.Collections.Generic.List`1/Enumerator"
    );
}

/// A method registry for a type the test defines: `Probe::Ping` is instance on a
/// reference type (callvirt by the registry's rule), `Probe::Make` static.
#[derive(hao::TypeRegistry, Debug, Clone, Copy, PartialEq, Eq)]
#[registry(namespace = "Probe", assembly = "ProbeLib")]
enum ProbeType {
    Probe,
}

#[derive(hao::MethodRegistry, Debug, Clone, Copy, PartialEq, Eq)]
#[registry(on = ProbeType::Probe)]
enum ProbeMethod {
    #[sig(instance "Ping" (i32) -> i32)]
    Ping,
    #[sig(static "Make" () -> object)]
    Make,
}

#[test]
fn custom_registry_methods_import_flat_and_grouped() {
    let mut module = test_module();
    let body = hao::managed_body! {
        module: &mut module,
        import {
            make = ProbeMethod::Make;
            instance ping_direct = ProbeMethod::Ping;
            class ProbeType::Probe { ProbeMethod::Ping }
        }
        params(n: i32),
        result: i32 = 0,
        body {
            let p: Probe = make();
            let a: i32 = p.Ping(n);
            let b: i32 = p.ping_direct(a);
            result = b;
        }
    }
    .unwrap();
    let calls: Vec<OpCode> = body
        .instructions
        .iter()
        .map(|i| i.opcode)
        .filter(|op| matches!(op, OpCode::Call | OpCode::Callvirt))
        .collect();
    // Make: static call; grouped Ping: the registry's callvirt; the flat import
    // with an explicit `instance` kind: call.
    assert_eq!(calls, [OpCode::Call, OpCode::Callvirt, OpCode::Call]);

    let ping = RegistryImport::import_into(ProbeMethod::Ping, &mut test_module()).unwrap();
    assert_eq!(ping.kind, CallKind::Virtual);
}

#[test]
fn class_level_imports_use_the_registry_too() {
    let mut module = test_module();
    hao::dotnet_class! { &mut module =>
        static class "Demo".Uses {
            import {
                type Con = SystemType::Console;
                class ProbeType::Probe { ProbeMethod::Make }
            }
            fn Run() -> object = managed {
                body {
                    let p: object = Probe.Make();
                    return p;
                },
            };
        }
    }
    .unwrap();
    let console = module
        .type_refs
        .iter()
        .find(|r| r.get().name == "Console")
        .cloned()
        .expect("Console referenced");
    assert_eq!(
        home_assembly(&TypeDefOrRef::TypeRef(console)),
        "System.Console"
    );
}
