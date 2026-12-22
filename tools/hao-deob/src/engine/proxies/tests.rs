use super::forwarders::forwarder_target;
use super::*;
use hao::dotnet::entries::TypeDefOrRef;
use hao::dotnet::entries::{Field, TypeDef};
use hao::dotnet::il::Emitter;
use hao::dotnet::il::{Instruction, OpCode, Operand};
use hao::dotnet::md::streams::tables_stream::MethodFlags;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

/// Asserts a method's regenerated body is valid IL (writing the module runs
/// the IL writer's branch/stack validation).
fn assert_valid(module: &Module) {
    module
        .write()
        .expect("deobfuscated IL must be writable (valid stack)");
}

/// The simple name of the first call in `method`'s body.
fn first_call_target(method: &Entry<Method>) -> Option<String> {
    method
        .get()
        .body
        .as_ref()?
        .instructions
        .iter()
        .find(|i| i.is_call())
        .and_then(|i| i.callee())
        .map(|t| t.name())
}

/// Builds `App.P` with a private static `int F`, a getter proxy
/// `static int get_0() { return F; }`, and a caller `static int Use() { return
/// get_0(); }`, returning `(module, use_method)`.
fn module_with_static_field_getter() -> (Module, Entry<Method>) {
    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = internal_static_class(&mut module);
    let field = holder.add_field(Field::new(
        FieldFlags::Private | FieldFlags::Static,
        "F",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let getter = holder.add_method(
        Method::public_static("get_0", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build({
                let field = field.clone();
                move |e| {
                    e.ldsfld(field.clone());
                    e.ret();
                }
            }),
        ),
    );
    let use_m = holder.add_method(
        Method::public_static("Use", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(move |e| {
                e.call(getter.clone());
                e.ret();
            }),
        ),
    );
    (module, use_m)
}

/// An internal `static class App.P`: no other assembly sees its members.
fn internal_static_class(module: &mut Module) -> Entry<TypeDef> {
    let holder = module.add_static_class("App", "P").unwrap();
    {
        let mut td = holder.get_mut();
        td.flags = (td.flags & !TypeAttributes::VisibilityMask) | TypeAttributes::NotPublic;
    }
    holder
}

/// A public accessor on a public type is API another assembly may call:
/// its callers here are redirected, but the method stays.
#[test]
fn keeps_an_externally_visible_accessor() {
    let (mut module, use_m) = module_with_static_field_getter();
    let holder = use_m.get().declaring_type.upgrade().unwrap();
    {
        let mut td = holder.get_mut();
        td.flags = (td.flags & !TypeAttributes::VisibilityMask) | TypeAttributes::Public;
    }
    assert!(inline_forwarders(&mut module) >= 1);
    assert!(method_named(&module, "get_0"), "public API is kept");
    assert_valid(&module);
}

fn method_named(module: &Module, name: &str) -> bool {
    module.all_methods().iter().any(|m| m.get().name == name)
}

#[test]
fn inlines_and_removes_static_field_getter() {
    let (mut module, use_m) = module_with_static_field_getter();
    assert!(inline_forwarders(&mut module) >= 1);
    // The call became a direct `ldsfld F`.
    let body = use_m.get().body.clone().unwrap();
    assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Ldsfld));
    assert!(!body.instructions.iter().any(|i| i.is_call()));
    // The now-dead getter proxy is gone.
    assert!(!method_named(&module, "get_0"), "dead field proxy removed");
    assert_valid(&module);
}

#[test]
fn inlines_and_removes_static_field_setter() {
    // static void set_0(int v) { F = v; }  caller: set_0(3).
    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = internal_static_class(&mut module);
    let field = holder.add_field(Field::new(
        FieldFlags::Private | FieldFlags::Static,
        "F",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let setter = holder.add_method(
        Method::public_static(
            "set_0",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build({
            let field = field.clone();
            move |e| {
                e.ldarg(0);
                e.stsfld(field.clone());
                e.ret();
            }
        })),
    );
    let caller = holder.add_method(
        Method::public_static("Use", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(move |e| {
                e.ldc_i4(3);
                e.call(setter.clone());
                e.ret();
            }),
        ),
    );
    assert!(inline_forwarders(&mut module) >= 1);
    let body = caller.get().body.clone().unwrap();
    assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Stsfld));
    assert!(!body.instructions.iter().any(|i| i.is_call()));
    assert!(!method_named(&module, "set_0"), "dead field proxy removed");
    assert_valid(&module);
}

