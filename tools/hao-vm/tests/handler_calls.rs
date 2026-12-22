//! A custom intrinsics handler calling methods of the module itself: one
//! named exactly, and one dispatched on the receiver's type.

use hao::dotnet::il::{Emitter, MemberToken, OpCode};
use hao::prelude::well_known::{
    ObjectMethod, StringMethod, SystemType, WellKnownField, WellKnownMethod,
};
use hao::prelude::*;
use hao_vm::{
    DefaultIntrinsics, Host, Intrinsic, IntrinsicCall, Intrinsics, Invoked, Run, Value, VmError,
    VmOptions,
};

/// Answers `Object.ReferenceEquals(a, b)` by calling `method` on `a` with
/// `b`: as a `call`, or as a `callvirt`.
struct Calls {
    method: MemberToken,
    virtually: bool,
}

impl Intrinsics for Calls {
    fn call(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        if method != WellKnownMethod::Object(ObjectMethod::ReferenceEquals) {
            return DefaultIntrinsics::SANDBOXED.call(method, call);
        }
        let [receiver, argument] = <[Value; 2]>::try_from(call.pop_args()).unwrap();
        let invoked = if self.virtually {
            call.call_virtual(self.method.clone(), &receiver, &[argument])
        } else {
            call.call_method(self.method.clone(), Some(receiver), &[argument])
        };
        match invoked {
            Invoked::Value(value) => Intrinsic::Value(value),
            Invoked::Threw(thrown) => Intrinsic::Threw(thrown),
            Invoked::Void | Invoked::NoOverride | Invoked::Unevaluable => Intrinsic::Unevaluable,
        }
    }

    fn construct(&self, method: WellKnownMethod, call: &mut IntrinsicCall<'_>) -> Intrinsic {
        DefaultIntrinsics::SANDBOXED.construct(method, call)
    }

    fn static_field(&self, field: WellKnownField) -> Intrinsic {
        DefaultIntrinsics::SANDBOXED.static_field(field)
    }
}

struct Fixture {
    /// Keeps the methods' bodies alive.
    _module: Module,
    /// `Base::Scale`, which `Derived` overrides.
    scale: Entry<Method>,
    /// `static object OnDerived() => ReferenceEquals(new Derived(), "fiver");`
    on_derived: Entry<Method>,
    /// `static object OnNull() => ReferenceEquals(null, "fiver");`
    on_null: Entry<Method>,
}

fn fixture() -> Fixture {
    let mut module = Module::new("Calls", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let reference_equals = module
        .import_well_known_method(ObjectMethod::ReferenceEquals)
        .unwrap();
    let length = module
        .import_well_known_method(StringMethod::GetLength)
        .unwrap();
    let mut class = |name: &str, base: TypeDefOrRef, factor: i32, flags: MethodFlags| {
        let ty = module.add_type(TypeDef::new(
            TypeAttributes::Public,
            "Calls",
            name,
            Some(base),
        ));
        let ctor = ty.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
            e.ret();
        })));
        // virtual int Scale(string text) => text.Length * factor;
        let length = length.clone();
        let scale = ty.add_method(
            Method::new(
                MethodFlags::Public | MethodFlags::Virtual | MethodFlags::HideBySig | flags,
                "Scale",
                MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::STRING]),
            )
            .with_body(Emitter::build(move |e| {
                e.ldarg(1).callvirt(length);
                e.ldc_i4(factor).op(OpCode::Mul).ret();
            })),
        );
        (ty, ctor, scale)
    };
    let (base, _, scale) = class("Base", object, 2, MethodFlags::NewSlot);
    let (_, new_derived, _) = class(
        "Derived",
        TypeDefOrRef::TypeDef(base),
        10,
        MethodFlags::empty(),
    );
    let holder = module.add_static_class("Calls", "Holder").unwrap();
    let entry = |name: &str, receiver: Option<Entry<Method>>| {
        let call = reference_equals.clone();
        holder.add_method(
            Method::public_static(name, MethodSig::new_static(TypeSig::OBJECT, vec![])).with_body(
                Emitter::build(move |e| {
                    match receiver {
                        Some(ctor) => e.newobj(ctor),
                        None => e.op(OpCode::Ldnull),
                    };
                    e.ldstr("fiver").call(call).ret();
                }),
            ),
        )
    };
    let on_derived = entry("OnDerived", Some(new_derived));
    let on_null = entry("OnNull", None);
    Fixture {
        _module: module,
        scale,
        on_derived,
        on_null,
    }
}

fn run(method: &Entry<Method>, handler: &Calls) -> Result<Value, VmError> {
    let options = VmOptions {
        host: Host {
            intrinsics: handler,
            ..Host::default()
        },
        ..VmOptions::default()
    };
    Run::method(method).options(options).explained()
}

#[test]
fn call_method_runs_the_method_it_names() {
    let f = fixture();
    let handler = Calls {
        method: f.scale.clone().into(),
        virtually: false,
    };
    assert_eq!(run(&f.on_derived, &handler).unwrap(), Value::I32(10));
}

#[test]
fn call_virtual_runs_the_receivers_override() {
    let f = fixture();
    let handler = Calls {
        method: f.scale.clone().into(),
        virtually: true,
    };
    assert_eq!(run(&f.on_derived, &handler).unwrap(), Value::I32(50));
}

#[test]
fn call_virtual_on_null_throws() {
    let f = fixture();
    let handler = Calls {
        method: f.scale.clone().into(),
        virtually: true,
    };
    match run(&f.on_null, &handler) {
        Err(VmError::Threw { description, .. }) => {
            assert_eq!(description, "System.NullReferenceException")
        }
        other => panic!("expected a NullReferenceException, got {other:?}"),
    }
}
