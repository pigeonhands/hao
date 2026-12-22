//! `VmOptions::record_statics`: a run's report lists the statics it read and
//! the types it used.

use hao::dotnet::il::{Emitter, Instruction, OpCode, Operand};
use hao::prelude::*;
use hao_vm::{
    Impurity, Initialization, Purity, Run, StaticField, StaticStore, TypeUsed, TypeUses, Value,
    VmError, VmOptions, VmReport,
};

struct Fixture {
    _module: Module,
    config: Entry<TypeDef>,
    app: Entry<TypeDef>,
    level: Entry<Field>,
    scale: Entry<Field>,
    entry: Entry<Method>,
}

/// ```text
/// static class Config { public static int Level; static Config() { Level = 4; } }
/// static class App {
///     public static int Scale;
///     static int Scaled() => Config.Level * Scale;
///     static int Entry() => Scaled() + Config.Level;
/// }
/// ```
fn fixture() -> Fixture {
    let mut module = Module::new("Used", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let int_static = |owner: &Entry<TypeDef>, name: &str| {
        owner.add_field(Field::new(
            FieldFlags::Public | FieldFlags::Static,
            name,
            FieldSig::new(TypeSig::INT32),
        ))
    };
    let config = module.add_static_class("Used", "Config").unwrap();
    let level = int_static(&config, "Level");
    let stored = level.clone();
    config.add_method(Method::new_cctor().with_body(Emitter::build(|e| {
        e.ldc_i4(4).stsfld(stored).ret();
    })));
    let app = module.add_static_class("Used", "App").unwrap();
    let scale = int_static(&app, "Scale");
    let int = || MethodSig::new_static(TypeSig::INT32, vec![]);
    let (read_level, read_scale) = (level.clone(), scale.clone());
    let scaled = app.add_method(
        Method::public_static("Scaled", int()).with_body(Emitter::build(|e| {
            e.ldsfld(read_level)
                .ldsfld(read_scale)
                .op(OpCode::Mul)
                .ret();
        })),
    );
    let read_level = level.clone();
    let entry = app.add_method(
        Method::public_static("Entry", int()).with_body(Emitter::build(|e| {
            e.emit(Instruction::call(scaled));
            e.ldsfld(read_level).op(OpCode::Add).ret();
        })),
    );
    Fixture {
        _module: module,
        config,
        app,
        level,
        scale,
        entry,
    }
}

fn recording() -> VmOptions<'static> {
    VmOptions {
        record_statics: true,
        ..VmOptions::default()
    }
}

fn run_reported(
    f: &Fixture,
    statics: &mut StaticStore,
    options: VmOptions<'_>,
) -> (Option<Value>, VmReport) {
    Run::method(&f.entry)
        .statics(statics)
        .options(options)
        .reported()
        .unwrap()
}

/// `App` as the fixture's `Entry` uses it: its methods run and its `Scale`
/// is read.
fn app_used(f: &Fixture, initialization: Initialization) -> TypeUsed {
    TypeUsed {
        ty: f.app.clone(),
        type_args: Vec::new(),
        initialization,
        uses: TypeUses {
            method_entered: true,
            static_accessed: true,
            instance_created: false,
        },
    }
}

/// `Config` as the fixture's `Entry` uses it: only its `Level` is read.
fn config_used(f: &Fixture, initialization: Initialization) -> TypeUsed {
    TypeUsed {
        ty: f.config.clone(),
        type_args: Vec::new(),
        initialization,
        uses: TypeUses {
            static_accessed: true,
            ..TypeUses::default()
        },
    }
}

#[test]
fn nothing_is_recorded_unless_asked_for() {
    let f = fixture();
    let (_, report) = run_reported(&f, &mut StaticStore::new(), VmOptions::default());
    assert!(report.statics.is_none());
}

