use super::*;
use hao::dotnet::entries::{MemberRef, TypeSpec};
use hao::dotnet::signature::FieldSig;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;

fn bare_module() -> Module {
    Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9))
}

/// Bug #4: a static field written through a `MemberRef` on a generic-type
/// instantiation (`Pool`1<int>::Values`) — not a bare `FieldDef` token — is
/// still detected as a runtime write, so a `FieldDef`-token read of the same
/// field is not folded to a stale cctor-time value.
#[test]
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
fn memberref_stsfld_counts_as_runtime_write() {
    let mut module = bare_module();
    let object = module.corlib_type(SystemType::Object).unwrap();
    // A generic holder `Pool`1<T>` with a static `Values` field.
    let pool = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "",
        "Pool`1",
        Some(object),
    ));
    let field = pool.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "Values",
        FieldSig { ty: TypeSig::INT32 },
    ));
    // A MemberRef reaching `Values` through the closed instantiation.
    let closed = Entry::new(TypeSpec {
        signature: TypeSig::generic_class(
            TypeDefOrRef::TypeDef(pool.clone()),
            vec![TypeSig::INT32],
        ),
        custom_attributes: Vec::new(),
    });
    let values_ref = Entry::new(MemberRef {
        parent: MemberRefParent::TypeSpec(closed),
        name: "Values".into(),
        signature: MemberRefSig::Field(FieldSig { ty: TypeSig::INT32 }),
        custom_attributes: Vec::new(),
    });
    let token: MemberToken = values_ref.into();
    // A non-cctor method writing the static through the MemberRef token.
    pool.add_method(void_method(
        "Mut",
        Emitter::build({
            let token = token.clone();
            move |e| {
                e.ldc_i4(7);
                e.emit(Instruction::new(
                    OpCode::Stsfld,
                    Operand::Token(token.clone()),
                ));
                e.ret();
            }
        }),
    ));

    let methods = module.all_methods();
    let written = runtime_written_statics(
        &module,
        &methods,
        &initialization(&module, &methods),
        &mut HashSet::new(),
    );
    assert!(
        written.contains(&field),
        "a MemberRef stsfld must mark the resolved FieldDef as runtime-written"
    );
    // The resolver maps the MemberRef to that same FieldDef.
    assert!(token
        .resolve_field(&module)
        .is_some_and(|f| f.ptr_eq(&field)));
}

fn void_method(name: &str, body: MethodBody) -> Method {
    Method::public_static(name, MethodSig::new_static(TypeSig::VOID, vec![])).with_body(body)
}

fn cctor_method(body: MethodBody) -> Method {
    Method::new(
        MethodFlags::Private
            | MethodFlags::Static
            | MethodFlags::RTSpecialName
            | MethodFlags::SpecialName,
        ".cctor",
        MethodSig::new_static(TypeSig::VOID, vec![]),
    )
    .with_body(body)
}

fn int_static(holder: &Entry<TypeDef>, name: &str) -> Entry<Field> {
    holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        name,
        FieldSig { ty: TypeSig::INT32 },
    ))
}

/// Bug #2: a `.cctor` that bails partway (here an unknown `brtrue` stops the
/// run with a partial store) must taint the statics it wrote, so a later read
/// is not folded to that half-run value. A cctor that runs to `ret` must not
/// taint its statics.
#[test]
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
fn bailed_cctor_taints_its_partial_stores_but_completed_does_not() {
    let mut module = bare_module();

    // H::.cctor: F = 999; if (Environment.ProcessorCount != 0) {} else { F = 42; }
    // — the strict run stops at the environment read, leaving F = 999.
    let cpus = module
        .import_well_known_method(hao::prelude::well_known::WellKnownMethod::Environment(
            hao::prelude::well_known::EnvironmentMethod::GetProcessorCount,
        ))
        .unwrap();
    let holder = module.add_static_class("", "H").unwrap();
    let f = int_static(&holder, "F");
    holder.add_method(cctor_method(Emitter::build({
        let f = f.clone();
        move |e| {
            let done = e.label();
            e.ldc_i4(999);
            e.stsfld(f.clone());
            e.call(&cpus); // impure -> the run stops here
            e.branch(OpCode::Brtrue, done);
            e.ldc_i4(42);
            e.stsfld(f.clone());
            e.mark(done);
            e.ret();
        }
    })));

    // H2::.cctor: F2 = 7; ret  — runs to completion.
    let holder2 = module.add_static_class("", "H2").unwrap();
    let f2 = int_static(&holder2, "F2");
    holder2.add_method(cctor_method(Emitter::build({
        let f2 = f2.clone();
        move |e| {
            e.ldc_i4(7);
            e.stsfld(f2.clone());
            e.ret();
        }
    })));

    let methods = module.all_methods();
    let mut statics = StaticStore::new();
    let resources = ModuleResources::new(&module);
    let incomplete = run_initializers(
        &module,
        &methods,
        &mut statics,
        &mut RunCache::new(),
        &resources,
    );

    assert!(
        incomplete.fields.contains(&f),
        "a bailed cctor must taint the static it partially wrote"
    );
    assert!(
        !incomplete.fields.contains(&f2),
        "a cctor that ran to ret must not taint its static"
    );
}

