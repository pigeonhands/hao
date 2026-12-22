//! The deobfuscator must leave no obfuscation *residue* in a method body it
//! cleans — and removing that residue must not change what the method computes.
//!
//! Two gaps this guards, both seen on real default-set output:
//!
//! - a control-flow-flattening **state register** left behind as a dead
//!   self-referential local (`num ^= c; …`, never observed) — removed by faint-
//!   local elimination (`engine::faint`);
//! - a **field proxy** (`get_N() { ldsfld F; ret }`) left on the user's own type —
//!   inlined back to a direct field access and the dead proxy method removed
//!   (`engine::proxies`).

use hao::dotnet::il::OpCode;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use hao_obf::pipeline::Protection;
use hao_obf::{BuiltinProtection, Obfuscator};
use hao_vm::{Run, StaticStore, Value};

fn eval_i32(body: &hao::dotnet::il::MethodBody, arg: i32) -> i32 {
    match Run::body(body)
        .args(&[Value::I32(arg)])
        .statics(&mut StaticStore::new())
        .value()
    {
        Some(Value::I32(n)) => n,
        other => panic!("expected an i32 result, got {other:?}"),
    }
}

/// Removing a faint local must be behaviour-preserving. Build a straight-line
/// method `M(x) = { dead = 999; dead ^= x; return x + 1; }` whose `dead` local is
/// faint, run the real `cleanup` pass (which drives faint elimination), and
/// assert — by *executing* the body before and after through the hao-vm
/// interpreter — that the result is unchanged and the dead work is gone.
#[test]
fn faint_removal_preserves_value() {
    use hao_deob::engine::blocks::Blocks;
    use hao_deob::engine::cleanup::cleanup;

    let body = Emitter::build(|e| {
        let dead = e.declare_local(TypeSig::INT32);
        e.ldc_i4(999);
        e.stloc(dead);
        e.ldloc(dead);
        e.ldarg(0);
        e.op(OpCode::Xor);
        e.stloc(dead);
        e.ldarg(0);
        e.ldc_i4(1);
        e.op(OpCode::Add);
        e.ret();
    });

    let before = eval_i32(&body, 7);
    assert_eq!(before, 8);

    let mut blocks = Blocks::from_body(&body).unwrap();
    assert!(
        cleanup(&mut blocks),
        "cleanup should remove the faint local's work"
    );
    let cleaned = blocks.to_body();

    assert_eq!(
        eval_i32(&cleaned, 7),
        before,
        "cleanup must preserve behaviour"
    );
    assert!(
        cleaned.instructions.len() < body.instructions.len(),
        "the dead computation should be gone"
    );
}

/// The default-on set minus the protections the user excludes for a readable
/// round-trip: rename (keeps names), opaque-predicates, and typescramble.
fn default_obf() -> Obfuscator {
    BuiltinProtection::default_set()
        .into_iter()
        .filter(|p| {
            !matches!(
                Protection::name(p),
                "rename" | "opaque-predicates" | "typescramble"
            )
        })
        .fold(Obfuscator::new(), |o, p| o.add_protection(p))
        .with_seed(1)
}

