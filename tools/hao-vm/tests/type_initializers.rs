//! A type initializer that doesn't complete leaves its type's unwritten
//! statics unknown, never a fabricated zero; one that throws makes every
//! later use of the type stop the run, as .NET throws
//! `TypeInitializationException` there.

use hao::dotnet::il::{Emitter, Instruction, OpCode};
use hao::prelude::well_known::InvalidOperationExceptionMethod;
use hao::prelude::*;
use hao_vm::{run_method_explained_with, StaticStore, Value, VmError, VmOptions};

struct Fixture {
    module: Module,
    holder: Entry<TypeDef>,
    written: Entry<Field>,
    unwritten: Entry<Field>,
}

fn fixture() -> Fixture {
    let mut module = Module::new("Init", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Init", "Holder").unwrap();
    let field = |name: &str| {
        Field::new(
            FieldFlags::Public | FieldFlags::Static,
            name,
            FieldSig { ty: TypeSig::INT32 },
        )
    };
    let written = holder.add_field(field("Written"));
    let unwritten = holder.add_field(field("Unwritten"));
    Fixture {
        module,
        holder,
        written,
        unwritten,
    }
}

impl Fixture {
    /// `static int Read<name>() => <field>;` on another type, so reading it
    /// initializes `Holder` first.
    fn reader(&mut self, field: &Entry<Field>) -> Entry<Method> {
        let reader = self.module.add_static_class("Init", "Reader").unwrap();
        let field = field.clone();
        reader.add_method(
            Method::public_static("Read", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
                Emitter::build(|e| {
                    e.ldsfld(field).ret();
                }),
            ),
        )
    }

    fn run(&self, method: &Entry<Method>, statics: &mut StaticStore) -> Result<Value, VmError> {
        let opts = VmOptions {
            init_types: true,
            ..VmOptions::default()
        };
        run_method_explained_with(method, &[], statics, opts)
    }
}

#[test]
fn an_initializer_the_run_cant_finish_leaves_unwritten_statics_unknown() {
    let mut f = fixture();
    // static extern int Opaque();  (no body to run)
    let opaque = f.holder.add_method(Method::public_static(
        "Opaque",
        MethodSig::new_static(TypeSig::INT32, vec![]),
    ));
    // static Holder() { Written = 7; if (Opaque() != 0) Unwritten = 1; }
    let (written, unwritten) = (f.written.clone(), f.unwritten.clone());
    f.holder
        .add_method(Method::new_cctor().with_body(Emitter::build(|e| {
            let done = e.label();
            e.ldc_i4(7).stsfld(written);
            e.emit(Instruction::call(opaque));
            e.branch(OpCode::Brfalse, done);
            e.ldc_i4(1).stsfld(unwritten);
            e.mark(done);
            e.ret();
        })));
    let read_unwritten = f.reader(&f.unwritten.clone());
    let mut statics = StaticStore::new();
    assert!(f.run(&read_unwritten, &mut statics).is_err());
    assert!(statics.initializer_failed_in(&f.holder, &[]));
    assert_eq!(statics.get(&f.unwritten), Value::Unknown);
    // What it wrote before it stopped stays.
    assert_eq!(statics.get(&f.written), Value::I32(7));
}

#[test]
fn an_initializer_that_throws_stops_every_use_of_the_type() {
    let mut f = fixture();
    let new_exception = f
        .module
        .import_well_known_method(InvalidOperationExceptionMethod::NewMessage)
        .unwrap();
    let written = f.written.clone();
    // static Holder() { Written = 7; throw new InvalidOperationException("no"); }
    f.holder
        .add_method(Method::new_cctor().with_body(Emitter::build(|e| {
            e.ldc_i4(7).stsfld(written);
            e.ldstr("no");
            e.emit(Instruction::newobj(new_exception));
            e.op(OpCode::Throw);
        })));
    let read_written = f.reader(&f.written.clone());
    let mut statics = StaticStore::new();
    assert!(f.run(&read_written, &mut statics).is_err());
    // A second use stops as well, rather than reading the partial state.
    assert!(f.run(&read_written, &mut statics).is_err());
    assert!(statics.initializer_failed_in(&f.holder, &[]));
}

#[test]
fn a_completed_initializer_leaves_unwritten_statics_zero() {
    let mut f = fixture();
    let written = f.written.clone();
    f.holder
        .add_method(Method::new_cctor().with_body(Emitter::build(|e| {
            e.ldc_i4(7).stsfld(written).ret();
        })));
    let read_unwritten = f.reader(&f.unwritten.clone());
    let mut statics = StaticStore::new();
    assert_eq!(f.run(&read_unwritten, &mut statics).unwrap(), Value::I32(0));
    assert!(!statics.initializer_failed_in(&f.holder, &[]));
}