#[test]
fn keeps_a_property_accessor_its_property_still_names() {
    // `static int Value { set; }` called once: the call is inlined, but the
    // property still refers to its setter.
    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = internal_static_class(&mut module);
    let field = holder.add_field(Field::new(
        FieldFlags::Private | FieldFlags::Static,
        "F",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let setter = holder.add_method(
        Method::public_static(
            "set_Value",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).stsfld(field).ret();
        })),
    );
    holder.add_property(Property {
        flags: PropertyFlags::empty(),
        name: "Value".into(),
        signature: PropertySig {
            has_this: false,
            ty: TypeSig::INT32,
            params: vec![],
        },
        constant: None,
        getter: None,
        setter: Some(setter.clone()),
        other_methods: vec![],
        custom_attributes: vec![],
    });
    holder.add_method(
        Method::public_static("Use", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.ldc_i4(3).call(setter).ret();
            }),
        ),
    );

    assert!(inline_forwarders(&mut module) >= 1);
    assert!(method_named(&module, "set_Value"));
    assert_valid(&module);
}

#[test]
fn keeps_user_method_that_becomes_a_field_access_after_inlining() {
    // A user method `Wrap()` whose body is `call get_0; ret` becomes
    // `ldsfld F; ret` once the proxy is inlined — but it was *not* a field
    // accessor before inlining, so it must not be mistaken for a proxy and
    // removed, even though it ends up unreferenced.
    let (mut module, _use_m) = module_with_static_field_getter();
    let holder = module
        .all_types()
        .into_iter()
        .find(|t| t.get().name == "P")
        .unwrap();
    let getter = holder
        .get()
        .methods
        .iter()
        .find(|m| m.get().name == "get_0")
        .unwrap()
        .clone();
    let wrap = holder.add_method(
        Method::public_static("Wrap", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(move |e| {
                e.call(getter.clone());
                e.ret();
            }),
        ),
    );
    inline_forwarders(&mut module);
    assert!(
        method_named(&module, "Wrap"),
        "a method that merely becomes thin is kept"
    );
    let body = wrap.get().body.clone().unwrap();
    assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Ldsfld));
    assert_valid(&module);
}

#[test]
fn inlines_instance_thin_forwarder() {
    // class C { int Target(int a){..}  int Fwd(int a){ return this.Target(a); }
    //           int Caller(int a){ return this.Fwd(a); } }
    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let c = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "App",
        "C",
        Some(object),
    ));

    let target = c.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Target",
            MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(1);
            e.ret();
        })),
    );
    let fwd = c.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Fwd",
            MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build({
            let target = target.clone();
            move |e| {
                e.ldarg(0); // this
                e.ldarg(1);
                e.call(target.clone());
                e.ret();
            }
        })),
    );
    let caller = c.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Caller",
            MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(move |e| {
            e.ldarg(0);
            e.ldarg(1);
            e.call(fwd.clone());
            e.ret();
        })),
    );

    assert_eq!(inline_forwarders(&mut module), 1);
    assert_eq!(first_call_target(&caller).as_deref(), Some("Target"));
    assert_valid(&module);
}

#[test]
fn leaves_virtual_forwarder_alone() {
    // A virtual forwarder must not be inlined — redirecting it could change
    // dispatch.
    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let c = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "App",
        "C",
        Some(object),
    ));
    let target = c.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Target",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .with_body(Emitter::build(|e| {
            e.ldc_i4(1);
            e.ret();
        })),
    );
    let vfwd = c.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Virtual | MethodFlags::NewSlot,
            "VFwd",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .with_body(Emitter::build(move |e| {
            e.ldarg(0);
            e.call(target.clone());
            e.ret();
        })),
    );
    assert!(forwarder_target(&vfwd).is_none());
    assert_eq!(inline_forwarders(&mut module), 0);
}

