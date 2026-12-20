use super::*;
use crate::value::FloatWidth;
use hao::dotnet::il::{Emitter, OpCode};
use hao::dotnet::signature::TypeSig;

#[test]
fn float_unordered_branch_with_nan() {
    // return (arg0 ? arg1) ? 1 : 0, built once per comparison opcode. The
    // `.un` forms branch on a NaN operand (unordered); the ordered forms do
    // not.
    let build = |op: OpCode| {
        Emitter::build(move |e| {
            let t = e.label();
            e.ldarg(0);
            e.ldarg(1);
            e.branch(op, t);
            e.ldc_i4(0);
            e.ret();
            e.mark(t);
            e.ldc_i4(1);
            e.ret();
        })
    };
    let nan = Value::F64(f64::NAN, FloatWidth::R8);
    // bgt.un: a NaN operand is unordered -> branch taken -> 1.
    assert_eq!(
        eval(
            &build(OpCode::Bgt_Un),
            &[nan.clone(), Value::F64(1.0, FloatWidth::R8)]
        ),
        Some(Value::I32(1))
    );
    // bgt (ordered): NaN -> not greater -> not taken -> 0.
    assert_eq!(
        eval(
            &build(OpCode::Bgt),
            &[nan.clone(), Value::F64(1.0, FloatWidth::R8)]
        ),
        Some(Value::I32(0))
    );
    // bge.un likewise branches on NaN; ble.un/blt.un too.
    assert_eq!(
        eval(
            &build(OpCode::Bge_Un),
            &[nan.clone(), Value::F64(1.0, FloatWidth::R8)]
        ),
        Some(Value::I32(1))
    );
    assert_eq!(
        eval(
            &build(OpCode::Blt_Un),
            &[nan.clone(), Value::F64(1.0, FloatWidth::R8)]
        ),
        Some(Value::I32(1))
    );
    // Without a NaN, unordered and ordered agree: 2.0 > 1.0 -> taken.
    assert_eq!(
        eval(
            &build(OpCode::Bgt_Un),
            &[
                Value::F64(2.0, FloatWidth::R8),
                Value::F64(1.0, FloatWidth::R8)
            ]
        ),
        Some(Value::I32(1))
    );
    assert_eq!(
        eval(
            &build(OpCode::Bgt_Un),
            &[
                Value::F64(1.0, FloatWidth::R8),
                Value::F64(2.0, FloatWidth::R8)
            ]
        ),
        Some(Value::I32(0))
    );
}

#[test]
fn evaluates_straight_line() {
    // return 6 * 7;
    let body = Emitter::build(|e| {
        e.ldc_i4(6);
        e.ldc_i4(7);
        e.op(OpCode::Mul);
        e.ret();
    });
    assert_eq!(eval(&body, &[]), Some(Value::I32(42)));
}

#[test]
fn evaluates_loop() {
    // int sum = 0; for (int i = 0; i < n; i++) sum += i; return sum;  (n = arg0)
    let body = Emitter::build(|e| {
        let sum = e.declare_local(TypeSig::INT32);
        let i = e.declare_local(TypeSig::INT32);
        let head = e.label();
        let body_l = e.label();
        e.ldc_i4(0);
        e.stloc(sum);
        e.ldc_i4(0);
        e.stloc(i);
        e.branch(OpCode::Br, head);
        e.mark(body_l);
        e.ldloc(sum);
        e.ldloc(i);
        e.op(OpCode::Add);
        e.stloc(sum);
        e.ldloc(i);
        e.ldc_i4(1);
        e.op(OpCode::Add);
        e.stloc(i);
        e.mark(head);
        e.ldloc(i);
        e.ldarg(0);
        e.branch(OpCode::Blt, body_l);
        e.ldloc(sum);
        e.ret();
    });
    // sum of 0..5 = 10
    assert_eq!(eval(&body, &[Value::I32(5)]), Some(Value::I32(10)));
}

#[test]
fn rejects_unknown_argument() {
    let body = Emitter::build(|e| {
        e.ldarg(0);
        e.ldc_i4(1);
        e.op(OpCode::Add);
        e.ret();
    });
    assert_eq!(eval(&body, &[Value::Unknown]), None);
}

#[test]
fn budget_stops_infinite_loop() {
    // for (;;) {}  — never returns
    let body = Emitter::build(|e| {
        let head = e.label();
        e.mark(head);
        e.branch(OpCode::Br, head);
    });
    assert_eq!(eval_with_budget(&body, &[], 10_000), None);
}

#[test]
fn evaluates_array() {
    use hao::dotnet::il::{Instruction, MethodBody};
    use OpCode::*;
    // int[] a = new int[2]; a[0] = 40; a[1] = 2; return a[0] + a[1];  == 42
    // Built by hand because hao has no `newarr` emitter helper; the type-token
    // operand is irrelevant to evaluation, so `simple` (no operand) suffices.
    let body = MethodBody {
        instructions: vec![
            Instruction::ldc_i4(2),
            Instruction::simple(Newarr),
            Instruction::simple(Stloc_0),
            Instruction::simple(Ldloc_0),
            Instruction::ldc_i4(0),
            Instruction::ldc_i4(40),
            Instruction::simple(Stelem_I4),
            Instruction::simple(Ldloc_0),
            Instruction::ldc_i4(1),
            Instruction::ldc_i4(2),
            Instruction::simple(Stelem_I4),
            Instruction::simple(Ldloc_0),
            Instruction::ldc_i4(0),
            Instruction::simple(Ldelem_I4),
            Instruction::simple(Ldloc_0),
            Instruction::ldc_i4(1),
            Instruction::simple(Ldelem_I4),
            Instruction::simple(Add),
            Instruction::simple(Ret),
        ],
        locals: vec![TypeSig::INT32],
        ..Default::default()
    };
    assert_eq!(eval(&body, &[]), Some(Value::I32(42)));
}