/// `static class Program { static string[] Messages = new string[1]; static
/// string Lookup(int code) { if (code < 0) return "nope"; return
/// Messages[code]; } }` — a branch
/// (→ flattening → a dead state local), a static-field read (→ field proxy) and a
/// string literal (→ the constants pass, whose injected `HaoStrings` lets the
/// pipeline recognise hao-obf).
///
/// `Program` is internal (reached from a public `Api.Find`): the field proxies
/// hao-obf adds to it are then invisible to other assemblies, so the
/// deobfuscator may delete them (on a public type they would be public API and
/// stay).
fn module_with_field_branch_and_string() -> Module {
    let mut m = Module::new("App", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let program = m.add_static_class("", "Program").unwrap();
    {
        let mut td = program.get_mut();
        td.flags = (td.flags & !TypeAttributes::VisibilityMask) | TypeAttributes::NotPublic;
    }
    let messages = program.add_field(Field::new(
        FieldFlags::Private | FieldFlags::Static,
        "Messages",
        FieldSig {
            ty: TypeSig::sz_array(TypeSig::STRING),
        },
    ));
    // Assigned, so the read is not of a never-written static (which is null
    // for good, and folded as such).
    let string = m.corlib_type(SystemType::String).unwrap();
    program.add_method(Method::new_cctor().with_body(Emitter::build({
        let messages = messages.clone();
        move |e| {
            e.ldc_i4(1);
            e.newarr(string.clone());
            e.stsfld(messages.clone());
            e.ret();
        }
    })));
    let lookup = program.add_method(
        Method::public_static(
            "Lookup",
            MethodSig::new_static(TypeSig::STRING, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(move |e| {
            let neg = e.label();
            e.ldarg(0);
            e.ldc_i4(0);
            e.branch(OpCode::Blt, neg);
            e.ldsfld(messages.clone());
            e.ldarg(0);
            e.op(OpCode::Ldelem_Ref);
            e.ret();
            e.mark(neg);
            e.ldstr("nope");
            e.ret();
        })),
    );
    // The public surface that keeps `Program` alive.
    let api = m.add_static_class("", "Api").unwrap();
    api.add_method(
        Method::public_static(
            "Find",
            MethodSig::new_static(TypeSig::STRING, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(move |e| {
            e.ldarg(0);
            e.call(lookup.clone());
            e.ret();
        })),
    );
    m
}

fn program_type(module: &Module) -> Entry<TypeDef> {
    module
        .all_types()
        .into_iter()
        .find(|t| t.get().name == "Program")
        .expect("Program type survives")
}

#[test]
fn pipeline_cleans_field_proxy_and_dead_state() {
    let mut module = module_with_field_branch_and_string();
    default_obf().obfuscate(&mut module).unwrap();

    // Sanity: the obfuscation added proxy methods to Program.
    assert!(
        program_type(&module).get().methods.len() > 1,
        "field proxy should add getter methods to Program"
    );

    // Deobfuscate a fresh read of the written bytes.
    let module = Module::from_bytes(&module.write().unwrap()).unwrap();
    let clean = hao_deob::Pipeline::with_builtins().run(module).unwrap();

    let program = program_type(&clean);
    let pg = program.get();
    // Every field-proxy getter is gone: only the real method (and any compiler
    // special, e.g. a `.cctor`) remains, none of them a thin field accessor.
    assert!(
        pg.methods.iter().any(|m| m.get().name == "Lookup"),
        "the real method survives"
    );
    let proxy_names: Vec<String> = pg
        .methods
        .iter()
        .map(|m| m.get().name.clone())
        .filter(|n| n.starts_with("get_") || n.starts_with("set_"))
        .collect();
    assert!(
        proxy_names.is_empty(),
        "field-proxy accessors should be removed, found: {proxy_names:?}"
    );

    let lookup = pg
        .methods
        .iter()
        .find(|m| m.get().name == "Lookup")
        .unwrap()
        .get()
        .body
        .clone()
        .unwrap();

    // The field read is a direct ldsfld again (proxy inlined)…
    assert!(
        lookup
            .instructions
            .iter()
            .any(|i| i.opcode == OpCode::Ldsfld),
        "the field read should be inlined back to a direct ldsfld"
    );
    // …the flattening is reversed (no dispatcher switch) and its dead state
    // register is pruned (the method had no locals to begin with)…
    assert!(
        !lookup
            .instructions
            .iter()
            .any(|i| i.opcode == OpCode::Switch),
        "control-flow flattening should be reversed"
    );
    assert!(
        lookup.locals.is_empty(),
        "the dead flattening state local should be pruned, found {} locals",
        lookup.locals.len()
    );
    // …and the string literal is recovered.
    assert!(
        lookup
            .instructions
            .iter()
            .any(|i| matches!(&i.operand, hao::dotnet::il::Operand::String(s) if s == "nope")),
        "the encrypted string literal should be recovered"
    );
}