/// Bug #3: a static written only through a stored address (`ldsflda …;
/// stind`) — not a direct `stsfld` — is still a runtime write, so it must
/// not be folded as readonly.
#[test]
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
fn ldsflda_counts_as_runtime_write() {
    let mut module = bare_module();
    let holder = module.add_static_class("", "H").unwrap();
    let field = holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "K",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let f = field.clone();
    holder.add_method(void_method(
        "Mut",
        Emitter::build(move |e| {
            e.emit(Instruction::new(
                OpCode::Ldsflda,
                Operand::Token(MemberToken::Field(f.clone())),
            ));
            e.ldc_i4(7);
            e.op(OpCode::Stind_I4);
            e.ret();
        }),
    ));

    let methods = module.all_methods();
    let written = runtime_written_statics(
        &module,
        &methods,
        &initialization(&module, &methods),
        &mut HashSet::new(),
    );
    assert!(
        written.contains(&field),
        "ldsflda must mark the static as runtime-written"
    );
}

/// Bug #2: a static array whose elements are mutated at runtime (`ldsfld A;
/// idx; val; stelem`) is detected, so its reads are not folded to stale
/// cctor-time elements.
#[test]
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
fn stelem_marks_static_array_as_mutated() {
    let mut module = bare_module();
    let holder = module.add_static_class("", "H").unwrap();
    let field = holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "A",
        FieldSig {
            ty: TypeSig::sz_array(TypeSig::INT32),
        },
    ));
    let a = field.clone();
    holder.add_method(void_method(
        "Mut",
        Emitter::build(move |e| {
            e.ldsfld(a.clone()); // array
            e.ldc_i4(0); // index
            e.ldc_i4(42); // value
            e.op(OpCode::Stelem_I4);
            e.ret();
        }),
    ));

    let methods = module.all_methods();
    let mutated = runtime_mutated_reference_statics(
        &module,
        &methods,
        &initialization(&module, &methods),
        &mut HashSet::new(),
    );
    assert!(
        mutated.contains(&field),
        "stelem into a static array must mark it mutated"
    );
}

/// Bug #2 (no false positive): a read-only pool access (`ldsfld A; idx;
/// ldelem`) — the ConfuserEx constant-pool shape — is NOT flagged mutated,
/// so it still folds.
#[test]
#[allow(clippy::mutable_key_type)] // Entry hashes by pointer identity; see `decrypt`.
fn readonly_array_read_is_not_marked_mutated() {
    let mut module = bare_module();
    let holder = module.add_static_class("", "H").unwrap();
    let field = holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "A",
        FieldSig {
            ty: TypeSig::sz_array(TypeSig::INT32),
        },
    ));
    let a = field.clone();
    holder.add_method(void_method(
        "Read",
        Emitter::build(move |e| {
            e.ldsfld(a.clone());
            e.ldc_i4(0);
            e.op(OpCode::Ldelem_I4);
            e.op(OpCode::Pop);
            e.ret();
        }),
    ));

    let methods = module.all_methods();
    let mutated = runtime_mutated_reference_statics(
        &module,
        &methods,
        &initialization(&module, &methods),
        &mut HashSet::new(),
    );
    assert!(
        !mutated.contains(&field),
        "a read-only pool access must not be flagged mutated"
    );
}

/// A decrypter whose result has no literal (here an array) is evaluated but its
/// call stays, so it must not count: a count means the module changed, and the
/// engine would repeat every round up to its limit.
#[test]
fn a_call_left_in_place_is_not_counted() {
    let mut module = bare_module();
    let int = module.corlib_type(SystemType::Int32).unwrap();
    let holder = module.add_static_class("", "H").unwrap();
    let make = holder.add_method(
        Method::public_static(
            "Make",
            MethodSig::new_static(TypeSig::sz_array(TypeSig::INT32), vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).newarr(int).ret();
        })),
    );
    let caller = holder.add_method(void_method(
        "Caller",
        Emitter::build(|e| {
            e.ldc_i4(3).call(make).op(OpCode::Pop).ret();
        }),
    ));
    let before = caller.get().body.clone();

    assert_eq!(decrypt(&mut module), 0);
    assert_eq!(caller.get().body, before);
}

/// The initialization order of `module`.
fn initialization(module: &Module, methods: &[Entry<Method>]) -> Initialization {
    Initialization::of(module, methods, |method| {
        method.get().is_externally_visible()
    })
}