#[test]
fn evaluates_initialize_array_from_field_rva() {
    // int[] a = new int[4] {10,20,30,42}; return a[3];  — the array is filled
    // from a FieldRVA blob via RuntimeHelpers.InitializeArray, as ConfuserEx
    // loads its constant buffer.
    use hao::dotnet::il::{Instruction, MethodBody, OpCode};
    use hao::prelude::well_known::{RuntimeHelpersMethod, SystemType};
    use hao::prelude::*;

    let mut module = Module::new("Init", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let int32 = module.corlib_type(SystemType::Int32).unwrap();
    let init_array = module
        .import_well_known_method(RuntimeHelpersMethod::InitializeArray)
        .unwrap();
    let holder = module.add_static_class("Init", "Holder").unwrap();
    let mut field = Field::new(
        FieldFlags::Public | FieldFlags::Static | FieldFlags::HasFieldRVA,
        "Data",
        FieldSig { ty: TypeSig::INT32 },
    );
    field.initial_value = Some(
        [10i32, 20, 30, 42]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect(),
    );
    let data = holder.add_field(field);

    let body = MethodBody {
        instructions: vec![
            Instruction::ldc_i4(4),
            Instruction::newarr(int32),
            Instruction::simple(OpCode::Dup),
            Instruction::ldtoken(data),
            Instruction::call(init_array),
            Instruction::ldc_i4(3),
            Instruction::simple(OpCode::Ldelem_I4),
            Instruction::simple(OpCode::Ret),
        ],
        ..Default::default()
    };
    assert_eq!(eval(&body, &[]), Some(Value::I32(42)));
}

#[test]
fn evaluates_encoding_getstring() {
    // return Encoding.UTF8.GetString(new byte[]{'h','i'});  — the array comes
    // from FieldRVA, as a ConfuserEx string decrypter finalizes.
    use hao::dotnet::il::{Instruction, MethodBody, OpCode};
    use hao::prelude::well_known::{EncodingMethod, RuntimeHelpersMethod, SystemType};
    use hao::prelude::*;

    let mut module = Module::new("Enc", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let byte_ty = module.corlib_type(SystemType::Byte).unwrap();
    let init_array = module
        .import_well_known_method(RuntimeHelpersMethod::InitializeArray)
        .unwrap();
    let get_utf8 = module
        .import_well_known_method(EncodingMethod::GetUtf8)
        .unwrap();
    let get_string = module
        .import_well_known_method(EncodingMethod::GetString)
        .unwrap();
    let holder = module.add_static_class("Enc", "Holder").unwrap();
    let mut field = Field::new(
        FieldFlags::Public | FieldFlags::Static | FieldFlags::HasFieldRVA,
        "Data",
        FieldSig { ty: TypeSig::INT32 },
    );
    field.initial_value = Some(b"hi".to_vec());
    let data = holder.add_field(field);

    let body = MethodBody {
        instructions: vec![
            Instruction::call(get_utf8), // [Encoding]
            Instruction::ldc_i4(2),
            Instruction::newarr(byte_ty),     // [Encoding, array]
            Instruction::simple(OpCode::Dup), // [Encoding, array, array]
            Instruction::ldtoken(data),
            Instruction::call(init_array), // fills array -> [Encoding, array]
            Instruction::callvirt(get_string), // GetString(byte[]) -> [string]
            Instruction::simple(OpCode::Ret),
        ],
        ..Default::default()
    };
    assert_eq!(eval(&body, &[]), Some(Value::Str("hi".into())));
}

#[test]
fn reads_manifest_resource_through_provider() {
    use hao::dotnet::il::{Emitter, Instruction};
    use hao::prelude::well_known::{AssemblyMethod, StreamMethod};
    use hao::prelude::*;

    struct Res;
    impl ResourceProvider for Res {
        fn resource(&self, name: &str) -> Option<Vec<u8>> {
            (name == "res").then(|| vec![7u8, 8, 9])
        }
    }

    let mut module = Module::new("R", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let get_exec = module
        .import_well_known_method(AssemblyMethod::GetExecutingAssembly)
        .unwrap();
    let get_stream = module
        .import_well_known_method(AssemblyMethod::GetManifestResourceStream)
        .unwrap();
    let read_byte = module
        .import_well_known_method(StreamMethod::ReadByte)
        .unwrap();
    let holder = module.add_static_class("R", "Holder").unwrap();
    // static int FirstByte() =>
    //     Assembly.GetExecutingAssembly().GetManifestResourceStream("res").ReadByte();
    let first_byte = holder.add_method(
        Method::public_static("FirstByte", MethodSig::new_static(TypeSig::INT32, vec![]))
            .with_body(Emitter::build(|e| {
                e.emit(Instruction::call(get_exec));
                e.ldstr("res");
                e.callvirt(get_stream);
                e.callvirt(read_byte);
                e.ret();
            })),
    );

    // With a provider, the first resource byte is read.
    let mut statics = StaticStore::new();
    let got = run_method_with_options(
        &first_byte,
        &[],
        &mut statics,
        VmOptions {
            host: Host {
                intrinsics: &DefaultIntrinsics::default().with_resources(&Res),
                ..Host::default()
            },
            ..VmOptions::default()
        },
    );
    assert_eq!(got, Some(Value::I32(7)));

    // Without one, the resource stream is `Unknown` and the read can't fold.
    let mut statics = StaticStore::new();
    assert_eq!(
        run_method_with_options(&first_byte, &[], &mut statics, VmOptions::default()),
        None
    );
}

#[test]
fn static_fields_shared_across_runs() {
    use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
    use hao::prelude::*;

    let mut module = Module::new("St", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("St", "Holder").unwrap();
    let field = holder.add_field(Field::new(
        FieldFlags::Public | FieldFlags::Static,
        "S",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let tok = || Operand::Token(field.clone().into());

    // writer: S = 42;
    let writer = MethodBody {
        instructions: vec![
            Instruction::ldc_i4(42),
            Instruction::new(OpCode::Stsfld, tok()),
            Instruction::simple(OpCode::Ret),
        ],
        ..Default::default()
    };
    // reader: return S + 1;
    let reader = MethodBody {
        instructions: vec![
            Instruction::new(OpCode::Ldsfld, tok()),
            Instruction::ldc_i4(1),
            Instruction::simple(OpCode::Add),
            Instruction::simple(OpCode::Ret),
        ],
        ..Default::default()
    };

    let mut statics = StaticStore::new();
    // The general (stateless) path rejects a body touching statics; the
    // runners with a store accept it.
    assert_eq!(eval(&reader, &[]), None);
    assert!(!is_interpretable(&reader));
    assert!(is_interpretable_with_statics(&reader));
    // Before the writer runs, the static is unknown.
    assert_eq!(eval_with_statics(&reader, &[], &mut statics), None);
    // Run the writer, then the reader sees 42 and folds to 43.
    eval_with_statics(&writer, &[], &mut statics);
    assert_eq!(
        eval_with_statics(&reader, &[], &mut statics),
        Some(Value::I32(43))
    );
}

#[test]
fn executes_in_module_static_call() {
    // caller: return Helper(10) + 2;  Helper(x) = x * 4;  => 42
    use hao::dotnet::il::{Emitter, Instruction, MethodBody, OpCode};
    use hao::prelude::*;

    let mut module = Module::new("Calls", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Calls", "Holder").unwrap();
    let helper = holder.add_method(
        Method::public_static(
            "Helper",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0);
            e.ldc_i4(4);
            e.op(OpCode::Mul);
            e.ret();
        })),
    );

    let caller = MethodBody {
        instructions: vec![
            Instruction::ldc_i4(10),
            Instruction::call(helper),
            Instruction::ldc_i4(2),
            Instruction::simple(OpCode::Add),
            Instruction::simple(OpCode::Ret),
        ],
        ..Default::default()
    };
    // An in-module call is admitted (and recurse-interpreted) in both modes:
    // the helper is pure, so the stateless `eval` folds it just like the
    // stateful path. (Only *direct* ldsfld/stsfld in the caller is gated to
    // the stateful mode — a call is not itself a static access.)
    assert_eq!(eval(&caller, &[]), Some(Value::I32(42)));
    assert_eq!(
        eval_with_statics(&caller, &[], &mut StaticStore::new()),
        Some(Value::I32(42))
    );
}

#[test]
fn in_module_call_is_interpretable() {
    // Regression: the public `is_interpretable` gate must agree with the
    // runner. String-encryption rewrites every `ldstr "lit"` into
    // `ldstr "<enc>"; call Decoder(string)`, where the decoder is an
    // in-module method. The caller must still report interpretable — the
    // gate previously rejected any non-intrinsic in-module call, so an
    // obfuscated-but-runnable method showed as "not interpretable".
    use hao::dotnet::il::{Emitter, Instruction, MethodBody, OpCode};
    use hao::prelude::*;

    let mut module = Module::new("Enc", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Enc", "Strings").unwrap();
    // string Decode(string s) => s;  (shape only; the body is irrelevant to
    // the gate, which does not recurse into the callee).
    let decode = holder.add_method(
        Method::public_static(
            "Decode",
            MethodSig::new_static(TypeSig::STRING, vec![TypeSig::STRING]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0);
            e.ret();
        })),
    );

    // return Decode("<enc>");
    let caller = MethodBody {
        instructions: vec![
            Instruction::ldstr("<enc>"),
            Instruction::call(decode),
            Instruction::simple(OpCode::Ret),
        ],
        ..Default::default()
    };
    assert!(is_interpretable(&caller));
    // And it actually folds: the stateless `eval` follows the in-module call
    // (the identity decoder returns its argument).
    assert_eq!(eval(&caller, &[]), Some(Value::Str("<enc>".to_owned())));
}

#[test]
fn handles_ldloca_initobj_sizeof() {
    // int x; x = default(int); _ = sizeof(int); x = 7; return x;  => 7
    // (default-init + sizeof are the ceremony a generic decrypter carries;
    //  they must not break interpretation.)
    use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    let mut module = Module::new("G", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let int32 = module.corlib_type(SystemType::Int32).unwrap();
    let body = MethodBody {
        instructions: vec![
            Instruction::new(OpCode::Ldloca_S, Operand::Local(0)),
            Instruction::new(OpCode::Initobj, Operand::Token(int32.clone().into())),
            Instruction::new(OpCode::Sizeof, Operand::Token(int32.into())),
            Instruction::simple(OpCode::Pop),
            Instruction::ldc_i4(7),
            Instruction::simple(OpCode::Stloc_0),
            Instruction::simple(OpCode::Ldloc_0),
            Instruction::simple(OpCode::Ret),
        ],
        locals: vec![TypeSig::INT32],
        ..Default::default()
    };
    assert_eq!(eval(&body, &[]), Some(Value::I32(7)));
}

/// Builds a `public class Box` with one `int` field, a `.ctor(int)` that
/// stores it, and an instance `Get()` that returns it. Returns the module
/// (kept alive) plus the ctor and getter entries.
#[cfg(test)]
fn make_box_class() -> (
    hao::prelude::Module,
    hao::dotnet::entries::Entry<hao::dotnet::entries::Method>,
    hao::dotnet::entries::Entry<hao::dotnet::entries::Method>,
) {
    use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    let mut module = Module::new("Obj", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let class = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Obj",
        "Box",
        Some(object),
    ));
    let field = class.add_field(Field::new(
        FieldFlags::Public,
        "V",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let fld = || Operand::Token(field.clone().into());

    // .ctor(int x) { this.V = x; }
    let ctor = class.add_method(
        Method::new_ctor(vec![TypeSig::INT32]).with_body(MethodBody {
            instructions: vec![
                Instruction::simple(OpCode::Ldarg_0), // this
                Instruction::simple(OpCode::Ldarg_1), // x
                Instruction::new(OpCode::Stfld, fld()),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        }),
    );
    // int Get() { return this.V; }
    let get = class.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Get",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .with_body(MethodBody {
            instructions: vec![
                Instruction::simple(OpCode::Ldarg_0),
                Instruction::new(OpCode::Ldfld, fld()),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        }),
    );
    (module, ctor, get)
}

#[test]
fn constructs_object_and_reads_field() {
    // return new Box(42).Get();  — newobj runs the ctor (stfld), callvirt
    // reads the field back.
    use hao::dotnet::il::{Instruction, MethodBody, OpCode};

    let (_module, ctor, get) = make_box_class();
    let caller = MethodBody {
        instructions: vec![
            Instruction::ldc_i4(42),
            Instruction::newobj(ctor),  // [Box]
            Instruction::callvirt(get), // [42]
            Instruction::simple(OpCode::Ret),
        ],
        ..Default::default()
    };
    // Object construction and the getter are in-module calls; both are
    // now followed in either mode (they touch no statics), so the stateless
    // `eval` folds the same value as the stateful path.
    assert_eq!(eval(&caller, &[]), Some(Value::I32(42)));
    assert_eq!(
        eval_with_statics(&caller, &[], &mut StaticStore::new()),
        Some(Value::I32(42))
    );
}

#[test]
fn object_mutation_visible_through_this() {
    // A mutating instance method: Box has an Inc() that does this.V = this.V+1.
    // Box b = new Box(40); b.Inc(); b.Inc(); return b.Get();  => 42
    use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
    use hao::prelude::*;

    let (module, ctor, get) = make_box_class();
    // Re-open the class to add Inc(); it is the first (only) type we added.
    let class = module
        .all_types()
        .into_iter()
        .find(|t| t.get().name == "Box")
        .unwrap();
    let field = class
        .get()
        .fields
        .iter()
        .find(|f| f.get().name == "V")
        .unwrap()
        .clone();
    let fld = || Operand::Token(field.clone().into());
    let inc = class.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Inc",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .with_body(MethodBody {
            instructions: vec![
                Instruction::simple(OpCode::Ldarg_0),
                Instruction::simple(OpCode::Ldarg_0),
                Instruction::new(OpCode::Ldfld, fld()),
                Instruction::ldc_i4(1),
                Instruction::simple(OpCode::Add),
                Instruction::new(OpCode::Stfld, fld()),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        }),
    );

    let caller = MethodBody {
        instructions: vec![
            Instruction::ldc_i4(40),
            Instruction::newobj(ctor),
            Instruction::simple(OpCode::Stloc_0),
            Instruction::simple(OpCode::Ldloc_0),
            Instruction::callvirt(inc.clone()),
            Instruction::simple(OpCode::Ldloc_0),
            Instruction::callvirt(inc),
            Instruction::simple(OpCode::Ldloc_0),
            Instruction::callvirt(get),
            Instruction::simple(OpCode::Ret),
        ],
        locals: vec![TypeSig::OBJECT],
        ..Default::default()
    };
    assert_eq!(
        eval_with_statics(&caller, &[], &mut StaticStore::new()),
        Some(Value::I32(42))
    );
}

#[test]
fn writable_stream_fills_backing_array() {
    // byte[] dst = new byte[3];
    // var ms = new MemoryStream(dst, true);
    // byte[] src = { 7, 8, 9 };
    // ms.Write(src, 0, 3);     // writes land in dst, the backing array
    // return dst[1];           // => 8
    use hao::dotnet::il::{Emitter, OpCode};
    use hao::prelude::well_known::{MemoryStreamMethod, StreamMethod, SystemType};
    use hao::prelude::*;

    let mut module = Module::new("Strm", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let byte_ty = module.corlib_type(SystemType::Byte).unwrap();
    let ms_ctor = module
        .import_well_known_method(MemoryStreamMethod::NewFromArrayWritable)
        .unwrap();
    let write = module
        .import_well_known_method(StreamMethod::Write)
        .unwrap();

    let body = Emitter::build(|e| {
        let dst = e.declare_local(TypeSig::OBJECT);
        let ms = e.declare_local(TypeSig::OBJECT);
        let src = e.declare_local(TypeSig::OBJECT);
        // dst = new byte[3];
        e.ldc_i4(3);
        e.newarr(byte_ty.clone());
        e.stloc(dst);
        // ms = new MemoryStream(dst, /*writable:*/ true);
        e.ldloc(dst);
        e.ldc_i4(1);
        e.newobj(ms_ctor);
        e.stloc(ms);
        // src = new byte[3] { 7, 8, 9 };
        e.ldc_i4(3);
        e.newarr(byte_ty);
        e.stloc(src);
        for (i, v) in [(0, 7), (1, 8), (2, 9)] {
            e.ldloc(src);
            e.ldc_i4(i);
            e.ldc_i4(v);
            e.op(OpCode::Stelem_I1);
        }
        // ms.Write(src, 0, 3);
        e.ldloc(ms);
        e.ldloc(src);
        e.ldc_i4(0);
        e.ldc_i4(3);
        e.callvirt(write);
        // return dst[1];
        e.ldloc(dst);
        e.ldc_i4(1);
        e.op(OpCode::Ldelem_I1);
        e.ret();
    });
    // No statics or in-module calls: a writable MemoryStream is a modeled
    // intrinsic, so even the stateless path interprets it.
    assert_eq!(eval(&body, &[]), Some(Value::I32(8)));
}

#[test]
fn value_type_array_elements_and_zero_defaults() {
    // struct Cell { int V; }
    // Cell[] a = new Cell[2];
    // a[0].V = 42;                 // ldelema + stfld: promote the element
    // return a[0].V + a[1].V;      // 42 + 0 (a[1].V is never written)
    use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    let mut module = Module::new("VT", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let cell = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "VT",
        "Cell",
        Some(object),
    ));
    let v = cell.add_field(Field::new(
        FieldFlags::Public,
        "V",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let vfld = || Operand::Token(v.clone().into());

    let body = MethodBody {
        instructions: vec![
            Instruction::ldc_i4(2),
            Instruction::simple(OpCode::Newarr),
            Instruction::simple(OpCode::Stloc_0),
            // a[0].V = 42;
            Instruction::simple(OpCode::Ldloc_0),
            Instruction::ldc_i4(0),
            Instruction::simple(OpCode::Ldelema),
            Instruction::ldc_i4(42),
            Instruction::new(OpCode::Stfld, vfld()),
            // a[0].V
            Instruction::simple(OpCode::Ldloc_0),
            Instruction::ldc_i4(0),
            Instruction::simple(OpCode::Ldelema),
            Instruction::new(OpCode::Ldfld, vfld()),
            // a[1].V  (unwritten -> zero-initialized default)
            Instruction::simple(OpCode::Ldloc_0),
            Instruction::ldc_i4(1),
            Instruction::simple(OpCode::Ldelema),
            Instruction::new(OpCode::Ldfld, vfld()),
            Instruction::simple(OpCode::Add),
            Instruction::simple(OpCode::Ret),
        ],
        locals: vec![TypeSig::OBJECT],
        ..Default::default()
    };
    assert_eq!(eval(&body, &[]), Some(Value::I32(42)));
}

#[test]
fn bailing_void_call_abandons_evaluation() {
    // A void callee that can't be fully interpreted must abandon the whole
    // evaluation, not be mistaken for a successful no-op — otherwise its
    // half-applied side effects would be trusted. Here `Bad(x)` branches on an
    // unknown argument (so it bails); the caller must yield None, not a value.
    use hao::dotnet::il::{Emitter, Instruction, MethodBody, OpCode};
    use hao::prelude::*;

    let mut module = Module::new("Snd", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("Snd", "Holder").unwrap();
    let bad = holder.add_method(
        Method::public_static(
            "Bad",
            MethodSig::new_static(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            let skip = e.label();
            e.ldarg(0); // unknown at the call site below
            e.branch(OpCode::Brtrue, skip); // branch on Unknown -> bail
            e.mark(skip);
            e.ret();
        })),
    );

    // int Caller(int x) { Bad(x); return 1; }
    let caller = MethodBody {
        instructions: vec![
            Instruction::simple(OpCode::Ldarg_0),
            Instruction::call(bad),
            Instruction::ldc_i4(1),
            Instruction::simple(OpCode::Ret),
        ],
        ..Default::default()
    };
    // With x unknown, Bad bails; the caller must abandon rather than return 1.
    assert_eq!(
        eval_with_statics(&caller, &[Value::Unknown], &mut StaticStore::new()),
        None
    );
    // With x known, Bad interprets cleanly and the caller folds to 1.
    assert_eq!(
        eval_with_statics(&caller, &[Value::I32(1)], &mut StaticStore::new()),
        Some(Value::I32(1))
    );
}

#[test]
fn nested_struct_field_via_ldflda() {
    // struct Inner { int X; }          (value type)
    // class  Holder { Inner I; }       (I accessed in place via ldflda)
    // Holder h = new Holder(); h.I.X = 42; return h.I.X;   => 42
    use hao::dotnet::entries::TypeDefOrRef;
    use hao::dotnet::il::{Emitter, Instruction, MethodBody, OpCode, Operand};
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    let mut module = Module::new("Nest", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let valuetype = module.corlib_type(SystemType::ValueType).unwrap();

    let inner = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Nest",
        "Inner",
        Some(valuetype),
    ));
    let x = inner.add_field(Field::new(
        FieldFlags::Public,
        "X",
        FieldSig { ty: TypeSig::INT32 },
    ));

    let holder = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Nest",
        "Holder",
        Some(object),
    ));
    let i = holder.add_field(Field::new(
        FieldFlags::Public,
        "I",
        FieldSig {
            ty: TypeSig::value_type(TypeDefOrRef::TypeDef(inner.clone())),
        },
    ));
    let ctor = holder.add_method(Method::new_ctor(vec![]).with_body(Emitter::build(|e| {
        e.ret();
    })));
    let i_tok = || Operand::Token(i.clone().into());
    let x_tok = || Operand::Token(x.clone().into());

    let body = MethodBody {
        instructions: vec![
            Instruction::newobj(ctor),
            Instruction::simple(OpCode::Stloc_0), // h
            // h.I.X = 42;
            Instruction::simple(OpCode::Ldloc_0),
            Instruction::new(OpCode::Ldflda, i_tok()), // &h.I
            Instruction::ldc_i4(42),
            Instruction::new(OpCode::Stfld, x_tok()),
            // return h.I.X;
            Instruction::simple(OpCode::Ldloc_0),
            Instruction::new(OpCode::Ldflda, i_tok()),
            Instruction::new(OpCode::Ldfld, x_tok()),
            Instruction::simple(OpCode::Ret),
        ],
        locals: vec![TypeSig::OBJECT],
        ..Default::default()
    };
    // newobj of an in-module type runs under the stateful mode.
    assert_eq!(
        eval_with_statics(&body, &[], &mut StaticStore::new()),
        Some(Value::I32(42))
    );
}

#[test]
fn math_max_min_fold() {
    // return Math.Max(3, 7) + Math.Min(3, 7);   => 7 + 3 = 10
    use hao::dotnet::il::{Emitter, Instruction, OpCode};
    use hao::prelude::well_known::MathMethod;
    use hao::prelude::*;

    let mut module = Module::new("M", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let max = module.import_well_known_method(MathMethod::MaxI32).unwrap();
    let min = module.import_well_known_method(MathMethod::MinI32).unwrap();

    let body = Emitter::build(|e| {
        e.ldc_i4(3);
        e.ldc_i4(7);
        e.emit(Instruction::call(max));
        e.ldc_i4(3);
        e.ldc_i4(7);
        e.emit(Instruction::call(min));
        e.op(OpCode::Add);
        e.ret();
    });
    assert_eq!(eval(&body, &[]), Some(Value::I32(10)));
}

#[test]
fn unmodeled_call_degrades_not_bails() {
    // An unmodeled BCL call with only scalar args is consumed per its
    // signature, not a blocker: Console.WriteLine(99); return 7;   => 7
    use hao::dotnet::il::{Emitter, Instruction};
    use hao::prelude::well_known::ConsoleMethod;
    use hao::prelude::*;

    let mut module = Module::new("U", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let write_line = module
        .import_well_known_method(ConsoleMethod::WriteLineI32)
        .unwrap();
    let body = Emitter::build(|e| {
        e.ldc_i4(99);
        e.emit(Instruction::call(write_line));
        e.ldc_i4(7);
        e.ret();
    });
    assert_eq!(eval(&body, &[]), Some(Value::I32(7)));
}

#[test]
fn unmodeled_call_with_ref_arg_bails() {
    // An unmodeled call that takes a tracked array could mutate it, so the
    // evaluation must abandon rather than trust stale state. `Buffer.ByteLength`
    // isn't modeled and takes an array:
    // int[] a = new int[1]; Buffer.ByteLength(a); return 5;
    use hao::dotnet::il::{Emitter, Instruction, OpCode};
    use hao::prelude::well_known::BufferMethod;
    use hao::prelude::*;

    let mut module = Module::new("U", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let byte_length = module
        .import_well_known_method(BufferMethod::ByteLength)
        .unwrap();
    let body = Emitter::build(|e| {
        let a = e.declare_local(TypeSig::OBJECT);
        e.ldc_i4(1);
        e.emit(Instruction::simple(OpCode::Newarr)); // a = new int[1]
        e.stloc(a);
        e.ldloc(a);
        e.emit(Instruction::call(byte_length)); // unmodeled, touches the array
        e.op(OpCode::Pop);
        e.ldc_i4(5);
        e.ret();
    });
    assert_eq!(eval(&body, &[]), None);
}

#[test]
fn block_copy_moves_bytes() {
    // byte[] src = { 1, 2, 3, 4 }; byte[] dst = new byte[4];
    // Buffer.BlockCopy(src, 1, dst, 0, 2);   // dst = { 2, 3, 0, 0 }
    // return dst[0] * 10 + dst[1];           // => 23
    use hao::dotnet::il::{Emitter, Instruction, OpCode, Operand};
    use hao::prelude::well_known::BufferMethod;
    use hao::prelude::*;

    let mut module = Module::new("BC", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let block_copy = module
        .import_well_known_method(BufferMethod::BlockCopy)
        .unwrap();
    let byte = module
        .corlib_type(hao::prelude::well_known::SystemType::Byte)
        .unwrap();
    let newarr = || Instruction::new(OpCode::Newarr, Operand::Token(byte.clone().into()));
    let body = Emitter::build(|e| {
        let src = e.declare_local(TypeSig::OBJECT);
        let dst = e.declare_local(TypeSig::OBJECT);
        e.ldc_i4(4);
        e.emit(newarr());
        e.stloc(src);
        for (i, v) in [(0, 1), (1, 2), (2, 3), (3, 4)] {
            e.ldloc(src);
            e.ldc_i4(i);
            e.ldc_i4(v);
            e.op(OpCode::Stelem_I1);
        }
        e.ldc_i4(4);
        e.emit(newarr());
        e.stloc(dst);
        // Buffer.BlockCopy(src, 1, dst, 0, 2)
        e.ldloc(src);
        e.ldc_i4(1);
        e.ldloc(dst);
        e.ldc_i4(0);
        e.ldc_i4(2);
        e.emit(Instruction::call(block_copy));
        // dst[0] * 10 + dst[1]
        e.ldloc(dst);
        e.ldc_i4(0);
        e.op(OpCode::Ldelem_I1);
        e.ldc_i4(10);
        e.op(OpCode::Mul);
        e.ldloc(dst);
        e.ldc_i4(1);
        e.op(OpCode::Ldelem_I1);
        e.op(OpCode::Add);
        e.ret();
    });
    assert_eq!(eval(&body, &[]), Some(Value::I32(23)));
}

#[test]
fn value_type_local_default_and_byref_mutation() {
    // struct Counter { int N; void Bump() { N = N + 1; } }
    // Counter c = default(Counter);   // ldloca; initobj
    // c.Bump(); c.Bump();             // ldloca; call  (by-ref this)
    // return c.N;                     // => 2
    use hao::dotnet::entries::TypeDefOrRef;
    use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    let mut module = Module::new("VL", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let valuetype = module.corlib_type(SystemType::ValueType).unwrap();
    let counter = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "VL",
        "Counter",
        Some(valuetype),
    ));
    let n = counter.add_field(Field::new(
        FieldFlags::Public,
        "N",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let n_tok = || Operand::Token(n.clone().into());
    let bump = counter.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Bump",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .with_body(MethodBody {
            instructions: vec![
                Instruction::simple(OpCode::Ldarg_0), // this (for stfld)
                Instruction::simple(OpCode::Ldarg_0),
                Instruction::new(OpCode::Ldfld, n_tok()), // this.N
                Instruction::ldc_i4(1),
                Instruction::simple(OpCode::Add),
                Instruction::new(OpCode::Stfld, n_tok()), // this.N = this.N + 1
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        }),
    );

    let caller = MethodBody {
        instructions: vec![
            Instruction::new(OpCode::Ldloca_S, Operand::Local(0)),
            Instruction::new(OpCode::Initobj, Operand::Token(counter.clone().into())),
            Instruction::new(OpCode::Ldloca_S, Operand::Local(0)),
            Instruction::call(bump.clone()),
            Instruction::new(OpCode::Ldloca_S, Operand::Local(0)),
            Instruction::call(bump),
            Instruction::new(OpCode::Ldloca_S, Operand::Local(0)),
            Instruction::new(OpCode::Ldfld, n_tok()),
            Instruction::simple(OpCode::Ret),
        ],
        locals: vec![TypeSig::value_type(TypeDefOrRef::TypeDef(counter))],
        ..Default::default()
    };
    // In-module (instance) calls run in the stateful mode.
    assert_eq!(
        eval_with_statics(&caller, &[], &mut StaticStore::new()),
        Some(Value::I32(2))
    );
}

#[test]
fn run_method_on_a_built_object() {
    // class Box { int V; int Get() => this.V; }
    // Build a Box{V=42} with ObjectBuilder, run Get on it from its Method entry.
    use crate::ObjectBuilder;
    use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    let mut module = Module::new("B", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let class = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "B",
        "Box",
        Some(object),
    ));
    let v = class.add_field(Field::new(
        FieldFlags::Public,
        "V",
        FieldSig { ty: TypeSig::INT32 },
    ));
    let get = class.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Get",
            MethodSig::new_instance(TypeSig::INT32, vec![]),
        )
        .with_body(MethodBody {
            instructions: vec![
                Instruction::simple(OpCode::Ldarg_0),
                Instruction::new(OpCode::Ldfld, Operand::Token(v.clone().into())),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        }),
    );

    let this = ObjectBuilder::new(class)
        .field_named("V", Value::I32(42))
        .expect("Box has field V")
        .build();
    assert_eq!(run_method(&get, &[this]), Some(Value::I32(42)));
}

#[test]
fn members_of_a_generic_type_through_its_instantiation() {
    // class Box<T> { T Value; T Get() => this.Value; }
    // Inside Box<T>, IL names its own members through a MemberRef on
    // Box`1<!0> (a TypeSpec), not the FieldDef / MethodDef: ldfld and calls
    // must follow it to the definition.
    use crate::ObjectBuilder;
    use hao::dotnet::entries::{MemberRef, MemberRefParent, TypeSpec};
    use hao::dotnet::il::{Instruction, MethodBody, OpCode, Operand};
    use hao::dotnet::signature::MemberRefSig;
    use hao::prelude::well_known::SystemType;
    use hao::prelude::*;

    let mut module = Module::new("G", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    let class = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "G",
        "Box`1",
        Some(object),
    ));
    class.add_field(Field::new(
        FieldFlags::Public,
        "Value",
        FieldSig {
            ty: TypeSig::Var(0),
        },
    ));
    let open = Entry::new(TypeSpec {
        signature: TypeSig::generic_class(
            TypeDefOrRef::TypeDef(class.clone()),
            vec![TypeSig::Var(0)],
        ),
        custom_attributes: Vec::new(),
    });
    let value_ref = Entry::new(MemberRef {
        parent: MemberRefParent::TypeSpec(open),
        name: "Value".into(),
        signature: MemberRefSig::Field(FieldSig {
            ty: TypeSig::Var(0),
        }),
        custom_attributes: Vec::new(),
    });
    let get = class.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Get",
            MethodSig::new_instance(TypeSig::Var(0), vec![]),
        )
        .with_body(MethodBody {
            instructions: vec![
                Instruction::simple(OpCode::Ldarg_0),
                Instruction::new(OpCode::Ldfld, Operand::Token(value_ref.into())),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        }),
    );
    let this = || {
        ObjectBuilder::new(class.clone())
            .field_named("Value", Value::I32(10))
            .expect("Box has Value")
            .build()
    };
    assert_eq!(
        run_method_explained(&get, &[this()]).unwrap(),
        Value::I32(10)
    );

    // static int Twice(Box<int> b) => b.Get() + b.Get();  calls through
    // a MemberRef on Box`1<int>.
    let closed = Entry::new(TypeSpec {
        signature: TypeSig::generic_class(
            TypeDefOrRef::TypeDef(class.clone()),
            vec![TypeSig::INT32],
        ),
        custom_attributes: Vec::new(),
    });
    let get_ref = Entry::new(MemberRef {
        parent: MemberRefParent::TypeSpec(closed.clone()),
        name: "Get".into(),
        signature: MemberRefSig::Method(MethodSig::new_instance(TypeSig::Var(0), vec![])),
        custom_attributes: Vec::new(),
    });
    let twice = class.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::Static,
            "Twice",
            MethodSig::new_static(
                TypeSig::INT32,
                vec![TypeSig::GenericInst {
                    generic: Box::new(TypeSig::Class(TypeDefOrRef::TypeDef(class.clone()))),
                    args: vec![TypeSig::INT32],
                }],
            ),
        )
        .with_body(MethodBody {
            instructions: vec![
                Instruction::simple(OpCode::Ldarg_0),
                Instruction::new(OpCode::Callvirt, Operand::Token(get_ref.clone().into())),
                Instruction::simple(OpCode::Ldarg_0),
                Instruction::new(OpCode::Callvirt, Operand::Token(get_ref.into())),
                Instruction::simple(OpCode::Add),
                Instruction::simple(OpCode::Ret),
            ],
            ..Default::default()
        }),
    );
    assert_eq!(
        run_method_explained(&twice, &[this()]).unwrap(),
        Value::I32(20)
    );

    // A field of a type from elsewhere (a TypeRef parent) isn't one it can
    // read: not interpretable, rather than failing as it runs.
    let elsewhere = module.corlib_type(SystemType::String).unwrap();
    let foreign = Entry::new(MemberRef {
        parent: match elsewhere {
            TypeDefOrRef::TypeRef(r) => MemberRefParent::TypeRef(r),
            _ => unreachable!("corlib types are references"),
        },
        name: "Empty".into(),
        signature: MemberRefSig::Field(FieldSig {
            ty: TypeSig::STRING,
        }),
        custom_attributes: Vec::new(),
    });
    let body = MethodBody {
        instructions: vec![
            Instruction::simple(OpCode::Ldarg_0),
            Instruction::new(OpCode::Ldfld, Operand::Token(foreign.into())),
            Instruction::simple(OpCode::Ret),
        ],
        ..Default::default()
    };
    assert!(!is_interpretable(&body));
}

