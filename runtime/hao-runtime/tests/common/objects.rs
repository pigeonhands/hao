//! The managed side of the tests that hold, pass and return objects: an
//! assembly of small static methods and a class with instance methods, the
//! same on CoreCLR and on Mono.

#![allow(dead_code, reason = "each test binary uses the part of this it needs")]

use hao::{
    dotnet::{
        entries::{
            well_known::{GcMethod, InvalidOperationExceptionMethod, StringMethod, SystemType},
            Field, Method, TypeDef, TypeDefOrRef,
        },
        il::{Emitter, OpCode},
        md::streams::tables_stream::{FieldFlags, MethodFlags, MethodImplFlags, TypeAttributes},
        module::{ModuleKind, TargetRuntime},
        signature::{FieldSig, MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{ObjectHandle, Runtime};

pub use super::catching::Target;

pub const ASSEMBLY: &str = "ManagedObjects";
pub const TYPE: &str = "ManagedObjects.Ops";
pub const PLAYER: &str = "ManagedObjects.Player";
/// The full name of the exception the throwing methods throw.
pub const THROWN: &str = "System.InvalidOperationException";

/// ```csharp
/// public struct ManagedObjects.Pair { public long Count; public double Weight; }
///
/// public class ManagedObjects.Player {
///     public object Held;
///     public int Level;
///     public Player(int level) { Level = level; }
///     public int GetLevel() => Level;
///     public int AddLevels(int more) => Level += more;
///     public object GetHeld() => Held;
///     public string Describe() => "player";
///     public int Holds(object o) => Held == o ? Level : 0;
///     public double Scaled(double by) => Level * by;
///     public float ScaledSingle(float by) => Level * by;
///     public void Hold(object o) { Held = o; }
///     public int Throw(int code) => throw new InvalidOperationException("boom");
/// }
///
/// public static class ManagedObjects.Ops {
///     static double last; static object weak;
///     public static object NewPlayer(int level) => new Player(level);
///     public static string Text() => string.Concat("item", "-7");
///     public static string TextOf(object o) => o == null ? null : o.ToString();
///     public static int Same(object a, object b) => a == b ? 1 : 0;
///     public static int SameAfter(int x, object a, object b) => (a == b ? 1 : 0) * x;
///     public static object ArrayOf(object o) => new object[] { o, o };
///     public static void Watch(object o) { weak = new WeakReference(o); }
///     public static int WatchedIsAlive() => ((WeakReference)weak).IsAlive ? 1 : 0;
///     public static void Collect(int count) { while (count-- > 0) GC.Collect(); }
///     public static void Garbage(int count) { while (count-- > 0) _ = new byte[1024]; }
///     public static void Compact() => GC.Collect(2, GCCollectionMode.Forced, true, true); // CoreCLR
///     public static void TakesFloat(float f) { last = f; }
///     public static void TakesDouble(double d) { last = d; }
///     public static void TakesIntegerThenFloat(int x, float f) { last = x + f; }
///     public static double Last() => last;
///     public static double Halved(int x) => x * 0.5;
///     public static float HalvedSingle(int x) => x * 0.5f;
///     public static int Throws(object o) => throw new InvalidOperationException("boom");
///     public static int ThrowsNothingTaken() => throw new InvalidOperationException("boom");
///     public static int Length(string s) => s.Length;
///     public static string Joined(object o, string s, int x) => string.Concat(o, s, x);
///     public static double Weight(int x, object o) => o == null ? -1.0 : x + 0.5;
///     public static void TakesObjectThenFloat(object o, float f) { last = o == null ? -1.0 : f; }
///     public static void TakesTwoThenDouble(int x, object a, object b, double d) { last = a == b ? d + x : -1.0; }
///     public static int OnlyFromADetour(int x, int y, object a, object b) => (a == b ? 1 : 0) * (x + y);
///     public static long Eight(long a, …, long g, object h) => a + … + g + (h == null ? 0 : 100);
///     public static int Narrow(sbyte a, byte b, short c, ushort d) => a + b + c + d;
///     public static sbyte MinusOne() => -1;
///     public static long TakesPair(object o, Pair pair) => pair.Count + (long)pair.Weight;
///     public static object SameAfterCollecting(object o) { Garbage(512); Collect(2); return o; }
///     [NoInlining] public static int Detoured(object o, int x) => x + 1;   // long enough to patch
///     public static float FloatFirst(float f, object o, int x) => o == null ? -1 : f + x;
///     public static int Overloaded(int x) => x;
///     public static int Overloaded(object o) => 100;
///     public static int DayAfter(DayOfWeek day) => (int)day + 1;
///     public static int Increment(ref int x) => x = x + 1;
///     public static int* PointerTo(ref int x) => &x;
///     public static ref int RefTo(ref int x) => ref x;
///     public static int HasValue(int? x) => 5;
///     public static int Seventeen(int a, …, int q) => a + … + q;
///     public static class Inner { public static int Twice(int x) => x * 2; }
///     public static int CallDetoured(int x) => Detoured(string.Concat("seen", "-9"), x);
/// }
/// ```
pub fn assembly(target: Target) -> Vec<u8> {
    let mut module = Module::new(
        ASSEMBLY,
        ModuleKind::Dll,
        match target {
            Target::CoreClr => TargetRuntime::NetCoreImplementation(9),
            Target::Mono => TargetRuntime::NetFramework,
        },
    );
    let concat = module
        .import_well_known_method(StringMethod::Concat2)
        .unwrap();
    let concat_objects = module
        .import_well_known_method(StringMethod::ConcatObj3)
        .unwrap();
    let length = module
        .import_well_known_method(StringMethod::GetLength)
        .unwrap();
    let collect = module.import_well_known_method(GcMethod::Collect).unwrap();
    let new_invalid_operation = module
        .import_well_known_method(InvalidOperationExceptionMethod::NewMessage)
        .unwrap();
    let byte = module.corlib_type(SystemType::Byte).unwrap();
    let int32 = module.corlib_type(SystemType::Int32).unwrap();
    let object = module.corlib_type(SystemType::Object).unwrap();
    let value_type = module.corlib_type(SystemType::ValueType).unwrap();
    let weak_reference = module.corlib_type("System.WeakReference").unwrap();
    let new_object = module
        .import_corlib_method(
            SystemType::Object,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![]),
        )
        .unwrap();
    let to_string = module
        .import_corlib_method(
            SystemType::Object,
            "ToString",
            MethodSig::new_instance(TypeSig::STRING, vec![]),
        )
        .unwrap();
    let new_weak_reference = module
        .import_corlib_method(
            "System.WeakReference",
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::OBJECT]),
        )
        .unwrap();
    let is_alive = module
        .import_corlib_method(
            "System.WeakReference",
            "get_IsAlive",
            MethodSig::new_instance(TypeSig::BOOL, vec![]),
        )
        .unwrap();

    let pair = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::SequentialLayout | TypeAttributes::Sealed,
        ASSEMBLY,
        "Pair",
        Some(value_type),
    ));
    let pair_count = pair.add_field(Field::new(
        FieldFlags::Public,
        "Count",
        FieldSig::new(TypeSig::INT64),
    ));
    let pair_weight = pair.add_field(Field::new(
        FieldFlags::Public,
        "Weight",
        FieldSig::new(TypeSig::FLOAT64),
    ));

    let player = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        ASSEMBLY,
        "Player",
        Some(object.clone()),
    ));
    let held = player.add_field(Field::new(
        FieldFlags::Public,
        "Held",
        FieldSig::new(TypeSig::OBJECT),
    ));
    let level = player.add_field(Field::new(
        FieldFlags::Public,
        "Level",
        FieldSig::new(TypeSig::INT32),
    ));
    let new_player = player.add_method(Method::new_ctor(vec![TypeSig::INT32]).with_body(
        Emitter::build(|e| {
            e.ldarg(0).call(new_object.clone());
            e.ldarg(0).ldarg(1).stfld(level.clone()).ret();
        }),
    ));
    let add_instance =
        |name: &str, returns: TypeSig, params: Vec<TypeSig>, body: &dyn Fn(&mut Emitter)| {
            player.add_method(
                Method::new(
                    MethodFlags::Public | MethodFlags::HideBySig,
                    name,
                    MethodSig::new_instance(returns, params),
                )
                .with_body(Emitter::build(|e| body(e))),
            );
        };
    add_instance("GetLevel", TypeSig::INT32, vec![], &|e| {
        e.ldarg(0).ldfld(level.clone()).ret();
    });
    add_instance("AddLevels", TypeSig::INT32, vec![TypeSig::INT32], &|e| {
        e.ldarg(0).ldarg(0).ldfld(level.clone());
        e.ldarg(1).op(OpCode::Add).stfld(level.clone());
        e.ldarg(0).ldfld(level.clone()).ret();
    });
    add_instance("GetHeld", TypeSig::OBJECT, vec![], &|e| {
        e.ldarg(0).ldfld(held.clone()).ret();
    });
    add_instance("Describe", TypeSig::STRING, vec![], &|e| {
        e.ldstr("player").ret();
    });
    add_instance("Holds", TypeSig::INT32, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0).ldfld(held.clone()).ldarg(1).op(OpCode::Ceq);
        e.ldarg(0).ldfld(level.clone()).op(OpCode::Mul).ret();
    });
    add_instance("Scaled", TypeSig::FLOAT64, vec![TypeSig::FLOAT64], &|e| {
        e.ldarg(0).ldfld(level.clone()).op(OpCode::Conv_R8);
        e.ldarg(1).op(OpCode::Mul).ret();
    });
    add_instance(
        "ScaledSingle",
        TypeSig::FLOAT32,
        vec![TypeSig::FLOAT32],
        &|e| {
            e.ldarg(0).ldfld(level.clone()).op(OpCode::Conv_R4);
            e.ldarg(1).op(OpCode::Mul).ret();
        },
    );
    add_instance("Hold", TypeSig::VOID, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0).ldarg(1).stfld(held.clone()).ret();
    });
    add_instance("Throw", TypeSig::INT32, vec![TypeSig::INT32], &|e| {
        e.ldstr("boom")
            .newobj(new_invalid_operation.clone())
            .throw();
    });

    let ty = module.add_static_class(ASSEMBLY, "Ops").unwrap();
    let field = |name: &str, signature: TypeSig| {
        ty.add_field(Field::public_static(name, FieldSig::new(signature)))
    };
    let last = field("last", TypeSig::FLOAT64);
    let weak = field("weak", TypeSig::OBJECT);
    let add = |name: &str, returns: TypeSig, params: Vec<TypeSig>, body: &dyn Fn(&mut Emitter)| {
        ty.add_method(
            Method::public_static(name, MethodSig::new_static(returns, params))
                .with_body(Emitter::build(|e| body(e))),
        )
    };
    add("NewPlayer", TypeSig::OBJECT, vec![TypeSig::INT32], &|e| {
        e.ldarg(0).newobj(new_player.clone()).ret();
    });
    add("Text", TypeSig::STRING, vec![], &|e| {
        e.ldstr("item").ldstr("-7").call(concat.clone()).ret();
    });
    add("TextOf", TypeSig::STRING, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0).if_else(
            |e| {
                e.ldarg(0).callvirt(to_string.clone());
            },
            |e| {
                e.ldnull();
            },
        );
        e.ret();
    });
    add(
        "Same",
        TypeSig::INT32,
        vec![TypeSig::OBJECT, TypeSig::OBJECT],
        &|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Ceq).ret();
        },
    );
    add(
        "SameAfter",
        TypeSig::INT32,
        vec![TypeSig::INT32, TypeSig::OBJECT, TypeSig::OBJECT],
        &|e| {
            e.ldarg(1).ldarg(2).op(OpCode::Ceq).ldarg(0).op(OpCode::Mul);
            e.ret();
        },
    );
    add("ArrayOf", TypeSig::OBJECT, vec![TypeSig::OBJECT], &|e| {
        e.new_array(object.clone(), 2);
        e.dup().ldc_i4(0).ldarg(0).stelem_ref();
        e.dup().ldc_i4(1).ldarg(0).stelem_ref();
        e.ret();
    });
    add("Watch", TypeSig::VOID, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0).newobj(new_weak_reference.clone());
        e.stsfld(weak.clone()).ret();
    });
    add("WatchedIsAlive", TypeSig::INT32, vec![], &|e| {
        e.ldsfld(weak.clone()).castclass(weak_reference.clone());
        e.callvirt(is_alive.clone()).ret();
    });
    let counted = |e: &mut Emitter, each: &dyn Fn(&mut Emitter)| {
        let (top, end) = (e.label(), e.label());
        e.mark(top);
        e.ldarg(0).ldc_i4(0).branch(OpCode::Ble, end);
        each(e);
        e.ldarg(0).ldc_i4(1).op(OpCode::Sub).starg(0);
        e.branch(OpCode::Br, top);
        e.mark(end);
        e.ret();
    };
    let collect_times = add("Collect", TypeSig::VOID, vec![TypeSig::INT32], &|e| {
        counted(e, &|e| {
            e.call(collect.clone());
        });
    });
    let garbage = add("Garbage", TypeSig::VOID, vec![TypeSig::INT32], &|e| {
        counted(e, &|e| {
            e.new_array(byte.clone(), 1024).pop();
        });
    });
    if target == Target::CoreClr {
        let collection_mode = module.corlib_type(SystemType::GCCollectionMode).unwrap();
        let collect_compacting = module
            .import_corlib_method(
                SystemType::GC,
                "Collect",
                MethodSig::new_static(
                    TypeSig::VOID,
                    vec![
                        TypeSig::INT32,
                        TypeSig::ValueType(collection_mode),
                        TypeSig::BOOL,
                        TypeSig::BOOL,
                    ],
                ),
            )
            .unwrap();
        add("Compact", TypeSig::VOID, vec![], &|e| {
            // generation 2, GCCollectionMode.Forced, blocking, compacting
            e.ldc_i4(2).ldc_i4(1).ldc_i4(1).ldc_i4(1);
            e.call(collect_compacting.clone()).ret();
        });
    }
    add("TakesFloat", TypeSig::VOID, vec![TypeSig::FLOAT32], &|e| {
        e.ldarg(0).op(OpCode::Conv_R8).stsfld(last.clone()).ret();
    });
    add("TakesDouble", TypeSig::VOID, vec![TypeSig::FLOAT64], &|e| {
        e.ldarg(0).stsfld(last.clone()).ret();
    });
    add(
        "TakesIntegerThenFloat",
        TypeSig::VOID,
        vec![TypeSig::INT32, TypeSig::FLOAT32],
        &|e| {
            e.ldarg(0).op(OpCode::Conv_R8);
            e.ldarg(1).op(OpCode::Conv_R8).op(OpCode::Add);
            e.stsfld(last.clone()).ret();
        },
    );
    add("Last", TypeSig::FLOAT64, vec![], &|e| {
        e.ldsfld(last.clone()).ret();
    });
    add("Halved", TypeSig::FLOAT64, vec![TypeSig::INT32], &|e| {
        e.ldarg(0).op(OpCode::Conv_R8).ldc_r8(0.5).op(OpCode::Mul);
        e.ret();
    });
    add(
        "HalvedSingle",
        TypeSig::FLOAT32,
        vec![TypeSig::INT32],
        &|e| {
            e.ldarg(0).op(OpCode::Conv_R4).ldc_r4(0.5).op(OpCode::Mul);
            e.ret();
        },
    );
    let throws = |e: &mut Emitter| {
        e.ldstr("boom")
            .newobj(new_invalid_operation.clone())
            .throw();
    };
    add("Throws", TypeSig::INT32, vec![TypeSig::OBJECT], &throws);
    add("ThrowsNothingTaken", TypeSig::INT32, vec![], &throws);
    add("Length", TypeSig::INT32, vec![TypeSig::STRING], &|e| {
        e.ldarg(0).callvirt(length.clone()).ret();
    });
    add(
        "Joined",
        TypeSig::STRING,
        vec![TypeSig::OBJECT, TypeSig::STRING, TypeSig::INT32],
        &|e| {
            e.ldarg(0).ldarg(1).ldarg(2).box_(int32.clone());
            e.call(concat_objects.clone()).ret();
        },
    );
    add(
        "Weight",
        TypeSig::FLOAT64,
        vec![TypeSig::INT32, TypeSig::OBJECT],
        &|e| {
            e.ldarg(1).if_else(
                |e| {
                    e.ldarg(0).op(OpCode::Conv_R8).ldc_r8(0.5).op(OpCode::Add);
                },
                |e| {
                    e.ldc_r8(-1.0);
                },
            );
            e.ret();
        },
    );
    add(
        "TakesObjectThenFloat",
        TypeSig::VOID,
        vec![TypeSig::OBJECT, TypeSig::FLOAT32],
        &|e| {
            e.ldarg(0).if_else(
                |e| {
                    e.ldarg(1).op(OpCode::Conv_R8);
                },
                |e| {
                    e.ldc_r8(-1.0);
                },
            );
            e.stsfld(last.clone()).ret();
        },
    );
    add(
        "TakesTwoThenDouble",
        TypeSig::VOID,
        vec![
            TypeSig::INT32,
            TypeSig::OBJECT,
            TypeSig::OBJECT,
            TypeSig::FLOAT64,
        ],
        &|e| {
            e.ldarg(1).ldarg(2).op(OpCode::Ceq).if_else(
                |e| {
                    e.ldarg(3).ldarg(0).op(OpCode::Conv_R8).op(OpCode::Add);
                },
                |e| {
                    e.ldc_r8(-1.0);
                },
            );
            e.stsfld(last.clone()).ret();
        },
    );
    add(
        "OnlyFromADetour",
        TypeSig::INT32,
        vec![
            TypeSig::INT32,
            TypeSig::INT32,
            TypeSig::OBJECT,
            TypeSig::OBJECT,
        ],
        &|e| {
            e.ldarg(2).ldarg(3).op(OpCode::Ceq);
            e.ldarg(0).ldarg(1).op(OpCode::Add).op(OpCode::Mul).ret();
        },
    );
    let mut eight = vec![TypeSig::INT64; 7];
    eight.push(TypeSig::OBJECT);
    add("Eight", TypeSig::INT64, eight, &|e| {
        e.ldarg(7).if_else(
            |e| {
                e.ldc_i8(100);
            },
            |e| {
                e.ldc_i8(0);
            },
        );
        for index in 0..7 {
            e.ldarg(index).op(OpCode::Add);
        }
        e.ret();
    });
    add(
        "Narrow",
        TypeSig::INT32,
        vec![
            TypeSig::SBYTE,
            TypeSig::BYTE,
            TypeSig::INT16,
            TypeSig::UINT16,
        ],
        &|e| {
            e.ldarg(0).ldarg(1).op(OpCode::Add);
            e.ldarg(2).op(OpCode::Add).ldarg(3).op(OpCode::Add).ret();
        },
    );
    add("MinusOne", TypeSig::SBYTE, vec![], &|e| {
        e.ldc_i4(-1).ret();
    });
    add(
        "TakesPair",
        TypeSig::INT64,
        vec![
            TypeSig::OBJECT,
            TypeSig::ValueType(TypeDefOrRef::TypeDef(pair.clone())),
        ],
        &|e| {
            e.ldarg(1).ldfld(pair_count.clone());
            e.ldarg(1).ldfld(pair_weight.clone()).op(OpCode::Conv_I8);
            e.op(OpCode::Add).ret();
        },
    );
    add(
        "SameAfterCollecting",
        TypeSig::OBJECT,
        vec![TypeSig::OBJECT],
        &|e| {
            e.ldc_i4(512).call(garbage.clone());
            e.ldc_i4(2).call(collect_times.clone());
            e.ldarg(0).ret();
        },
    );
    add(
        "FloatFirst",
        TypeSig::FLOAT32,
        vec![TypeSig::FLOAT32, TypeSig::OBJECT, TypeSig::INT32],
        &|e| {
            e.ldarg(1).if_else(
                |e| {
                    e.ldarg(0).ldarg(2).op(OpCode::Conv_R4).op(OpCode::Add);
                },
                |e| {
                    e.ldc_i4(-1).op(OpCode::Conv_R4);
                },
            );
            e.ret();
        },
    );
    add("Overloaded", TypeSig::INT32, vec![TypeSig::INT32], &|e| {
        e.ldarg(0).ret();
    });
    add("Overloaded", TypeSig::INT32, vec![TypeSig::OBJECT], &|e| {
        e.ldc_i4(100).ret();
    });
    let day_of_week = TypeSig::ValueType(module.corlib_type("System.DayOfWeek").unwrap());
    add("DayAfter", TypeSig::INT32, vec![day_of_week], &|e| {
        e.ldarg(0).ldc_i4(1).op(OpCode::Add).ret();
    });
    let int_ref = TypeSig::ByRef(Box::new(TypeSig::INT32));
    add("Increment", TypeSig::INT32, vec![int_ref.clone()], &|e| {
        e.ldarg(0).ldarg(0).op(OpCode::Ldind_I4);
        e.ldc_i4(1).op(OpCode::Add).op(OpCode::Stind_I4);
        e.ldarg(0).op(OpCode::Ldind_I4).ret();
    });
    let int_pointer = TypeSig::Ptr(Box::new(TypeSig::INT32));
    add("PointerTo", int_pointer, vec![int_ref.clone()], &|e| {
        e.ldarg(0).op(OpCode::Conv_U).ret();
    });
    add("RefTo", int_ref.clone(), vec![int_ref.clone()], &|e| {
        e.ldarg(0).ret();
    });
    let nullable = TypeSig::GenericInst {
        generic: Box::new(TypeSig::ValueType(
            module.corlib_type("System.Nullable`1").unwrap(),
        )),
        args: vec![TypeSig::INT32],
    };
    add("HasValue", TypeSig::INT32, vec![nullable], &|e| {
        e.ldc_i4(5).ret();
    });
    add(
        "Seventeen",
        TypeSig::INT32,
        vec![TypeSig::INT32; 17],
        &|e| {
            e.ldarg(0);
            for index in 1..17 {
                e.ldarg(index).op(OpCode::Add);
            }
            e.ret();
        },
    );
    let inner = TypeDef::new(
        TypeAttributes::NestedPublic | TypeAttributes::Abstract | TypeAttributes::Sealed,
        "",
        "Inner",
        Some(object.clone()),
    );
    ty.add_nested_type(inner).add_method(
        Method::public_static(
            "Twice",
            MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ldarg(0).ldc_i4(2).op(OpCode::Mul).ret();
        })),
    );
    let detoured = add(
        "Detoured",
        TypeSig::INT32,
        vec![TypeSig::OBJECT, TypeSig::INT32],
        &|e| {
            // x == (x / 7) * 7 + x % 7
            e.ldarg(1)
                .ldc_i4(7)
                .op(OpCode::Div)
                .ldc_i4(7)
                .op(OpCode::Mul);
            e.ldarg(1).ldc_i4(7).op(OpCode::Rem).op(OpCode::Add);
            e.ldc_i4(1).op(OpCode::Add).ret();
        },
    );
    detoured.get_mut().impl_flags |= MethodImplFlags::NoInlining;
    add("CallDetoured", TypeSig::INT32, vec![TypeSig::INT32], &|e| {
        e.ldstr("seen").ldstr("-9").call(concat.clone());
        e.ldarg(0).call(detoured.clone()).ret();
    });
    module.write().unwrap()
}

