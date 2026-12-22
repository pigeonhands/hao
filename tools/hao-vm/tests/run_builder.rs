//! The `Run` builder: what each target allows by default, and that every way
//! of starting a run sees the same store, options and instantiation.

use hao::dotnet::entries::TypeSpec;
use hao::dotnet::il::{Emitter, Instruction, MemberToken, MethodBody, OpCode, Operand};
use hao::prelude::well_known::ExceptionMethod;
use hao::prelude::*;
use hao_vm::{Instantiation, Limit, Run, StaticStore, Value, VmError, VmLimits, VmOptions};

fn module() -> Module {
    Module::new("R", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

#[test]
fn a_bare_body_reaches_statics_only_with_a_store() {
    // Count = Count + 1; return Count;
    let mut module = module();
    let holder = module.add_static_class("R", "H").unwrap();
    let count = holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Count",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let body = Emitter::build(|e| {
        e.emit(Instruction::new(
            OpCode::Ldsfld,
            Operand::Token(count.clone().into()),
        ));
        e.ldc_i4(1).op(OpCode::Add);
        e.emit(Instruction::new(
            OpCode::Stsfld,
            Operand::Token(count.clone().into()),
        ));
        e.emit(Instruction::new(
            OpCode::Ldsfld,
            Operand::Token(count.clone().into()),
        ));
        e.ret();
    });
    assert!(matches!(
        Run::body(&body).explained(),
        Err(VmError::NotInterpretable)
    ));

    let mut statics = StaticStore::new();
    statics.set(&count, Value::I32(41));
    assert_eq!(
        Run::body(&body).statics(&mut statics).value(),
        Some(Value::I32(42))
    );
    // The store outlives the run.
    assert_eq!(
        Run::body(&body).statics(&mut statics).value(),
        Some(Value::I32(43))
    );
}

#[test]
fn a_bare_body_explains_what_stopped_it() {
    let mut module = module();
    let new_exception = module
        .import_well_known_method(ExceptionMethod::NewMessage)
        .unwrap();
    let throws = Emitter::build(|e| {
        e.ldstr("boom").newobj(new_exception).op(OpCode::Throw);
    });
    match Run::body(&throws).explained() {
        Err(VmError::Threw {
            description,
            exception,
        }) => {
            assert_eq!(description, "System.Exception: boom");
            // The exception itself, as a handler in the run would have caught it.
            assert!(matches!(exception, Value::Native(_)), "{exception:?}");
        }
        other => panic!("{other:?}"),
    }
    let (value, report) = Run::body(&throws).reported().unwrap();
    assert_eq!(value, None);
    assert_eq!(report.thrown.as_deref(), Some("System.Exception: boom"));
    assert!(matches!(report.exception, Some(Value::Native(_))));
    // A failed run is an error like any other.
    let error: Box<dyn std::error::Error> = Box::new(Run::body(&throws).explained().unwrap_err());
    assert_eq!(error.to_string(), "threw System.Exception: boom");

    let spins = MethodBody {
        instructions: vec![Instruction::br(hao::dotnet::il::Label(0))],
        ..Default::default()
    };
    let options = VmOptions {
        limits: VmLimits {
            steps: 10,
            ..VmLimits::default()
        },
        ..VmOptions::default()
    };
    let (value, report) = Run::body(&spins).options(options).reported().unwrap();
    assert_eq!(value, None);
    assert_eq!(report.limit_hit, Some(Limit::Steps));
}

#[test]
fn an_instantiation_applies_to_a_reported_run() {
    // static int Size<T>() => sizeof(T);
    let mut module = module();
    let holder = module.add_static_class("R", "H").unwrap();
    let parameter = MemberToken::TypeSpec(Entry::new(TypeSpec {
        signature: TypeSig::MVar(0),
        custom_attributes: Vec::new(),
    }));
    let mut sig = MethodSig::new_static(TypeSig::INT32, vec![]);
    sig.generic_param_count = 1;
    let size = holder.add_method(Method::public_static("Size", sig).with_body(Emitter::build(
        |e| {
            e.emit(Instruction::new(OpCode::Sizeof, Operand::Token(parameter)));
            e.ret();
        },
    )));
    size.add_generic_param(GenericParam::new(0, "T"));
    let long = Instantiation::new(vec![], vec![TypeSig::INT64]);
    let (value, report) = Run::method(&size).instantiation(long).reported().unwrap();
    assert_eq!(value, Some(Value::I32(8)));
    assert_eq!(report.steps, 2);
}

#[test]
fn runs_sharing_a_cache_each_get_their_own_report() {
    use hao::prelude::well_known::StringMethod;
    let mut module = module();
    let length = module
        .import_well_known_method(StringMethod::GetLength)
        .unwrap();
    let unmodeled = module
        .import_method(
            ("System", "String"),
            "NotInTheCatalog",
            MethodSig::new_static(TypeSig::INT32, vec![]),
        )
        .unwrap();
    // static int F(int x) => "four".Length + x + Math.NotInTheCatalog();
    let body = Emitter::build(move |e| {
        e.ldstr("four").callvirt(length);
        e.ldarg(0).op(OpCode::Add);
        e.call(unmodeled).op(OpCode::Pop).ret();
    });
    let mut cache = hao_vm::RunCache::new();
    for x in 0..3 {
        let args = [Value::I32(x)];
        let run = Run::body(&body).args(&args).caches(&mut cache);
        let (value, report) = run.reported().unwrap();
        assert_eq!(value, Some(Value::I32(4 + x)));
        // The call nothing models is reported by every run that makes it.
        assert_eq!(report.unmodeled_calls.len(), 1, "run {x}");
    }
    cache.clear();
    let args = [Value::I32(1)];
    let run = Run::body(&body).args(&args).caches(&mut cache);
    assert_eq!(run.value(), Some(Value::I32(5)));
}