#[test]
fn a_run_lists_each_static_it_read_and_each_type_it_used_once() {
    let f = fixture();
    let mut statics = StaticStore::new();
    statics.set(&f.scale, Value::I32(10));
    let options = VmOptions {
        init_types: true,
        ..recording()
    };
    let (value, report) = run_reported(&f, &mut statics, options);
    assert_eq!(value, Some(Value::I32(44)));
    let used_statics = report.statics.unwrap();
    // In the order first read, callees included.
    assert_eq!(
        used_statics.read,
        [
            StaticField::new(f.level.clone()),
            StaticField::new(f.scale.clone())
        ]
    );
    // In the order first used; the run started both initializations.
    assert_eq!(
        used_statics.types,
        [
            app_used(&f, Initialization::ByThisRun),
            config_used(&f, Initialization::ByThisRun)
        ]
    );

    // A second run finds them initialized.
    let (_, report) = run_reported(&f, &mut statics, options);
    assert_eq!(
        report.statics.unwrap().types,
        [
            app_used(&f, Initialization::Earlier),
            config_used(&f, Initialization::Earlier)
        ]
    );
}

#[test]
fn a_run_that_initializes_no_types_lists_the_initializers_it_went_without() {
    let f = fixture();
    let mut statics = StaticStore::new();
    statics.mark_initialized(&f.app);
    let (value, report) = run_reported(&f, &mut statics, recording());
    // `Config.Level` was never set up.
    assert_eq!(value, None);
    assert_eq!(
        report.statics.unwrap().types,
        [
            app_used(&f, Initialization::Earlier),
            config_used(&f, Initialization::NotStarted)
        ]
    );
}

#[test]
fn a_read_the_run_was_refused_is_listed() {
    let f = fixture();
    let mut statics = StaticStore::new();
    let options = VmOptions {
        init_types: true,
        purity: Purity::ArgumentsOnly,
        ..recording()
    };
    let (value, report) = run_reported(&f, &mut statics, options);
    assert_eq!(value, None);
    assert_eq!(
        report.statics.unwrap().read,
        [StaticField::new(f.level.clone())]
    );
}

#[test]
fn a_run_gives_its_value_or_the_reason_along_with_its_report() {
    let f = fixture();
    let mut statics = StaticStore::new();
    statics.set(&f.scale, Value::I32(10));
    let options = VmOptions {
        init_types: true,
        ..recording()
    };
    let (outcome, report) = Run::method(&f.entry)
        .statics(&mut statics)
        .options(options)
        .explained_with_report();
    assert_eq!(outcome.unwrap(), Value::I32(44));
    assert_eq!(report.statics.unwrap().read.len(), 2);

    // A refused run says why, and its report still lists what it read.
    let options = VmOptions {
        purity: Purity::ArgumentsOnly,
        ..options
    };
    let run = Run::method(&f.entry).statics(&mut statics).options(options);
    let (outcome, report) = run.explained_with_report();
    assert!(
        matches!(&outcome, Err(VmError::Impure(Impurity::StaticRead(field))) if field.contains("Level")),
        "{outcome:?}"
    );
    assert_eq!(
        report.statics.unwrap().read,
        [StaticField::new(f.level.clone())]
    );
    assert!(report.impurity.is_some());
}

#[test]
fn an_unresolved_run_keeps_its_statics_in_the_report() {
    let f = fixture();
    // `Config.Level` is never set up, so the value isn't known.
    let mut statics = StaticStore::new();
    statics.mark_initialized(&f.app);
    let run = Run::method(&f.entry)
        .statics(&mut statics)
        .options(recording());
    let (outcome, report) = run.explained_with_report();
    let Err(VmError::Unresolved(in_error)) = outcome else {
        panic!("expected Unresolved, got {outcome:?}");
    };
    assert_eq!(in_error.steps, report.steps);
    // The copy in the error leaves the statics to the report.
    assert!(in_error.statics.is_none());
    assert_eq!(report.statics.unwrap().types.len(), 2);
}

