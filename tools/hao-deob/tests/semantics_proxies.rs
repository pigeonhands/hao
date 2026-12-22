//! Redirecting a call past a forwarder, or a delegate invocation to the method
//! the delegate holds, must keep everything the original call did on the way.
//! Each test builds a console program where the shortcut loses something, runs
//! proxy inlining, and checks it prints the same.

mod support;

use hao::dotnet::il::{Emitter, Instruction, MethodBody, OpCode, Operand};
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use support::program::{callees, transform_and_compare, Program};

/// Proxy inlining, run on its own.
fn inline_proxies(module: &mut Module) {
    hao_deob::engine::proxies::inline_forwarders(module);
}

fn int_returning() -> MethodSig {
    MethodSig::new_static(TypeSig::INT32, vec![])
}

/// A delegate type `int D()` with its constructor and `Invoke`.
struct Delegate {
    ty: Entry<TypeDef>,
    ctor: Entry<Method>,
    invoke: Entry<Method>,
}

impl Delegate {
    fn new(program: &mut Program, namespace: &str) -> Self {
        let ty = program
            .module
            .add_delegate(
                namespace,
                "D",
                MethodSig::new_instance(TypeSig::INT32, vec![]),
            )
            .unwrap();
        let find = |name: &str| {
            ty.get()
                .methods
                .iter()
                .find(|m| m.get().name == name)
                .unwrap()
                .clone()
        };
        let (ctor, invoke) = (find(".ctor"), find("Invoke"));
        Self { ty, ctor, invoke }
    }

    fn field(&self, holder: &Entry<TypeDef>, name: &str) -> Entry<Field> {
        holder.add_field(Field::new(
            FieldFlags::Assembly | FieldFlags::Static,
            name,
            FieldSig {
                ty: TypeSig::Class(TypeDefOrRef::TypeDef(self.ty.clone())),
            },
        ))
    }
}

fn constant(holder: &Entry<TypeDef>, name: &str, value: i32) -> Entry<Method> {
    holder.add_method(
        Method::public_static(name, int_returning()).with_body(Emitter::build(move |e| {
            e.ldc_i4(value).ret();
        })),
    )
}

fn ldftn(e: &mut Emitter, target: &Entry<Method>) {
    e.emit(Instruction::new(
        OpCode::Ldftn,
        Operand::Token(target.clone().into()),
    ));
}

/// `try { print(body) } catch (Exception) { print(-1); }` as `Main`.
fn print_or_minus_one(mut program: Program, body: impl FnOnce(&mut Emitter)) -> Module {
    let exception = program.module.corlib_type(SystemType::Exception).unwrap();
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        e.try_catch(
            exception.clone(),
            |e| {
                body(e);
                e.call(&write_line);
            },
            |e| {
                e.op(OpCode::Pop);
                e.ldc_i4(-1);
                e.call(&write_line);
            },
        );
        e.ret();
    }))
}

/// ```text
/// static D F;                         // .cctor: F = new D(Pick() != 0 ? A : B);
/// Main: print(F());                                       // 1, with Pick() == 1
/// ```
///
/// The `newobj` that makes the delegate is reached with either method's
/// address.
fn delegate_bound_to_one_of_two_methods() -> Module {
    let mut program = Program::new("EitherTarget");
    let delegate = Delegate::new(&mut program, "EitherTarget");
    let holder = program
        .module
        .add_static_class("EitherTarget", "Holder")
        .unwrap();
    let (a, b, pick) = (
        constant(&holder, "A", 1),
        constant(&holder, "B", 2),
        constant(&holder, "Pick", 1),
    );
    let field = delegate.field(&holder, "F");
    holder.add_method(Method::new_cctor().with_body(Emitter::build({
        let (field, ctor) = (field.clone(), delegate.ctor.clone());
        move |e| {
            let (second, join) = (e.label(), e.label());
            e.call(pick.clone());
            e.branch(OpCode::Brfalse, second);
            e.ldnull();
            ldftn(e, &a);
            e.branch(OpCode::Br, join);
            e.mark(second);
            e.ldnull();
            ldftn(e, &b);
            e.mark(join);
            e.newobj(ctor.clone());
            e.stsfld(field.clone());
            e.ret();
        }
    })));
    let (write_line, invoke) = (program.write_line.clone(), delegate.invoke.clone());
    program.finish(Emitter::build(move |e| {
        e.ldsfld(field.clone()).callvirt(invoke.clone());
        e.call(&write_line);
        e.ret();
    }))
}

#[test]
fn a_delegate_bound_to_one_of_two_methods_is_not_redirected() {
    transform_and_compare(
        "EitherTarget",
        delegate_bound_to_one_of_two_methods,
        inline_proxies,
    );
}