/// Loads the assembly for the runtime under test.
pub fn load(runtime: &Runtime, target: Target) {
    runtime
        .load_assembly_bytes(ASSEMBLY, &assembly(target))
        .unwrap();
}

/// The entry point of a static method of `Ops`.
pub fn entry(runtime: &Runtime, method: &str) -> usize {
    runtime.method_pointer(ASSEMBLY, TYPE, method).unwrap() as usize
}

/// Collects what is dead, after making enough garbage for the live objects
/// to have somewhere to move to.
pub fn collect(runtime: &Runtime) {
    // SAFETY (each call): a static method of `Ops`, given what it takes.
    unsafe { runtime.invoke(entry(runtime, "Garbage"), &[512]) }.unwrap();
    unsafe { runtime.invoke(entry(runtime, "Collect"), &[3]) }.unwrap();
    if runtime.backend() == hao_runtime::Backend::CoreClr {
        unsafe { runtime.invoke(entry(runtime, "Compact"), &[]) }.unwrap();
    }
}

/// A handle to a new string, `"item-7"`.
pub fn text(runtime: &Runtime) -> ObjectHandle {
    // SAFETY: `string Text()` is static.
    unsafe { runtime.call_returning_handle(entry(runtime, "Text"), &[]) }.unwrap()
}

/// What `ToString` gives for the handle's object.
pub fn text_of(runtime: &Runtime, handle: &ObjectHandle) -> Option<String> {
    // SAFETY: `string TextOf(object)` is static.
    unsafe { runtime.call_on_handle_returning_string(entry(runtime, "TextOf"), handle, &[]) }
        .unwrap()
}