#[test]
fn inlines_static_delegate_dispatch() {
    // A static delegate field bound to a static Target in the cctor, invoked
    // via `ldsfld F; <arg>; callvirt Invoke` — restored to `call Target`.
    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let delegate_base = module.corlib_type(SystemType::MulticastDelegate).unwrap();

    // A delegate type with a 2-arg ctor and an Invoke(int)->int.
    let del = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "App",
        "D",
        Some(delegate_base),
    ));
    let del_ctor = del.add_method(Method::new_ctor(vec![TypeSig::OBJECT, TypeSig::NATIVE_INT]));
    let invoke = del.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Virtual | MethodFlags::NewSlot,
        "Invoke",
        MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
    ));

    let holder = module.add_static_class("App", "P").unwrap();
    let target = holder.add_method(
        Method::public_static(
            "Target",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0);
            e.ret();
        })),
    );
    let field = holder.add_field(Field::new(
        FieldFlags::Private | FieldFlags::Static,
        "d",
        FieldSig {
            ty: TypeSig::class(TypeDefOrRef::TypeDef(del.clone())),
        },
    ));
    // cctor: d = new D(null, &Target);
    holder.add_method(
        Method::new(
            MethodFlags::Private
                | MethodFlags::Static
                | MethodFlags::RTSpecialName
                | MethodFlags::SpecialName,
            ".cctor",
            MethodSig::new_static(TypeSig::VOID, vec![]),
        )
        .with_body(Emitter::build({
            let (target, del_ctor, field) = (target.clone(), del_ctor, field.clone());
            move |e| {
                e.ldnull();
                e.emit(Instruction::new(
                    OpCode::Ldftn,
                    Operand::Token(target.clone().into()),
                ));
                e.newobj(del_ctor.clone());
                e.stsfld(field.clone());
                e.ret();
            }
        })),
    );
    // Caller: return d.Invoke(arg0);
    let caller = holder.add_method(
        Method::public_static(
            "Caller",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build({
            let (field, invoke) = (field.clone(), invoke.clone());
            move |e| {
                e.ldsfld(field.clone());
                e.ldarg(0);
                e.callvirt(invoke.clone());
                e.ret();
            }
        })),
    );

    assert_eq!(inline_forwarders(&mut module), 1);
    assert_eq!(first_call_target(&caller).as_deref(), Some("Target"));
    // The field load is gone; the call is now static.
    let body = caller.get().body.clone().unwrap();
    assert!(!body.instructions.iter().any(|i| i.opcode == OpCode::Ldsfld));
    assert!(body
        .instructions
        .iter()
        .any(|i| i.opcode == OpCode::Call
            && i.callee().map(|t| t.name()).as_deref() == Some("Target")));
    assert_valid(&module);
}

#[test]
fn leaves_non_cctor_delegate_binding_alone() {
    // The same static-delegate shape, but bound in an ordinary static method
    // instead of a `.cctor`. The field is null until `Init` runs, so an
    // `Invoke` before it would throw — the dispatch is not a constant and
    // must not be folded to a direct call.
    let mut module = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();

    let del = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "App",
        "D",
        Some(object.clone()),
    ));
    let del_ctor = del.add_method(Method::new_ctor(vec![TypeSig::OBJECT, TypeSig::NATIVE_INT]));
    let invoke = del.add_method(Method::new(
        MethodFlags::Public | MethodFlags::Virtual | MethodFlags::NewSlot,
        "Invoke",
        MethodSig::new_instance(TypeSig::INT32, vec![TypeSig::INT32]),
    ));

    let holder = module.add_static_class("App", "P").unwrap();
    let target = holder.add_method(
        Method::public_static(
            "Target",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0);
            e.ret();
        })),
    );
    let field = holder.add_field(Field::new(
        FieldFlags::Private | FieldFlags::Static,
        "d",
        FieldSig {
            ty: TypeSig::class(TypeDefOrRef::TypeDef(del.clone())),
        },
    ));
    // A plain static `Init` (not a `.cctor`) binds the delegate.
    holder.add_method(
        Method::public_static("Init", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build({
                let (target, del_ctor, field) = (target.clone(), del_ctor, field.clone());
                move |e| {
                    e.ldnull();
                    e.emit(Instruction::new(
                        OpCode::Ldftn,
                        Operand::Token(target.clone().into()),
                    ));
                    e.newobj(del_ctor.clone());
                    e.stsfld(field.clone());
                    e.ret();
                }
            }),
        ),
    );
    let caller = holder.add_method(
        Method::public_static(
            "Caller",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build({
            let (field, invoke) = (field.clone(), invoke.clone());
            move |e| {
                e.ldsfld(field.clone());
                e.ldarg(0);
                e.callvirt(invoke.clone());
                e.ret();
            }
        })),
    );

    assert_eq!(inline_forwarders(&mut module), 0);
    // The dispatch is untouched: the field load and the Invoke remain.
    let body = caller.get().body.clone().unwrap();
    assert!(body.instructions.iter().any(|i| i.opcode == OpCode::Ldsfld));
    assert!(body
        .instructions
        .iter()
        .any(|i| i.opcode == OpCode::Callvirt
            && i.callee().map(|t| t.name()).as_deref() == Some("Invoke")));
}