/// ```text
/// class Holder { static D F; }
/// class Other { static Other() { Holder.F = new D(A); } }
/// Main: try { print(Holder.F()); } catch (Exception) { print(-1); }     // -1
/// ```
///
/// The binding is in another type's `.cctor`, which hasn't run when `F` is
/// invoked.
fn delegate_bound_by_another_types_initializer() -> Module {
    let mut program = Program::new("LateBinding");
    let delegate = Delegate::new(&mut program, "LateBinding");
    let holder = program
        .module
        .add_static_class("LateBinding", "Holder")
        .unwrap();
    let a = constant(&holder, "A", 1);
    let field = delegate.field(&holder, "F");
    let other = program
        .module
        .add_static_class("LateBinding", "Other")
        .unwrap();
    other.add_method(Method::new_cctor().with_body(Emitter::build({
        let (field, ctor) = (field.clone(), delegate.ctor.clone());
        move |e| {
            e.ldnull();
            ldftn(e, &a);
            e.newobj(ctor.clone());
            e.stsfld(field.clone());
            e.ret();
        }
    })));
    let invoke = delegate.invoke.clone();
    print_or_minus_one(program, move |e| {
        e.ldsfld(field.clone()).callvirt(invoke.clone());
    })
}

#[test]
fn a_delegate_bound_by_another_types_initializer_is_not_redirected() {
    transform_and_compare(
        "LateBinding",
        delegate_bound_by_another_types_initializer,
        inline_proxies,
    );
}

/// ```text
/// class Holder { static Holder() { print(1); } static int Fwd() => Target.Five(); }
/// Main: print(2); print(Holder.Fwd());                    // 2, 1, 5
/// ```
///
/// Calling the forwarder is also what runs its type's `.cctor`.
fn forwarder_on_a_type_with_an_initializer() -> Module {
    let mut program = Program::new("InitForwarder");
    let target = program
        .module
        .add_static_class("InitForwarder", "Target")
        .unwrap();
    let five = constant(&target, "Five", 5);
    let holder = program
        .module
        .add_static_class("InitForwarder", "Holder")
        .unwrap();
    let write_line = program.write_line.clone();
    holder.add_method(Method::new_cctor().with_body(Emitter::build(|e| {
        e.ldc_i4(1).call(&write_line).ret();
    })));
    let forwarder = holder.add_method(Method::public_static("Fwd", int_returning()).with_body(
        Emitter::build(move |e| {
            e.call(five.clone()).ret();
        }),
    ));
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        e.ldc_i4(2).call(&write_line);
        e.call(forwarder.clone()).call(&write_line);
        e.ret();
    }))
}

#[test]
fn a_forwarder_whose_type_has_an_observable_initializer_is_kept() {
    let clean = transform_and_compare(
        "InitForwarder",
        forwarder_on_a_type_with_an_initializer,
        inline_proxies,
    );
    assert_eq!(
        callees(&clean, "InitForwarder.Program", "Main"),
        ["WriteLine", "Fwd", "WriteLine"]
    );
}

/// `[MethodImpl(MethodImplOptions.Synchronized)] static int Fwd() => Five();`
/// holds a lock around the call it forwards.
fn synchronized_forwarder() -> Module {
    let mut program = Program::new("SyncForwarder");
    let holder = program
        .module
        .add_static_class("SyncForwarder", "Holder")
        .unwrap();
    let five = constant(&holder, "Five", 5);
    let forwarder = holder.add_method(Method::public_static("Fwd", int_returning()).with_body(
        Emitter::build(move |e| {
            e.call(five.clone()).ret();
        }),
    ));
    forwarder.get_mut().impl_flags |= MethodImplFlags::Synchronized;
    let write_line = program.write_line.clone();
    program.finish(Emitter::build(move |e| {
        e.call(forwarder.clone()).call(&write_line);
        e.ret();
    }))
}

#[test]
fn a_synchronized_forwarder_is_kept() {
    let clean = transform_and_compare("SyncForwarder", synchronized_forwarder, inline_proxies);
    assert_eq!(
        callees(&clean, "SyncForwarder.Program", "Main"),
        ["Fwd", "WriteLine"]
    );
}

/// ```text
/// class C { int Get() => Helper.Five(this); }
/// Main: try { print(((C)null).Get()); } catch (Exception) { print(-1); }   // -1
/// ```
///
/// `callvirt` of the instance forwarder throws on `null`; the static method it
/// forwards to takes the receiver as an ordinary argument.
fn instance_forwarder_to_a_static_method() -> Module {
    let mut program = Program::new("StaticTarget");
    let object = program.module.corlib_type(SystemType::Object).unwrap();
    let class = program.module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "StaticTarget",
        "C",
        Some(object),
    ));
    let helper = program
        .module
        .add_static_class("StaticTarget", "Helper")
        .unwrap();
    let five = helper.add_method(
        Method::public_static(
            "Five",
            MethodSig::new_static(
                TypeSig::INT32,
                vec![TypeSig::Class(TypeDefOrRef::TypeDef(class.clone()))],
            ),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(5).ret();
        })),
    );
    let body: MethodBody = Emitter::build(move |e| {
        e.ldarg(0).call(five.clone()).ret();
    });
    let get = class.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Get",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .with_body(body),
    );
    print_or_minus_one(program, move |e| {
        e.ldnull().callvirt(get.clone());
    })
}

#[test]
fn an_instance_forwarder_to_a_static_method_keeps_its_null_check() {
    transform_and_compare(
        "StaticTarget",
        instance_forwarder_to_a_static_method,
        inline_proxies,
    );
}