#[test]
fn a_target_that_cant_be_interpreted_has_an_empty_report() {
    let mut module = Module::new("Used", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Used", "Holder").unwrap();
    let signature = MethodSig::new_static(TypeSig::INT32, vec![]);
    let no_body = holder.add_method(Method::public_static("Extern", signature));
    let (outcome, report) = Run::method(&no_body)
        .options(recording())
        .explained_with_report();
    assert!(matches!(outcome, Err(VmError::NotInterpretable)));
    assert_eq!(report.steps, 0);
    assert!(report.statics.is_none());
}

/// The uses of each type a run of `entry` records, by the type's name.
fn uses_by_name(entry: &Entry<Method>) -> Vec<(String, TypeUses)> {
    let (_, report) = Run::method(entry).options(recording()).reported().unwrap();
    let used = report.statics.unwrap();
    used.types
        .iter()
        .map(|used| (used.ty.get().name.clone(), used.uses))
        .collect()
}

#[test]
fn a_type_says_how_it_was_used() {
    let mut module = Module::new("Used", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let int = || MethodSig::new_static(TypeSig::INT32, vec![]);
    // class Thing { public Thing() { } }
    let object = module.corlib_type(well_known::SystemType::Object).unwrap();
    let thing = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Used",
        "Thing",
        Some(object),
    ));
    let constructor = thing.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ret();
    })));
    // static class Counter { public static int Count; static int One() => 1; }
    let counter = module.add_static_class("Used", "Counter").unwrap();
    let count = counter.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Count",
        FieldSig::new(TypeSig::INT32),
    ));
    let one = counter.add_method(
        Method::public_static("One", int()).with_body(Emitter::build(|e| {
            e.ldc_i4(1).ret();
        })),
    );
    let app = module.add_static_class("Used", "App").unwrap();
    let entry = |name: &str, build: &dyn Fn(&mut Emitter)| {
        app.add_method(Method::public_static(name, int()).with_body(Emitter::build(build)))
    };
    let app_entered = (
        "App".to_owned(),
        TypeUses {
            method_entered: true,
            ..TypeUses::default()
        },
    );

    // static int Make() { new Thing(); return 1; }
    let make = entry("Make", &|e| {
        e.newobj(constructor.clone()).pop().ldc_i4(1).ret();
    });
    let created = TypeUses {
        method_entered: true,
        instance_created: true,
        ..TypeUses::default()
    };
    assert_eq!(
        uses_by_name(&make),
        [app_entered.clone(), ("Thing".to_owned(), created)]
    );

    // static int Call() => Counter.One();
    let call = entry("Call", &|e| {
        e.call(one.clone()).ret();
    });
    assert_eq!(
        uses_by_name(&call),
        [app_entered.clone(), ("Counter".to_owned(), app_entered.1)]
    );

    // A read, a write and an address taken are each an access.
    let accessed = TypeUses {
        static_accessed: true,
        ..TypeUses::default()
    };
    let read = entry("Read", &|e| {
        e.ldsfld(count.clone()).ret();
    });
    let write = entry("Write", &|e| {
        e.ldc_i4(2).stsfld(count.clone()).ldc_i4(1).ret();
    });
    let address = entry("Address", &|e| {
        let token = Operand::Token(count.clone().into());
        e.emit(Instruction::new(OpCode::Ldsflda, token));
        e.pop().ldc_i4(1).ret();
    });
    for accessing in [&read, &write, &address] {
        assert_eq!(
            uses_by_name(accessing),
            [app_entered.clone(), ("Counter".to_owned(), accessed)]
        );
    }

    // Each way a run used a type adds to the one entry for it.
    let both = entry("Both", &|e| {
        e.call(one.clone())
            .ldsfld(count.clone())
            .op(OpCode::Add)
            .ret();
    });
    let entered_and_accessed = TypeUses {
        method_entered: true,
        static_accessed: true,
        instance_created: false,
    };
    assert_eq!(
        uses_by_name(&both),
        [app_entered, ("Counter".to_owned(), entered_and_accessed)]
    );
}