#[test]
fn string_ops_fold() {
    // return ("foo" + "bar").Substring(1, 3).ToUpper();   => "OOB"
    // Exercises overloads sharing one implementation: Concat/Substring read
    // the call's own parameter count.
    use hao::dotnet::il::Emitter;
    use hao::prelude::well_known::StringMethod;
    use hao::prelude::*;

    let mut module = Module::new("S", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let concat = module
        .import_well_known_method(StringMethod::Concat2)
        .unwrap();
    let substring = module
        .import_well_known_method(StringMethod::SubstringLen)
        .unwrap();
    let to_upper = module
        .import_well_known_method(StringMethod::ToUpper)
        .unwrap();

    let body = Emitter::build(|e| {
        e.ldstr("foo");
        e.ldstr("bar");
        e.call(concat); // "foobar"
        e.ldc_i4(1);
        e.ldc_i4(3);
        e.call(substring); // "oob"
        e.call(to_upper); // "OOB"
        e.ret();
    });
    assert_eq!(eval(&body, &[]), Some(Value::Str("OOB".into())));
}

#[test]
fn math_double_ops_fold() {
    // return Math.Pow(x, y);  with x=2, y=10  => 1024.0
    use hao::dotnet::il::Emitter;
    use hao::prelude::well_known::MathMethod;
    use hao::prelude::*;

    let mut module = Module::new("M", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let pow = module.import_well_known_method(MathMethod::Pow).unwrap();
    let body = Emitter::build(|e| {
        e.ldarg(0);
        e.ldarg(1);
        e.call(pow);
        e.ret();
    });
    assert_eq!(
        eval(
            &body,
            &[
                Value::F64(2.0, FloatWidth::R8),
                Value::F64(10.0, FloatWidth::R8)
            ]
        ),
        Some(Value::F64(1024.0, FloatWidth::R8))
    );
}

#[test]
fn bitconverter_round_trips() {
    // return BitConverter.ToInt32(BitConverter.GetBytes(0x04030201), 0);
    // GetBytes gives the little-endian bytes {1,2,3,4}; ToInt32 reads them back.
    use hao::dotnet::il::Emitter;
    use hao::prelude::well_known::BitConverterMethod;
    use hao::prelude::*;

    let mut module = Module::new("BCv", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let get_bytes = module
        .import_well_known_method(BitConverterMethod::GetBytesI32)
        .unwrap();
    let to_i32 = module
        .import_well_known_method(BitConverterMethod::ToInt32)
        .unwrap();
    let body = Emitter::build(|e| {
        e.ldc_i4(0x04030201);
        e.call(get_bytes); // byte[]{1,2,3,4}
        e.ldc_i4(0);
        e.call(to_i32); // 0x04030201
        e.ret();
    });
    assert_eq!(eval(&body, &[]), Some(Value::I32(0x04030201)));
}

#[test]
fn convert_parses_string() {
    // return Convert.ToInt32("123");   => 123
    use hao::dotnet::il::Emitter;
    use hao::prelude::well_known::ConvertMethod;
    use hao::prelude::*;

    let mut module = Module::new("Cv", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let to_i32 = module
        .import_well_known_method(ConvertMethod::ToInt32Str)
        .unwrap();
    let body = Emitter::build(|e| {
        e.ldstr("123");
        e.call(to_i32);
        e.ret();
    });
    assert_eq!(eval(&body, &[]), Some(Value::I32(123)));
}

#[test]
fn string_builder_appends_and_renders() {
    // return new StringBuilder("a").Append("b").Append(42).Append('!').ToString();
    // => "ab42!"  — exercises the fluent (same-object) return, and the
    // Append(string)/Append(int)/Append(char) overloads, which share one arm
    // and are told apart by their parameter type.
    use hao::dotnet::il::Emitter;
    use hao::prelude::well_known::StringBuilderMethod as Sb;
    use hao::prelude::*;

    let mut module = Module::new("SB", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let new_str = module.import_well_known_method(Sb::NewStr).unwrap();
    let append_str = module.import_well_known_method(Sb::AppendStr).unwrap();
    let append_i32 = module.import_well_known_method(Sb::AppendI32).unwrap();
    let append_char = module.import_well_known_method(Sb::AppendChar).unwrap();
    let to_string = module.import_well_known_method(Sb::ToString).unwrap();

    let body = Emitter::build(|e| {
        e.ldstr("a");
        e.newobj(new_str); // [sb]
        e.ldstr("b");
        e.callvirt(append_str); // [sb]
        e.ldc_i4(42);
        e.callvirt(append_i32); // [sb]
        e.ldc_i4('!' as i32);
        e.callvirt(append_char); // [sb]
        e.callvirt(to_string); // [string]
        e.ret();
    });
    assert_eq!(eval(&body, &[]), Some(Value::Str("ab42!".into())));
}

/// A [`FileIo`] serving one fixed path, for the gated-IO tests.
struct OneFile {
    path: &'static str,
    data: &'static [u8],
}
impl FileIo for OneFile {
    fn read(&self, path: &str) -> Option<Vec<u8>> {
        (path == self.path).then(|| self.data.to_vec())
    }
}

#[test]
fn file_read_is_gated_by_the_io_handler() {
    // A static method: int First() => File.ReadAllBytes("asset.bin")[0];
    use hao::dotnet::il::{Emitter, OpCode};
    use hao::prelude::well_known::FileMethod;
    use hao::prelude::*;

    let mut module = Module::new("F", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let read_all_bytes = module
        .import_well_known_method(FileMethod::ReadAllBytes)
        .unwrap();
    let holder = module.add_static_class("F", "Holder").unwrap();
    let first = holder.add_method(
        Method::public_static("First", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
            Emitter::build(|e| {
                e.ldstr("asset.bin");
                e.call(read_all_bytes);
                e.ldc_i4(0);
                e.op(OpCode::Ldelem_I1);
                e.ret();
            }),
        ),
    );

    let io = OneFile {
        path: "asset.bin",
        data: &[42, 7, 7],
    };
    // With a handler installed, the real bytes flow through: dst[0] == 42.
    assert_eq!(
        run_method_with_options(
            &first,
            &[],
            &mut StaticStore::new(),
            VmOptions {
                host: Host {
                    intrinsics: &DefaultIntrinsics::default().with_io(&io),
                    ..Host::default()
                },
                ..VmOptions::default()
            },
        ),
        Some(Value::I32(42))
    );
    // Sandboxed (the default, io: None): the read yields Unknown, so indexing
    // it is unknown and the fold abandons — no filesystem is ever touched.
    assert_eq!(run_method(&first, &[]), None);
}

#[test]
fn file_read_all_text_decodes() {
    // string Load() => File.ReadAllText("note.txt");
    use hao::dotnet::il::Emitter;
    use hao::prelude::well_known::FileMethod;
    use hao::prelude::*;

    let mut module = Module::new("FT", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let read_all_text = module
        .import_well_known_method(FileMethod::ReadAllText)
        .unwrap();
    let holder = module.add_static_class("FT", "Holder").unwrap();
    let load = holder.add_method(
        Method::public_static("Load", MethodSig::new_static(TypeSig::STRING, vec![])).with_body(
            Emitter::build(|e| {
                e.ldstr("note.txt");
                e.call(read_all_text);
                e.ret();
            }),
        ),
    );

    let io = OneFile {
        path: "note.txt",
        data: b"hello",
    };
    assert_eq!(
        run_method_with_options(
            &load,
            &[],
            &mut StaticStore::new(),
            VmOptions {
                host: Host {
                    intrinsics: &DefaultIntrinsics::default().with_io(&io),
                    ..Host::default()
                },
                ..VmOptions::default()
            },
        ),
        Some(Value::Str("hello".into()))
    );
}

#[test]
fn string_builder_insert_then_object_tostring() {
    use hao::dotnet::il::{Instruction, MethodBody, OpCode};
    use hao::prelude::well_known::{ObjectMethod, StringBuilderMethod};
    use hao::prelude::*;

    let mut module = Module::new("Sb", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let new_str = module
        .import_well_known_method(StringBuilderMethod::NewStr)
        .unwrap();
    let insert = module
        .import_well_known_method(StringBuilderMethod::InsertStr)
        .unwrap();
    // The virtual `Object.ToString()` must devirtualize onto the builder.
    let to_string = module
        .import_well_known_method(ObjectMethod::ToString)
        .unwrap();

    // var sb = new StringBuilder("dmg"); sb.Insert(0, "[x]"); return sb.ToString();
    let body = MethodBody {
        instructions: vec![
            Instruction::ldstr("dmg"),
            Instruction::newobj(new_str),     // [sb]
            Instruction::ldc_i4(0),           // [sb, 0]
            Instruction::ldstr("[x]"),        // [sb, 0, "[x]"]
            Instruction::callvirt(insert),    // [sb]  (Insert returns the builder)
            Instruction::callvirt(to_string), // [string]
            Instruction::simple(OpCode::Ret),
        ],
        ..Default::default()
    };
    assert_eq!(eval(&body, &[]), Some(Value::Str("[x]dmg".into())));
}

#[test]
fn string_equality_operators() {
    use hao::dotnet::il::{Instruction, MethodBody, OpCode};
    use hao::prelude::well_known::StringMethod;
    use hao::prelude::*;

    let mut module = Module::new("Eq", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let eq = module
        .import_well_known_method(StringMethod::OpEquality)
        .unwrap();
    let ne = module
        .import_well_known_method(StringMethod::OpInequality)
        .unwrap();
    let call = |tok, a: &str, b: &str| MethodBody {
        instructions: vec![
            Instruction::ldstr(a),
            Instruction::ldstr(b),
            Instruction::call(tok),
            Instruction::simple(OpCode::Ret),
        ],
        ..Default::default()
    };
    assert_eq!(eval(&call(eq.clone(), "a", "a"), &[]), Some(Value::I32(1)));
    assert_eq!(eval(&call(eq, "a", "b"), &[]), Some(Value::I32(0)));
    assert_eq!(eval(&call(ne, "a", "b"), &[]), Some(Value::I32(1)));
}

#[test]
fn int32_tostring() {
    use hao::dotnet::signature::TypeSig;
    use hao::prelude::well_known::Int32Method;
    use hao::prelude::*;

    let mut module = Module::new("I", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let to_string = module
        .import_well_known_method(Int32Method::ToString)
        .unwrap();
    // int x = 42; return x.ToString();  (value-type instance call via &x)
    let body = Emitter::build(|e| {
        let x = e.declare_local(TypeSig::INT32);
        e.ldc_i4(42);
        e.stloc(x);
        e.ldloca(x);
        e.call(to_string);
        e.ret();
    });
    assert_eq!(eval(&body, &[]), Some(Value::Str("42".into())));
}

#[test]
fn enum_has_flag() {
    use hao::dotnet::il::{Instruction, MethodBody, OpCode};
    use hao::prelude::well_known::EnumMethod;
    use hao::prelude::*;

    let mut module = Module::new("En", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let has_flag = module
        .import_well_known_method(EnumMethod::HasFlag)
        .unwrap();
    // (6).HasFlag(flag): set bit 1 and 2 -> HasFlag(2) true, HasFlag(1) false.
    let call = |flag: i32| MethodBody {
        instructions: vec![
            Instruction::ldc_i4(6),
            Instruction::ldc_i4(flag),
            Instruction::callvirt(has_flag.clone()),
            Instruction::simple(OpCode::Ret),
        ],
        ..Default::default()
    };
    assert_eq!(eval(&call(2), &[]), Some(Value::I32(1)));
    assert_eq!(eval(&call(1), &[]), Some(Value::I32(0)));
}

#[test]
fn iterates_a_generic_enumerable() {
    // A generic end-to-end check: int Sum(IEnumerable<int> xs) summed with a
    // hand-built manual loop (foreach's try/finally would make it
    // uninterpretable). Exercises generic-method resolution (the well-known
    // IEnumerable<T>/IEnumerator<T> interfaces) and the VM's enumerator model.
    //   var e = xs.GetEnumerator(); int s = 0;
    //   while (e.MoveNext()) s += e.Current;
    //   return s;
    use hao::dotnet::il::{Emitter, OpCode};
    use hao::prelude::well_known::{IEnumerableTMethod, IEnumeratorTMethod};
    use hao::prelude::*;

    let mut module = Module::new("It", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let get_enum = module
        .import_well_known_method(IEnumerableTMethod::GetEnumerator)
        .unwrap();
    let move_next = module
        .import_well_known_method(IEnumeratorTMethod::MoveNext)
        .unwrap();
    let get_current = module
        .import_well_known_method(IEnumeratorTMethod::GetCurrent)
        .unwrap();

    let holder = module.add_static_class("It", "Holder").unwrap();
    let sum = holder.add_method(
        Method::public_static(
            "Sum",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::OBJECT]),
        )
        .with_body(Emitter::build(|e| {
            let it = e.declare_local(TypeSig::OBJECT); // the enumerator
            let s = e.declare_local(TypeSig::INT32);
            let body = e.label();
            let check = e.label();
            e.ldarg(0);
            e.callvirt(get_enum); // e = xs.GetEnumerator()
            e.stloc(it);
            e.ldc_i4(0);
            e.stloc(s);
            e.branch(OpCode::Br, check);
            e.mark(body);
            e.ldloc(s);
            e.ldloc(it);
            e.callvirt(get_current); // e.Current
            e.op(OpCode::Add);
            e.stloc(s);
            e.mark(check);
            e.ldloc(it);
            e.callvirt(move_next); // e.MoveNext()
            e.branch(OpCode::Brtrue, body);
            e.ldloc(s);
            e.ret();
        })),
    );

    let xs = Value::array(
        Some(TypeSig::INT32),
        vec![Value::I32(1), Value::I32(2), Value::I32(3)],
    );
    assert_eq!(run_method(&sum, &[xs]), Some(Value::I32(6)));
}

#[test]
fn iterates_an_instantiated_generic_enumerable() {
    // Like the above, but the calls are imported in their *instantiated* form
    // (IEnumerable<int>/IEnumerator<int> — TypeSpec parents), the shape real
    // compiled IL emits, via `import_well_known_method_generic`.
    use hao::dotnet::il::{Emitter, OpCode};
    use hao::prelude::well_known::{IEnumerableTMethod, IEnumeratorTMethod};
    use hao::prelude::*;

    let mut module = Module::new("It2", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let int = [TypeSig::INT32];
    let get_enum = module
        .import_well_known_method_generic(IEnumerableTMethod::GetEnumerator, &int, &[])
        .unwrap();
    let move_next = module
        .import_well_known_method_generic(IEnumeratorTMethod::MoveNext, &int, &[])
        .unwrap();
    let get_current = module
        .import_well_known_method_generic(IEnumeratorTMethod::GetCurrent, &int, &[])
        .unwrap();

    let holder = module.add_static_class("It2", "Holder").unwrap();
    let sum = holder.add_method(
        Method::public_static(
            "Sum",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::OBJECT]),
        )
        .with_body(Emitter::build(|e| {
            let it = e.declare_local(TypeSig::OBJECT);
            let s = e.declare_local(TypeSig::INT32);
            let body = e.label();
            let check = e.label();
            e.ldarg(0);
            e.callvirt(get_enum);
            e.stloc(it);
            e.ldc_i4(0);
            e.stloc(s);
            e.branch(OpCode::Br, check);
            e.mark(body);
            e.ldloc(s);
            e.ldloc(it);
            e.callvirt(get_current);
            e.op(OpCode::Add);
            e.stloc(s);
            e.mark(check);
            e.ldloc(it);
            e.callvirt(move_next);
            e.branch(OpCode::Brtrue, body);
            e.ldloc(s);
            e.ret();
        })),
    );

    let xs = Value::array(
        Some(TypeSig::INT32),
        vec![Value::I32(10), Value::I32(20), Value::I32(12)],
    );
    assert_eq!(run_method(&sum, &[xs]), Some(Value::I32(42)));
}

#[test]
fn string_from_char_array_round_trips() {
    // return new string("AB".ToCharArray());  => "AB"  — the ToCharArray and
    // `new String(char[])` intrinsics string decrypters are built on.
    use hao::dotnet::il::Emitter;
    use hao::prelude::well_known::StringMethod;
    use hao::prelude::*;

    let mut module = Module::new("S", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let to_chars = module
        .import_well_known_method(StringMethod::ToCharArray)
        .unwrap();
    let to_chars_range = module
        .import_well_known_method(StringMethod::ToCharArrayRange)
        .unwrap();
    let new_str = module
        .import_well_known_method(StringMethod::NewChars)
        .unwrap();

    let body = Emitter::build(|e| {
        e.ldstr("AB");
        e.callvirt(to_chars);
        e.newobj(new_str.clone());
        e.ret();
    });
    assert_eq!(eval(&body, &[]), Some(Value::Str("AB".into())));

    // new string("ABCD".ToCharArray(1, 2))  => "BC"
    let body = Emitter::build(|e| {
        e.ldstr("ABCD");
        e.ldc_i4(1);
        e.ldc_i4(2);
        e.callvirt(to_chars_range);
        e.newobj(new_str);
        e.ret();
    });
    assert_eq!(eval(&body, &[]), Some(Value::Str("BC".into())));
}

#[test]
fn a_callee_using_an_opcode_not_modeled_yet_stops_the_run() {
    use hao::dotnet::il::{Instruction, MethodBody, OpCode};
    use hao::prelude::*;

    let mut module = Module::new("NotYet", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let holder = module.add_static_class("NotYet", "Holder").unwrap();
    let sig = MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]);
    let callee = |name: &str, read: Vec<Instruction>| {
        let mut instructions = read;
        instructions.push(Instruction::simple(OpCode::Ret));
        holder.add_method(
            Method::public_static(name, sig.clone()).with_body(MethodBody {
                instructions,
                ..Default::default()
            }),
        )
    };
    // `x` read directly, and after an `arglist`.
    let direct = callee("Direct", vec![Instruction::simple(OpCode::Ldarg_0)]);
    let through_ref = callee(
        "ThroughRef",
        vec![
            Instruction::simple(OpCode::Arglist),
            Instruction::simple(OpCode::Pop),
            Instruction::simple(OpCode::Ldarg_0),
        ],
    );
    let caller = |callee| MethodBody {
        instructions: vec![
            Instruction::ldc_i4(5),
            Instruction::call(callee),
            Instruction::simple(OpCode::Ret),
        ],
        ..Default::default()
    };
    let run = |body: &MethodBody| eval_with_statics(body, &[], &mut StaticStore::new());
    assert_eq!(run(&caller(direct)), Some(Value::I32(5)));
    assert_eq!(run(&caller(through_ref.clone())), None);
    // The explained entry names the opcode.
    let entry = holder.add_method(
        Method::public_static("Entry", MethodSig::new_static(TypeSig::INT32, vec![]))
            .with_body(caller(through_ref)),
    );
    assert!(matches!(
        run_method_explained(&entry, &[]),
        Err(VmError::NotModeled(OpCode::Arglist))
    ));
}

#[test]
fn the_no_op_prefixes_are_stepped_over() {
    use hao::dotnet::il::{Instruction, MethodBody, OpCode};

    // int x = 9; return volatile. *&x;
    let volatile = MethodBody {
        instructions: vec![
            Instruction::ldc_i4(9),
            Instruction::simple(OpCode::Stloc_0),
            Instruction::new(OpCode::Ldloca_S, hao::dotnet::il::Operand::Local(0)),
            Instruction::simple(OpCode::Volatile),
            Instruction::simple(OpCode::Ldind_I4),
            Instruction::simple(OpCode::Ret),
        ],
        locals: vec![TypeSig::INT32],
        ..Default::default()
    };
    assert_eq!(eval(&volatile, &[]), Some(Value::I32(9)));

    // var a = new int[3]; a[1] = 7; return readonly. ref a[1];
    let readonly = MethodBody {
        instructions: vec![
            Instruction::ldc_i4(3),
            Instruction::simple(OpCode::Newarr),
            Instruction::simple(OpCode::Dup),
            Instruction::ldc_i4(1),
            Instruction::ldc_i4(7),
            Instruction::simple(OpCode::Stelem_I4),
            Instruction::ldc_i4(1),
            Instruction::simple(OpCode::Readonly),
            Instruction::simple(OpCode::Ldelema),
            Instruction::simple(OpCode::Ldind_I4),
            Instruction::simple(OpCode::Ret),
        ],
        ..Default::default()
    };
    assert_eq!(eval(&readonly, &[]), Some(Value::I32(7)));
}
