//! A type initializer that doesn't complete leaves its type's unwritten
//! statics unknown, never a fabricated zero; one that throws makes every
//! use of the type throw `TypeInitializationException`, as in .NET.

use hao::dotnet::il::{Emitter, Instruction, OpCode};
use hao::prelude::well_known::{InvalidOperationExceptionMethod, SystemType};
use hao::prelude::*;
use hao_vm::{Run, StaticStore, Value, VmError, VmOptions};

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
        Run::method(method)
            .statics(statics)
            .options(opts)
            .explained()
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

impl Fixture {
    /// `static Holder() { Written = 7; throw new InvalidOperationException("no"); }`
    fn throwing_initializer(&mut self) {
        let new_exception = self
            .module
            .import_well_known_method(InvalidOperationExceptionMethod::NewMessage)
            .unwrap();
        let written = self.written.clone();
        self.holder
            .add_method(Method::new_cctor().with_body(Emitter::build(|e| {
                e.ldc_i4(7).stsfld(written);
                e.ldstr("no");
                e.emit(Instruction::newobj(new_exception));
                e.op(OpCode::Throw);
            })));
    }

    /// `static int Guarded() { try { return Holder.Written; } catch (<caught>) { return -1; } }`
    fn guarded_reader(&mut self, caught: SystemType) -> Entry<Method> {
        let caught = self.module.corlib_type(caught).unwrap();
        let reader = self.module.add_static_class("Init", "Guarded").unwrap();
        let written = self.written.clone();
        reader.add_method(
            Method::public_static("Read", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
                Emitter::build(|e| {
                    let result = e.declare_local(TypeSig::INT32);
                    e.try_catch(
                        caught,
                        |e| {
                            e.ldsfld(written).stloc(result);
                        },
                        |e| {
                            e.pop().ldc_i4(-1).stloc(result);
                        },
                    );
                    e.ldloc(result).ret();
                }),
            ),
        )
    }
}

const TYPE_INITIALIZATION_FAILED: &str =
    "System.TypeInitializationException: The type initializer for 'Init.Holder' threw an exception.";

#[test]
fn an_initializer_that_throws_makes_every_use_of_the_type_throw() {
    let mut f = fixture();
    f.throwing_initializer();
    let read_written = f.reader(&f.written.clone());
    let mut statics = StaticStore::new();
    let threw = |result| match result {
        Err(VmError::Threw { description, .. }) => description,
        other => panic!("expected a throw, got {other:?}"),
    };
    assert_eq!(
        threw(f.run(&read_written, &mut statics)),
        TYPE_INITIALIZATION_FAILED
    );
    // A second use throws as well, rather than reading the partial state.
    assert_eq!(
        threw(f.run(&read_written, &mut statics)),
        TYPE_INITIALIZATION_FAILED
    );
    assert!(statics.initializer_failed_in(&f.holder, &[]));
}

#[test]
fn calling_a_method_of_a_type_whose_initializer_threw_throws() {
    let mut f = fixture();
    f.throwing_initializer();
    // static int Holder.Get() => 1;  (running it initializes Holder)
    let get = f.holder.add_method(
        Method::public_static("Get", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                e.ldc_i4(1).ret();
            }),
        ),
    );
    let caller = f.module.add_static_class("Init", "Caller").unwrap();
    let call = caller.add_method(
        Method::public_static("Call", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                e.emit(Instruction::call(get)).ret();
            }),
        ),
    );
    let mut statics = StaticStore::new();
    match f.run(&call, &mut statics) {
        Err(VmError::Threw { description, .. }) => {
            assert_eq!(description, TYPE_INITIALIZATION_FAILED)
        }
        other => panic!("expected a throw, got {other:?}"),
    }
}

#[test]
fn a_type_initialization_exception_is_caught_as_an_exception_and_a_system_exception() {
    for caught in [
        SystemType::TypeInitializationException,
        SystemType::SystemException,
        SystemType::Exception,
    ] {
        let mut f = fixture();
        f.throwing_initializer();
        let guarded = f.guarded_reader(caught);
        let mut statics = StaticStore::new();
        assert_eq!(
            f.run(&guarded, &mut statics).unwrap(),
            Value::I32(-1),
            "catch ({caught:?})"
        );
    }
    // A catch of an unrelated exception type lets it through.
    let mut f = fixture();
    f.throwing_initializer();
    let guarded = f.guarded_reader(SystemType::InvalidOperationException);
    let mut statics = StaticStore::new();
    assert!(matches!(
        f.run(&guarded, &mut statics),
        Err(VmError::Threw { .. })
    ));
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