#[test]
fn a_body_run_as_its_methods_uses_the_methods_type() {
    let f = fixture();
    let entry = f.entry.get();
    let body = entry.body.as_ref().unwrap();
    let mut statics = StaticStore::new();
    statics.set(&f.scale, Value::I32(10));
    let options = VmOptions {
        init_types: true,
        ..recording()
    };

    // On its own the body belongs to no type: `App` is used by the call of
    // `Scaled` alone.
    let run = Run::body(body).statics(&mut statics).options(options);
    let (value, report) = run.reported().unwrap();
    assert_eq!(value, Some(Value::I32(44)));
    assert_eq!(
        report.statics.unwrap().types,
        [
            app_used(&f, Initialization::ByThisRun),
            config_used(&f, Initialization::ByThisRun)
        ]
    );

    // As `Entry`'s, it uses `App` before anything it does.
    let only_entered = |initialization| TypeUsed {
        uses: TypeUses {
            method_entered: true,
            ..TypeUses::default()
        },
        ..app_used(&f, initialization)
    };
    // static int Three() => 3;
    let three = Emitter::build(|e| {
        e.ldc_i4(3).ret();
    });
    let mut statics = StaticStore::new();
    let run = Run::body_of(&f.entry, &three)
        .statics(&mut statics)
        .options(options);
    let (value, report) = run.reported().unwrap();
    assert_eq!(value, Some(Value::I32(3)));
    assert_eq!(
        report.statics.unwrap().types,
        [only_entered(Initialization::ByThisRun)]
    );
    assert!(statics.is_initialized(&f.app));
    let (_, report) = Run::body(&three).options(options).reported().unwrap();
    assert_eq!(report.statics.unwrap().types, []);
}

#[test]
fn a_body_run_as_its_methods_initializes_the_methods_type() {
    let f = fixture();
    // static int Five() => 5;   declared by `Config`, whose `.cctor` sets `Level`
    let five = Emitter::build(|e| {
        e.ldc_i4(5).ret();
    });
    let signature = MethodSig::new_static(TypeSig::INT32, vec![]);
    let method = f
        .config
        .add_method(Method::public_static("Five", signature).with_body(five.clone()));
    let options = VmOptions {
        init_types: true,
        ..recording()
    };

    let mut statics = StaticStore::new();
    let run = Run::body_of(&method, &five)
        .statics(&mut statics)
        .options(options);
    assert_eq!(run.value(), Some(Value::I32(5)));
    assert_eq!(statics.get(&f.level), Value::I32(4));

    let mut statics = StaticStore::new();
    let run = Run::body(&five).statics(&mut statics).options(options);
    assert_eq!(run.value(), Some(Value::I32(5)));
    assert!(!statics.is_initialized(&f.config));
}

#[test]
fn a_body_run_as_its_methods_keeps_a_bare_bodys_rules() {
    let f = fixture();
    let entry = f.entry.get();
    let body = entry.body.as_ref().unwrap();
    // `Entry` reads a static, which a body with no store may not.
    assert!(matches!(
        Run::body(body).explained(),
        Err(VmError::NotInterpretable)
    ));
    assert!(matches!(
        Run::body_of(&f.entry, body).explained(),
        Err(VmError::NotInterpretable)
    ));
    // The method itself runs against a store of its own.
    assert!(!matches!(
        Run::method(&f.entry).explained(),
        Err(VmError::NotInterpretable)
    ));

    // The frame is named after the method.
    let stops = Emitter::build(|e| {
        let done = e.label();
        e.ldarg(0);
        e.branch(OpCode::Brtrue, done);
        e.mark(done);
        e.ldc_i4(1).ret();
    });
    let unknown = [Value::Unknown];
    let (_, report) = Run::body_of(&f.entry, &stops)
        .args(&unknown)
        .reported()
        .unwrap();
    assert_eq!(report.stop.unwrap().method, "Used.App::Entry");
    let (_, report) = Run::body(&stops).args(&unknown).reported().unwrap();
    assert_eq!(report.stop.unwrap().method, "");
}
