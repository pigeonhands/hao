//! `VmOptions::record_statics`: a run's report lists the statics it read and
//! the types it used.

use hao::dotnet::il::{Emitter, Instruction, OpCode};
use hao::prelude::*;
use hao_vm::{
    Initialization, Purity, Run, StaticField, StaticStore, TypeUsed, Value, VmOptions, VmReport,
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

fn used(ty: &Entry<TypeDef>, initialization: Initialization) -> TypeUsed {
    TypeUsed {
        ty: ty.clone(),
        type_args: Vec::new(),
        initialization,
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
            used(&f.app, Initialization::ByThisRun),
            used(&f.config, Initialization::ByThisRun)
        ]
    );

    // A second run finds them initialized.
    let (_, report) = run_reported(&f, &mut statics, options);
    assert_eq!(
        report.statics.unwrap().types,
        [
            used(&f.app, Initialization::Earlier),
            used(&f.config, Initialization::Earlier)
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
            used(&f.app, Initialization::Earlier),
            used(&f.config, Initialization::NotStarted)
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
