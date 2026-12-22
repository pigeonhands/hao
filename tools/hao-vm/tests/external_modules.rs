//! Members of another assembly: with [`Host::external`] set, a call into a
//! loaded dependency runs that method's IL and its fields are read and
//! written; without it, such a call stays unmodeled.

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::il::{Emitter, OpCode};
use hao::dotnet::module::resolver::{AssemblyLoadResult, AssemblyResolver};
use hao::prelude::well_known::ObjectMethod;
use hao::prelude::*;
use hao::sync::Shared;
use hao_vm::{Host, LoadedDependencies, Run, StaticStore, Value, VmOptions};

/// Hands out in-memory modules by assembly name.
#[derive(Debug)]
struct InMemory(Vec<(&'static str, Shared<Module>)>);

impl AssemblyResolver for InMemory {
    fn load(&mut self, assembly: &AssemblyRef) -> hao::error::Result<AssemblyLoadResult> {
        let found = self.0.iter().find(|(name, _)| *name == assembly.name);
        Ok(match found {
            Some((_, module)) => AssemblyLoadResult::Loaded(module.clone()),
            None => AssemblyLoadResult::Ignore,
        })
    }
}

/// A resolver that knows the engine alone.
#[allow(non_snake_case)]
fn Engine(engine: Shared<Module>) -> InMemory {
    InMemory(vec![("Engine", engine)])
}

/// Engine.dll:
/// ```text
/// public class Node {
///     public static int Count;
///     public int Id;
///     public Node(int id) { Id = id; Count = Count + 1; }
///     public virtual int Scale(int x) => x * Id;
///     public static int Twice(int x) => x + x;
///     public static extern int Native(int x);   // an internal call: no IL
/// }
/// ```
fn engine() -> Module {
    let mut engine = Module::new("Engine", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let node = engine.add_type(TypeDef::new(TypeAttributes::Public, "Engine", "Node", None));
    let count = node.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Count",
        FieldSig::new(TypeSig::INT32),
    ));
    let id = node.add_field(Field::new(
        FieldFlags::Public,
        "Id",
        FieldSig::new(TypeSig::INT32),
    ));
    let object_ctor = engine.import_well_known_method(ObjectMethod::Ctor).unwrap();
    let stored = id.clone();
    node.add_method(
        Method::new_ctor(vec![TypeSig::INT32]).with_body(Emitter::build(move |e| {
            e.ldarg(0).call(object_ctor);
            e.ldarg(0).ldarg(1).stfld(stored);
            e.ldsfld(count.clone())
                .ldc_i4(1)
                .op(OpCode::Add)
                .stsfld(count)
                .ret();
        })),
    );
    node.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Virtual | MethodFlags::NewSlot,
            "Scale",
            MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(move |e| {
            e.ldarg(1).ldarg(0).ldfld(id).op(OpCode::Mul).ret();
        })),
    );
    let int_to_int = || MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]);
    node.add_method(
        Method::public_static("Twice", int_to_int()).with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(0).op(OpCode::Add).ret();
        })),
    );
    node.add_method(Method::public_static("Native", int_to_int()));
    engine
}

/// The references Game.dll makes into Engine.dll.
struct EngineRefs {
    node: TypeDefOrRef,
    constructor: MemberToken,
    scale: MemberToken,
    twice: MemberToken,
    native: MemberToken,
    id: MemberToken,
    count: MemberToken,
}

fn game() -> (Module, EngineRefs) {
    let mut game = Module::new("Game", ModuleKind::Dll, TargetRuntime::NetCore(9));
    game.add_assembly_ref("Engine");
    let node = game.import_type_from("Engine", "Engine.Node").unwrap();
    let int_to_int = || MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]);
    let mut method =
        |name: &str, signature: MethodSig| game.import_method_on(&node, name, signature).unwrap();
    let constructor = method(
        ".ctor",
        MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::INT32]),
    );
    let scale = method(
        "Scale",
        MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
    );
    let twice = method("Twice", int_to_int());
    let native = method("Native", int_to_int());
    let id = game
        .import_field_on(&node, "Id", FieldSig::new(TypeSig::INT32))
        .unwrap();
    let count = game
        .import_field_on(&node, "Count", FieldSig::new(TypeSig::INT32))
        .unwrap();
    let refs = EngineRefs {
        node,
        constructor,
        scale,
        twice,
        native,
        id,
        count,
    };
    (game, refs)
}

fn entry(game: &mut Module, body: impl FnOnce(&mut Emitter) + 'static) -> Entry<Method> {
    let holder = game.add_static_class("Game", "Holder").unwrap();
    holder.add_method(
        Method::public_static("Run", MethodSig::new_static(TypeSig::INT32, vec![]))
            .with_body(Emitter::build(body)),
    )
}

