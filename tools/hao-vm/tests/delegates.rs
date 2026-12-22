//! Delegates and function pointers: a delegate over a static, an instance or
//! a BCL method, a cached proxy delegate, and `calli`.

use hao::dotnet::il::{Emitter, OpCode};
use hao::prelude::well_known::{StringMethod, SystemType};
use hao::prelude::*;
use hao_vm::{run_method, Run, StaticStore, Value, VmOptions};

fn module() -> Module {
    Module::new("Delegates", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

/// A delegate type's constructor and `Invoke`.
fn delegate(module: &mut Module, name: &str, invoke: MethodSig) -> (Entry<Method>, Entry<Method>) {
    let ty = module.add_delegate("Delegates", name, invoke).unwrap();
    let find = |wanted: &str| {
        ty.get()
            .methods
            .iter()
            .find(|m| m.get().name == wanted)
            .unwrap()
            .clone()
    };
    (find(".ctor"), find("Invoke"))
}

fn add(holder: &Entry<TypeDef>) -> Entry<Method> {
    holder.add_method(
        Method::public_static(
            "Add",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add).ret();
        })),
    )
}

fn binary() -> MethodSig {
    MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32, TypeSig::INT32])
}

#[test]
fn a_delegate_over_a_static_method_invokes_it() {
    // static Func<int, int, int> cache;
    // static int Call() { cache ??= Add; return cache(40, 2); }
    let mut module = module();
    let (ctor, invoke) = delegate(&mut module, "Binary", binary());
    let holder = module.add_static_class("Delegates", "Proxy").unwrap();
    let add = add(&holder);
    let cache = holder.add_field(Field::private_static(
        "cache",
        FieldSig {
            ty: TypeSig::OBJECT,
        },
    ));
    let call = holder.add_method(
        Method::public_static("Call", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(move |e| {
                let ready = e.label();
                e.ldsfld(cache.clone()).branch(OpCode::Brtrue, ready);
                e.op(OpCode::Ldnull)
                    .ldftn(add)
                    .newobj(ctor)
                    .stsfld(cache.clone());
                e.mark(ready);
                e.ldsfld(cache).ldc_i4(40).ldc_i4(2).callvirt(invoke).ret();
            }),
        ),
    );
    // With types initialized as .NET does, the unwritten cache reads null.
    let opts = VmOptions {
        init_types: true,
        ..VmOptions::default()
    };
    let result = Run::method(&call)
        .statics(&mut StaticStore::new())
        .options(opts)
        .explained();
    assert_eq!(result.ok(), Some(Value::I32(42)));
}

#[test]
fn a_delegate_over_an_instance_method_runs_on_its_target() {
    // class Base { virtual int Value() => 1; }  class Derived : Base { override int Value() => 2; }
    // Func<int> f = new Derived().Value;   (ldvirtftn picks the override)
    let mut module = module();
    let (ctor, invoke) = delegate(
        &mut module,
        "Getter",
        MethodSig::new_instance(TypeSig::INT32, vec![]),
    );
    let object = module.corlib_type(SystemType::Object).unwrap();
    let class = |module: &mut Module, name: &str, base, value: i32| {
        let ty = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Delegates",
            name,
            Some(base),
        ));
        let ctor = ty.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
            e.ret();
        })));
        let method = ty.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::Virtual | MethodFlags::HideBySig,
                "Value",
                MethodSig::new_instance(TypeSig::INT32, vec![]),
            )
            .with_body(Emitter::build(move |e| {
                e.ldc_i4(value).ret();
            })),
        );
        (ty, ctor, method)
    };
    let (base, _, base_value) = class(&mut module, "Base", object, 1);
    let (_, derived_ctor, _) = class(&mut module, "Derived", TypeDefOrRef::TypeDef(base), 2);
    let holder = module.add_static_class("Delegates", "Holder").unwrap();
    let virtual_call = holder.add_method(
        Method::public_static("Virtual", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(move |e| {
                let target = e.declare_local(TypeSig::OBJECT);
                e.newobj(derived_ctor).stloc(target);
                e.ldloc(target).ldloc(target).ldvirtftn(base_value.clone());
                e.newobj(ctor.clone()).callvirt(invoke.clone()).ret();
            }),
        ),
    );
    assert_eq!(run_method(&virtual_call, &[]), Some(Value::I32(2)));
}

#[test]
fn a_delegate_over_a_bcl_method_runs_its_intrinsic() {
    // Func<string, string, string> f = string.Concat; return f("a", "b");
    let mut module = module();
    let (ctor, invoke) = delegate(
        &mut module,
        "Join",
        MethodSig::new_instance(TypeSig::STRING, vec![TypeSig::STRING, TypeSig::STRING]),
    );
    let concat = module
        .import_well_known_method(StringMethod::Concat2)
        .unwrap();
    let holder = module.add_static_class("Delegates", "Bcl").unwrap();
    let m = holder.add_method(
        Method::public_static("Join", MethodSig::new_static(TypeSig::STRING, vec![])).with_body(
            Emitter::build(move |e| {
                e.op(OpCode::Ldnull).ldftn(concat).newobj(ctor);
                e.ldstr("a").ldstr("b").callvirt(invoke).ret();
            }),
        ),
    );
    assert_eq!(run_method(&m, &[]), Some(Value::Str("ab".into())));
}

#[test]
fn calli_calls_through_a_function_pointer() {
    let mut module = module();
    let holder = module.add_static_class("Delegates", "Pointer").unwrap();
    let add = add(&holder);
    let m = holder.add_method(
        Method::public_static("Call", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(move |e| {
                e.ldc_i4(40).ldc_i4(2).ldftn(add);
                e.calli(MethodSig::new_static(
                    TypeSig::INT32,
                    vec![TypeSig::INT32, TypeSig::INT32],
                ))
                .ret();
            }),
        ),
    );
    assert_eq!(run_method(&m, &[]), Some(Value::I32(42)));
}

#[test]
fn a_delegate_closed_over_its_first_argument_passes_it() {
    // static int Measure(string s, int extra) => s.Length + extra;
    // static int Call() => new Unary("abcd", &Measure)(2);   // closed over "abcd"
    let mut module = module();
    let length = module
        .import_well_known_method(StringMethod::GetLength)
        .unwrap();
    let unary = module
        .add_delegate(
            "Delegates",
            "Unary",
            MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .unwrap();
    let find = |name: &str| {
        unary
            .get()
            .methods
            .iter()
            .find(|m| m.get().name == name)
            .unwrap()
            .clone()
    };
    let (ctor, invoke) = (find(".ctor"), find("Invoke"));
    let holder = module.add_static_class("Delegates", "Holder").unwrap();
    let measure = holder.add_method(
        Method::public_static(
            "Measure",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::STRING, TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).callvirt(length).ldarg(1).op(OpCode::Add).ret();
        })),
    );
    let call = holder.add_method(
        Method::public_static("Call", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                // A value under the call, which an open-static Invoke would
                // have taken as its argument.
                e.ldc_i4(100);
                e.ldstr("abcd").ldftn(measure).newobj(ctor);
                e.ldc_i4(2).callvirt(invoke);
                e.op(OpCode::Add).ret();
            }),
        ),
    );
    assert_eq!(run_method(&call, &[]), Some(Value::I32(106)));
}
