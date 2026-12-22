//! Members of another assembly: with [`Host::external`] set, a call into a
//! loaded dependency runs that method's IL and its fields are read and
//! written; without it, such a call stays unmodeled.

use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::il::{Emitter, OpCode};
use hao::dotnet::module::resolver::{AssemblyLoadResult, AssemblyResolver};
use hao::prelude::well_known::ObjectMethod;
use hao::prelude::*;
use hao::sync::Shared;
use hao_vm::{
    Host, Impurity, LoadedDependencies, Purity, Run, RunCache, StaticStore, Value, Vm, VmError,
    VmOptions,
};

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
///     public static void Fill(int[] cells) { cells[0] = 7; }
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
    node.add_method(
        Method::public_static("Fill", fill_signature()).with_body(Emitter::build(|e| {
            e.ldarg(0).ldc_i4(0).ldc_i4(7).op(OpCode::Stelem_I4).ret();
        })),
    );
    engine
}

fn fill_signature() -> MethodSig {
    MethodSig::new_static(
        TypeSig::VOID,
        vec![TypeSig::SzArray(Box::new(TypeSig::INT32))],
    )
}

/// The references Game.dll makes into Engine.dll.
struct EngineRefs {
    node: TypeDefOrRef,
    constructor: MemberToken,
    scale: MemberToken,
    twice: MemberToken,
    native: MemberToken,
    fill: MemberToken,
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
    let fill = method("Fill", fill_signature());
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
        fill,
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

/// Runs `method` on `args` as a run whose value may depend on nothing but
/// them, with the engine's code available.
fn run_arguments_only(method: &Entry<Method>, args: &[Value]) -> Result<Value, VmError> {
    let options = VmOptions {
        host: with_dependencies(),
        init_types: true,
        purity: Purity::ArgumentsOnly,
        ..VmOptions::default()
    };
    Run::method(method)
        .args(args)
        .statics(&mut StaticStore::new())
        .options(options)
        .explained()
}

fn impurity(outcome: Result<Value, VmError>) -> Impurity {
    match outcome {
        Err(VmError::Impure(impurity)) => impurity,
        other => panic!("expected an impure run, got {other:?}"),
    }
}

#[test]
fn an_arguments_only_run_runs_another_assemblys_pure_code() {
    // return Node.Twice(4);
    let (mut game, engine_refs) = game();
    let twice = engine_refs.twice;
    let method = entry(&mut game, move |e| {
        e.ldc_i4(4).call(twice).ret();
    });
    game.load_dependencies(&mut Engine(Shared::new(engine())))
        .unwrap();
    assert_eq!(run_arguments_only(&method, &[]).ok(), Some(Value::I32(8)));
}

#[test]
fn an_arguments_only_run_refuses_another_assemblys_mutable_static() {
    // return Node.Count;
    let (mut game, engine_refs) = game();
    let count = engine_refs.count;
    let method = entry(&mut game, move |e| {
        e.ldsfld(count).ret();
    });
    game.load_dependencies(&mut Engine(Shared::new(engine())))
        .unwrap();
    assert_eq!(
        impurity(run_arguments_only(&method, &[])),
        Impurity::StaticRead("Engine.Node::Count".into())
    );
}

#[test]
fn an_arguments_only_run_refuses_a_write_to_another_assemblys_static() {
    // Node.Count = 5; return 1;
    let (mut game, engine_refs) = game();
    let count = engine_refs.count;
    let method = entry(&mut game, move |e| {
        e.ldc_i4(5).stsfld(count).ldc_i4(1).ret();
    });
    game.load_dependencies(&mut Engine(Shared::new(engine())))
        .unwrap();
    assert_eq!(
        impurity(run_arguments_only(&method, &[])),
        Impurity::StaticWrite("Engine.Node::Count".into())
    );
}

#[test]
fn an_arguments_only_run_refuses_a_static_touched_by_another_assemblys_code() {
    // return new Node(5).Id;   // the constructor counts instances in a static
    let (mut game, engine_refs) = game();
    let EngineRefs {
        constructor, id, ..
    } = engine_refs;
    let method = entry(&mut game, move |e| {
        e.ldc_i4(5).newobj(constructor).ldfld(id).ret();
    });
    game.load_dependencies(&mut Engine(Shared::new(engine())))
        .unwrap();
    assert_eq!(
        impurity(run_arguments_only(&method, &[])),
        Impurity::StaticRead("Engine.Node::Count".into())
    );
}

#[test]
fn an_arguments_only_run_refuses_another_assemblys_write_to_an_argument() {
    // static int First(int[] cells) { Node.Fill(cells); return cells[0]; }
    let (mut game, engine_refs) = game();
    let fill = engine_refs.fill;
    let holder = game.add_static_class("Game", "Holder").unwrap();
    let method = holder.add_method(
        Method::public_static(
            "First",
            MethodSig::new_static(
                TypeSig::INT32,
                vec![TypeSig::SzArray(Box::new(TypeSig::INT32))],
            ),
        )
        .with_body(Emitter::build(move |e| {
            e.ldarg(0).call(fill);
            e.ldarg(0).ldc_i4(0).op(OpCode::Ldelem_I4).ret();
        })),
    );
    game.load_dependencies(&mut Engine(Shared::new(engine())))
        .unwrap();

    let cells = [Value::array(None, vec![Value::I32(1)])];
    assert_eq!(
        impurity(run_arguments_only(&method, &cells)),
        Impurity::HeapWrite
    );
    // The caller's array is as it was.
    let options = VmOptions {
        host: with_dependencies(),
        ..VmOptions::default()
    };
    let permissive = Run::method(&method).args(&cells).options(options).value();
    assert_eq!(permissive, Some(Value::I32(7)));
}

#[test]
fn a_sandbox_has_no_way_into_another_assemblys_code() {
    // return Node.Twice(4);   and   return new Node(5).Id;
    let (mut game, engine_refs) = game();
    let EngineRefs {
        constructor,
        twice,
        id,
        ..
    } = engine_refs;
    let holder = game.add_static_class("Game", "Holder").unwrap();
    let int = || MethodSig::new_static(TypeSig::INT32, vec![]);
    let calls = holder.add_method(
        Method::public_static("Calls", int()).with_body(Emitter::build(move |e| {
            e.ldc_i4(4).call(twice).ret();
        })),
    );
    let builds = holder.add_method(Method::public_static("Builds", int()).with_body(
        Emitter::build(move |e| {
            e.ldc_i4(5).newobj(constructor).ldfld(id).ret();
        }),
    ));
    game.load_dependencies(&mut Engine(Shared::new(engine())))
        .unwrap();

    let sandbox = Vm::sandbox();
    let run = |method: &Entry<Method>| {
        let options = VmOptions {
            host: with_dependencies(),
            vm: Some(&sandbox),
            ..VmOptions::default()
        };
        Run::method(method).options(options).explained()
    };
    assert!(matches!(
        run(&calls),
        Err(VmError::MissingCapability(OpCode::Call))
    ));
    assert!(matches!(
        run(&builds),
        Err(VmError::MissingCapability(OpCode::Newobj))
    ));
    let body = calls.get().body.clone().unwrap();
    assert_eq!(sandbox.can_run(&body), Err(OpCode::Call));
}

#[test]
fn a_shared_cache_looks_members_up_again_under_another_hook() {
    // return Node.Twice(4);
    let (mut game, engine_refs) = game();
    let twice = engine_refs.twice;
    let method = entry(&mut game, move |e| {
        e.ldc_i4(4).call(twice).ret();
    });
    game.load_dependencies(&mut Engine(Shared::new(engine())))
        .unwrap();

    let mut cache = RunCache::new();
    let mut run = |host: Host<'_>| {
        let options = VmOptions {
            host,
            ..VmOptions::default()
        };
        Run::method(&method)
            .options(options)
            .caches(&mut cache)
            .value()
    };
    assert_eq!(run(Host::default()), None);
    assert_eq!(run(with_dependencies()), Some(Value::I32(8)));
    assert_eq!(run(Host::default()), None);
}