fn run(method: &Entry<Method>, host: Host<'_>) -> Option<Value> {
    let mut statics = StaticStore::new();
    let options = VmOptions {
        host,
        // A static reads as its default once its type is initialized.
        init_types: true,
        ..VmOptions::default()
    };
    Run::method(method)
        .statics(&mut statics)
        .options(options)
        .reported()
        .ok()
        .and_then(|(value, _)| value)
}

fn with_dependencies() -> Host<'static> {
    Host {
        external: Some(&LoadedDependencies::LIBRARIES),
        ..Host::default()
    }
}

#[test]
fn a_class_deriving_from_another_assemblys_runs_that_assemblys_code() {
    // class Player : Node { public Player() : base(7) {} }
    // var p = new Player();
    // return p.Scale(3) + Node.Twice(2) + p.Id + Node.Count;   // 21 + 4 + 7 + 1
    let (mut game, engine_refs) = game();
    let EngineRefs {
        node,
        constructor: base_constructor,
        scale,
        twice,
        id,
        count,
        ..
    } = engine_refs;
    let player = game.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Game",
        "Player",
        Some(node),
    ));
    let constructor =
        player.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(move |e| {
            e.ldarg(0).ldc_i4(7).call(base_constructor).ret();
        })));
    let method = entry(&mut game, move |e| {
        let p = e.declare_local(TypeSig::Class(TypeDefOrRef::TypeDef(player)));
        e.newobj(constructor).stloc(p);
        e.ldloc(p).ldc_i4(3).callvirt(scale);
        e.ldc_i4(2).call(twice).op(OpCode::Add);
        e.ldloc(p).ldfld(id).op(OpCode::Add);
        e.ldsfld(count).op(OpCode::Add).ret();
    });

    // The engine isn't loaded: its constructor is an unmodeled call.
    assert_eq!(run(&method, with_dependencies()), None);

    game.load_dependencies(&mut Engine(Shared::new(engine())))
        .unwrap();
    // Loaded, but the host didn't ask for its code to run.
    assert_eq!(run(&method, Host::default()), None);
    assert_eq!(run(&method, with_dependencies()), Some(Value::I32(33)));
}

#[test]
fn an_object_of_another_assemblys_type_is_built_by_its_constructor() {
    // var n = new Node(5); n.Id = n.Id + 1; return n.Scale(4);   // 24
    let (mut game, engine_refs) = game();
    let EngineRefs {
        node,
        constructor,
        scale,
        id,
        ..
    } = engine_refs;
    let method = entry(&mut game, move |e| {
        let n = e.declare_local(TypeSig::Class(node));
        e.ldc_i4(5).newobj(constructor).stloc(n);
        e.ldloc(n)
            .ldloc(n)
            .ldfld(id.clone())
            .ldc_i4(1)
            .op(OpCode::Add)
            .stfld(id);
        e.ldloc(n).ldc_i4(4).callvirt(scale).ret();
    });
    game.load_dependencies(&mut Engine(Shared::new(engine())))
        .unwrap();
    assert_eq!(run(&method, with_dependencies()), Some(Value::I32(24)));
}

#[test]
fn a_method_with_no_il_stays_an_unmodeled_call() {
    // return Node.Twice(4) + (Node.Native(1) == 0 ? 0 : 0);   // 8
    let (mut game, engine_refs) = game();
    let EngineRefs { twice, native, .. } = engine_refs;
    let method = entry(&mut game, move |e| {
        e.ldc_i4(1).call(native).pop();
        e.ldc_i4(4).call(twice).ret();
    });
    game.load_dependencies(&mut Engine(Shared::new(engine())))
        .unwrap();
    assert_eq!(run(&method, with_dependencies()), Some(Value::I32(8)));
}

#[test]
fn the_base_class_librarys_own_code_runs_only_when_asked() {
    // System.Runtime.dll (a stand-in): class Sample { static int Five() => 5; }
    let mut runtime = Module::new("System.Runtime", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let sample = runtime.add_type(TypeDef::new(
        TypeAttributes::Public,
        "System",
        "Sample",
        None,
    ));
    let five = || MethodSig::new_static(TypeSig::INT32, vec![]);
    sample.add_method(
        Method::public_static("Five", five()).with_body(Emitter::build(|e| {
            e.ldc_i4(5).ret();
        })),
    );

    let mut game = Module::new("Game", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let sample = game
        .import_type_from("System.Runtime", "System.Sample")
        .unwrap();
    let five = game.import_method_on(&sample, "Five", five()).unwrap();
    let method = entry(&mut game, move |e| {
        e.call(five).ret();
    });
    game.load_dependencies(&mut InMemory(vec![(
        "System.Runtime",
        Shared::new(runtime),
    )]))
    .unwrap();

    // The BCL is modeled, not run: an unmodeled member's result is unknown.
    assert_eq!(run(&method, with_dependencies()), None);
    let all = Host {
        external: Some(&LoadedDependencies::ALL),
        ..Host::default()
    };
    assert_eq!(run(&method, all), Some(Value::I32(5)));
}
