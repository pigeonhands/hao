//! The managed side of the tests of calls that keep what the method threw:
//! an assembly of methods with many and mixed arguments, each with a twin
//! that throws, and a caller with a `catch` to throw into.

#![allow(
    dead_code,
    reason = "each test binary uses the part of this its runtime supports"
)]

use hao::{
    dotnet::{
        entries::{
            well_known::{GcMethod, StringMethod, SystemType},
            Field, Method, TypeDef, TypeDefOrRef,
        },
        il::{Emitter, OpCode},
        md::streams::tables_stream::{FieldFlags, MethodImplFlags, TypeAttributes},
        module::{ModuleKind, TargetRuntime},
        signature::{FieldSig, MethodSig, TypeSig},
    },
    Module,
};
use hao_runtime::{
    HandleCallArgument, HandleCallOutcome, HandleCallResult, HandleCallResultKind, ObjectHandle,
    Runtime,
};

pub const ASSEMBLY: &str = "Catching";
pub const TYPE: &str = "Catching.Ops";
/// The full name of the exception every method here throws.
pub const BOOM: &str = "Catching.Boom";
/// The text of the string `Item` returns.
pub const ITEM: &str = "item-7";

/// The type of one parameter of a [`Shape`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Parameter {
    Int64,
    Int32,
    Float32,
    Float64,
    /// A string, counted by its length.
    Object,
}

/// What a [`Shape`]'s method returns.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Returns {
    Nothing,
    Int64,
    NativeInt,
    Float32,
    Float64,
    /// A new `Boom` whose `Code` is the result.
    Object,
}

/// A method of the test assembly: `name` returns the sum of each argument
/// times its position from 1 (in `LastVoid` when it returns nothing), and
/// `name` + `Throws` throws a `Boom` with that sum as its `Code` and `name`
/// as its message.
#[derive(Debug, Clone)]
pub struct Shape {
    pub name: &'static str,
    pub parameters: Vec<Parameter>,
    pub returns: Returns,
}

/// Every shape the assembly has a method for.
pub fn shapes() -> Vec<Shape> {
    use Parameter::{Float32, Float64, Int32, Int64, Object};
    let shape = |name, parameters: &[Parameter], returns| Shape {
        name,
        parameters: parameters.to_vec(),
        returns,
    };
    vec![
        shape("Seven", &[Int64; 7], Returns::Int64),
        shape("Eight", &[Int64; 8], Returns::Int64),
        shape("Twelve", &[Int64; 12], Returns::Int64),
        shape("NarrowOnStack", &[Int32; 9], Returns::Int64),
        shape("FloatFirst", &[Float32, Int64, Int64], Returns::Float64),
        shape("FloatMiddle", &[Int64, Float64, Int64], Returns::Float32),
        shape("FloatLast", &[Int64, Int64, Float32], Returns::Float64),
        shape("TenDoubles", &[Float64; 10], Returns::Float64),
        shape(
            "MixedOnStack",
            &[
                Int64, Int64, Int64, Int64, Int64, Int64, Int64, Float64, Int64, Float32, Int32,
                Float64,
            ],
            Returns::Float64,
        ),
        shape(
            "SixteenMixed",
            &[
                Float32, Int64, Float64, Int32, Float32, Int64, Float64, Int32, Float32, Int64,
                Float64, Int32, Float32, Int64, Float64, Int32,
            ],
            Returns::Int64,
        ),
        shape(
            "ObjectsOnStack",
            &[
                Object, Int64, Int64, Int64, Int64, Int64, Int64, Object, Float64, Object,
            ],
            Returns::Int64,
        ),
        shape("ReturnsNothing", &[Int64, Float64], Returns::Nothing),
        shape("ReturnsPointer", &[Int64, Int64], Returns::NativeInt),
        shape("ReturnsSingle", &[Float32, Float32], Returns::Float32),
        shape("ReturnsObject", &[Int64, Float64, Object], Returns::Object),
        shape("NoArguments", &[], Returns::Int64),
    ]
}

impl Parameter {
    fn type_sig(self) -> TypeSig {
        match self {
            Parameter::Int64 => TypeSig::INT64,
            Parameter::Int32 => TypeSig::INT32,
            Parameter::Float32 => TypeSig::FLOAT32,
            Parameter::Float64 => TypeSig::FLOAT64,
            Parameter::Object => TypeSig::OBJECT,
        }
    }
}

impl Shape {
    /// The value of the argument at `index`, as a number, offset by `seed`
    /// so that calls differ.
    fn value(&self, index: usize, seed: i64) -> f64 {
        match self.parameters[index] {
            Parameter::Int64 => (index as i64 * 1_000_003 + seed) as f64,
            Parameter::Int32 => (seed - index as i64 * 11) as i32 as f64,
            Parameter::Float32 => (index as f32 + 0.5 + seed as f32) as f64,
            Parameter::Float64 => index as f64 * 1.25 - 3.0 + seed as f64,
            Parameter::Object => ITEM.len() as f64,
        }
    }

    /// The sum the method computes for the arguments of `seed`.
    pub fn sum(&self, seed: i64) -> f64 {
        (0..self.parameters.len())
            .map(|index| self.value(index, seed) * (index as f64 + 1.0))
            .sum()
    }

    /// The arguments of `seed`, every object being `item`.
    pub fn arguments<'a>(&self, seed: i64, item: &'a ObjectHandle) -> Vec<HandleCallArgument<'a>> {
        (0..self.parameters.len())
            .map(|index| {
                let value = self.value(index, seed);
                match self.parameters[index] {
                    Parameter::Int64 => HandleCallArgument::Integer(value as i64 as u64),
                    // The upper half of a narrow integer's slot is not the
                    // method's to read.
                    Parameter::Int32 => HandleCallArgument::Integer(
                        0xDEAD_BEEF_0000_0000 | value as i32 as u32 as u64,
                    ),
                    Parameter::Float32 => HandleCallArgument::Float32(value as f32),
                    Parameter::Float64 => HandleCallArgument::Float64(value),
                    Parameter::Object => HandleCallArgument::Handle(item),
                }
            })
            .collect()
    }

    /// The result kind to ask for.
    pub fn result_kind(&self) -> HandleCallResultKind {
        match self.returns {
            Returns::Nothing => HandleCallResultKind::Nothing,
            Returns::Int64 | Returns::NativeInt => HandleCallResultKind::Integer,
            Returns::Float32 => HandleCallResultKind::Float32,
            Returns::Float64 => HandleCallResultKind::Float64,
            Returns::Object => HandleCallResultKind::Handle,
        }
    }
}

/// How the tests' own collections are spelled for the runtime under test.
#[derive(Clone, Copy, PartialEq)]
pub enum Target {
    CoreClr,
    Mono,
}

/// ```csharp
/// public class Catching.Boom : Exception {
///     public int Code;
///     public Boom(string message, int code) : base(message) { Code = code; }
/// }
/// public static class Catching.Ops {
///     public static object Last;       // the last Boom thrown
///     public static object Weak;       // a WeakReference to it
///     public static object Caught;     // what CallThrough caught
///     public static string Trace;      // and its StackTrace
///     public static double LastVoid;
///     public static int Runs;         // calls of Hooked
///
///     public static object Item() => string.Concat("item", "-7");
///     static int Len(object o) => ((string)o).Length;
///     [NoInlining] public static void Fail(string message, int code) {
///         var boom = new Boom(message, code);
///         Last = boom; Weak = new WeakReference(boom);
///         throw boom;
///     }
///     public static long Throw(long code) { Fail("boom", (int)code); return 0; }
///     public static void ThrowOther() => throw new Exception("other");
///     public static int CodeOf(object boom) => ((Boom)boom).Code;
///     public static int IsLast(object boom) => boom == Last ? 1 : 0;
///     public static int CaughtIsLast() => Caught != null && Caught == Last ? 1 : 0;
///     public static string GetTrace() => Trace;
///     public static void Forget() { Last = null; Caught = null; Trace = null; }
///     public static int WeakIsAlive() => ((WeakReference)Weak).IsAlive ? 1 : 0;
///     public static double GetLastVoid() => LastVoid;
///     public static int GetRuns() => Runs;
///     public static void Collect(int count) { while (count-- > 0) GC.Collect(); }
///     public static void Garbage(int count) { while (count-- > 0) _ = new byte[1024]; }
///     public static void Compact() => GC.Collect(2, GCCollectionMode.Forced, true, true);
///
///     // One per shape, and one that throws:
///     public static R Name(P0 p0, P1 p1, …) { double sum = p0 * 1 + p1 * 2 + …; return (R)sum; }
///     public static R NameThrows(P0 p0, …) { …; Fail("Name", (int)sum); return (R)sum; }
///
///     // A struct by value: `public struct Catching.Pair { public long Count; public double Weight; }`
///     public static long TakePair(Pair pair, int scale) => pair.Count * scale + (long)pair.Weight;
///     public static long TakePairThrows(Pair pair, int scale) { Fail("TakePair", (int)…); … }
///
///     // Throws for a negative argument; long enough to patch.
///     [NoInlining] public static long Hooked(long x) {
///         Runs++;
///         if (x < 0) Throw(x);
///         return (x / 7) * 7 + x % 7 + 1;
///     }
///     // The caller a detour over `Hooked` throws into.
///     [NoInlining] public static long CallHooked(long x) {
///         try { return Hooked(x); }
///         catch (Exception e) { Caught = e; Trace = e.StackTrace; return -1; }
///     }
///     // The same caller, calling whatever code is at `target` as a
///     // managed `long M(long)`.
///     [NoInlining] public static long CallThrough(nint target, long x) {
///         try { return ((delegate*<long, long>)target)(x); }
///         catch (Exception e) { Caught = e; Trace = e.StackTrace; return -1; }
///     }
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
    let length = module
        .import_well_known_method(StringMethod::GetLength)
        .unwrap();
    let collect = module.import_well_known_method(GcMethod::Collect).unwrap();
    let string = module.corlib_type(SystemType::String).unwrap();
    let byte = module.corlib_type(SystemType::Byte).unwrap();
    let exception = module.corlib_type(SystemType::Exception).unwrap();
    let exception_constructor = module
        .import_corlib_method(
            SystemType::Exception,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::STRING]),
        )
        .unwrap();
    let stack_trace = module
        .import_corlib_method(
            SystemType::Exception,
            "get_StackTrace",
            MethodSig::new_instance(TypeSig::STRING, vec![]),
        )
        .unwrap();
    let weak_reference = module.corlib_type("System.WeakReference").unwrap();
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

    let boom = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        ASSEMBLY,
        "Boom",
        Some(exception.clone()),
    ));
    let code = boom.add_field(Field::new(
        FieldFlags::Public,
        "Code",
        FieldSig::new(TypeSig::INT32),
    ));
    let new_boom = boom.add_method(
        Method::new_ctor(vec![TypeSig::STRING, TypeSig::INT32]).with_body(Emitter::build(|e| {
            e.ldarg(0).ldarg(1).call(exception_constructor.clone());
            e.ldarg(0).ldarg(2).stfld(code.clone()).ret();
        })),
    );
    let boom_type = TypeDefOrRef::TypeDef(boom.clone());

    let ty = module.add_static_class(ASSEMBLY, "Ops").unwrap();
    let field = |name: &str, signature: TypeSig| {
        ty.add_field(Field::public_static(name, FieldSig::new(signature)))
    };
    let last = field("Last", TypeSig::OBJECT);
    let weak = field("Weak", TypeSig::OBJECT);
    let caught = field("Caught", TypeSig::OBJECT);
    let trace = field("Trace", TypeSig::STRING);
    let last_void = field("LastVoid", TypeSig::FLOAT64);
    let runs = field("Runs", TypeSig::INT32);
    let add = |name: &str, returns: TypeSig, params: Vec<TypeSig>, body: &dyn Fn(&mut Emitter)| {
        ty.add_method(
            Method::public_static(name, MethodSig::new_static(returns, params))
                .with_body(Emitter::build(|e| body(e))),
        )
    };

    add("Item", TypeSig::OBJECT, vec![], &|e| {
        e.ldstr("item").ldstr("-7").call(concat.clone()).ret();
    });
    let fail = add(
        "Fail",
        TypeSig::VOID,
        vec![TypeSig::STRING, TypeSig::INT32],
        &|e| {
            let thrown = e.declare_local(TypeSig::OBJECT);
            e.ldarg(0).ldarg(1).newobj(new_boom.clone()).stloc(thrown);
            e.ldloc(thrown).stsfld(last.clone());
            e.ldloc(thrown)
                .newobj(new_weak_reference.clone())
                .stsfld(weak.clone());
            e.ldloc(thrown).op(OpCode::Throw);
        },
    );
    fail.get_mut().impl_flags |= MethodImplFlags::NoInlining;
    let throw = add("Throw", TypeSig::INT64, vec![TypeSig::INT64], &|e| {
        e.ldstr("boom")
            .ldarg(0)
            .op(OpCode::Conv_I4)
            .call(fail.clone());
        e.ldc_i8(0).ret();
    });
    add("ThrowOther", TypeSig::VOID, vec![], &|e| {
        e.ldstr("other")
            .newobj(exception_constructor.clone())
            .op(OpCode::Throw);
    });
    add("CodeOf", TypeSig::INT32, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0)
            .castclass(boom_type.clone())
            .ldfld(code.clone())
            .ret();
    });
    add("IsLast", TypeSig::INT32, vec![TypeSig::OBJECT], &|e| {
        e.ldarg(0).ldsfld(last.clone()).op(OpCode::Ceq).ret();
    });
    add("CaughtIsLast", TypeSig::INT32, vec![], &|e| {
        e.ldsfld(caught.clone()).if_else(
            |e| {
                e.ldsfld(caught.clone())
                    .ldsfld(last.clone())
                    .op(OpCode::Ceq);
            },
            |e| {
                e.ldc_i4(0);
            },
        );
        e.ret();
    });
    add("GetTrace", TypeSig::STRING, vec![], &|e| {
        e.ldsfld(trace.clone()).ret();
    });
    add("Forget", TypeSig::VOID, vec![], &|e| {
        e.ldnull().stsfld(last.clone());
        e.ldnull().stsfld(caught.clone());
        e.ldnull().stsfld(trace.clone()).ret();
    });
    add("WeakIsAlive", TypeSig::INT32, vec![], &|e| {
        e.ldsfld(weak.clone())
            .castclass(weak_reference.clone())
            .callvirt(is_alive.clone())
            .ret();
    });
    add("GetLastVoid", TypeSig::FLOAT64, vec![], &|e| {
        e.ldsfld(last_void.clone()).ret();
    });
    add("GetRuns", TypeSig::INT32, vec![], &|e| {
        e.ldsfld(runs.clone()).ret();
    });
    add("Collect", TypeSig::VOID, vec![TypeSig::INT32], &|e| {
        let (top, end) = (e.label(), e.label());
        e.mark(top);
        e.ldarg(0).ldc_i4(0).branch(OpCode::Ble, end);
        e.call(collect.clone());
        e.ldarg(0).ldc_i4(1).op(OpCode::Sub).starg(0);
        e.branch(OpCode::Br, top);
        e.mark(end);
        e.ret();
    });
    add("Garbage", TypeSig::VOID, vec![TypeSig::INT32], &|e| {
        let (top, end) = (e.label(), e.label());
        e.mark(top);
        e.ldarg(0).ldc_i4(0).branch(OpCode::Ble, end);
        e.new_array(byte.clone(), 1024).pop();
        e.ldarg(0).ldc_i4(1).op(OpCode::Sub).starg(0);
        e.branch(OpCode::Br, top);
        e.mark(end);
        e.ret();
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

    for shape in shapes() {
        for throws in [false, true] {
            let name = if throws {
                format!("{}Throws", shape.name)
            } else {
                shape.name.to_owned()
            };
            let returns = match shape.returns {
                Returns::Nothing => TypeSig::VOID,
                Returns::Int64 => TypeSig::INT64,
                Returns::NativeInt => TypeSig::NATIVE_INT,
                Returns::Float32 => TypeSig::FLOAT32,
                Returns::Float64 => TypeSig::FLOAT64,
                Returns::Object => TypeSig::OBJECT,
            };
            let params = shape.parameters.iter().map(|p| p.type_sig()).collect();
            add(&name, returns, params, &|e| {
                let sum = e.declare_local(TypeSig::FLOAT64);
                e.ldc_r8(0.0);
                for (index, parameter) in shape.parameters.iter().enumerate() {
                    e.ldarg(index as u16);
                    if *parameter == Parameter::Object {
                        e.castclass(string.clone()).callvirt(length.clone());
                    }
                    e.op(OpCode::Conv_R8);
                    e.ldc_r8(index as f64 + 1.0).op(OpCode::Mul).op(OpCode::Add);
                }
                e.stloc(sum);
                if throws {
                    e.ldstr(shape.name)
                        .ldloc(sum)
                        .op(OpCode::Conv_I4)
                        .call(fail.clone());
                }
                match shape.returns {
                    Returns::Nothing => {
                        e.ldloc(sum).stsfld(last_void.clone());
                    }
                    Returns::Int64 => {
                        e.ldloc(sum).op(OpCode::Conv_I8);
                    }
                    Returns::NativeInt => {
                        e.ldloc(sum).op(OpCode::Conv_I);
                    }
                    Returns::Float32 => {
                        e.ldloc(sum).op(OpCode::Conv_R4);
                    }
                    Returns::Float64 => {
                        e.ldloc(sum);
                    }
                    Returns::Object => {
                        e.ldstr("returned")
                            .ldloc(sum)
                            .op(OpCode::Conv_I4)
                            .newobj(new_boom.clone());
                    }
                }
                e.ret();
            });
        }
    }

    let value_type = module.corlib_type(SystemType::ValueType).unwrap();
    let pair = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed | TypeAttributes::SequentialLayout,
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
    let pair_type = TypeSig::ValueType(TypeDefOrRef::TypeDef(pair.clone()));
    for throws in [false, true] {
        let name = if throws { "TakePairThrows" } else { "TakePair" };
        add(
            name,
            TypeSig::INT64,
            vec![pair_type.clone(), TypeSig::INT32],
            &|e| {
                let total = e.declare_local(TypeSig::INT64);
                e.ldarga(0).ldfld(pair_count.clone());
                e.ldarg(1).op(OpCode::Conv_I8).op(OpCode::Mul);
                e.ldarga(0).ldfld(pair_weight.clone()).op(OpCode::Conv_I8);
                e.op(OpCode::Add).stloc(total);
                if throws {
                    e.ldstr("TakePair")
                        .ldloc(total)
                        .op(OpCode::Conv_I4)
                        .call(fail.clone());
                }
                e.ldloc(total).ret();
            },
        );
    }

    let hooked = add("Hooked", TypeSig::INT64, vec![TypeSig::INT64], &|e| {
        e.ldsfld(runs.clone())
            .ldc_i4(1)
            .op(OpCode::Add)
            .stsfld(runs.clone());
        e.ldarg(0).ldc_i8(0).op(OpCode::Clt).if_then(|e| {
            e.ldarg(0).call(throw.clone()).pop();
        });
        // x == (x / 7) * 7 + x % 7
        e.ldarg(0)
            .ldc_i8(7)
            .op(OpCode::Div)
            .ldc_i8(7)
            .op(OpCode::Mul);
        e.ldarg(0).ldc_i8(7).op(OpCode::Rem).op(OpCode::Add);
        e.ldc_i8(1).op(OpCode::Add).ret();
    });
    hooked.get_mut().impl_flags |= MethodImplFlags::NoInlining;
    // `try { result = <call>; } catch (Exception e) { Caught = e; Trace = e.StackTrace; result = -1; }`
    let catching = |e: &mut Emitter, call: &dyn Fn(&mut Emitter)| {
        let result = e.declare_local(TypeSig::INT64);
        let seen = e.declare_local(TypeSig::Class(exception.clone()));
        e.try_catch(
            exception.clone(),
            |e| {
                call(e);
                e.stloc(result);
            },
            |e| {
                e.stloc(seen);
                e.ldloc(seen).stsfld(caught.clone());
                e.ldloc(seen)
                    .callvirt(stack_trace.clone())
                    .stsfld(trace.clone());
                e.ldc_i8(-1).stloc(result);
            },
        );
        e.ldloc(result).ret();
    };
    let call_hooked = add("CallHooked", TypeSig::INT64, vec![TypeSig::INT64], &|e| {
        catching(e, &|e| {
            e.ldarg(0).call(hooked.clone());
        });
    });
    call_hooked.get_mut().impl_flags |= MethodImplFlags::NoInlining;
    let call_through = add(
        "CallThrough",
        TypeSig::INT64,
        vec![TypeSig::NATIVE_INT, TypeSig::INT64],
        &|e| {
            catching(e, &|e| {
                e.ldarg(1)
                    .ldarg(0)
                    .calli(MethodSig::new_static(TypeSig::INT64, vec![TypeSig::INT64]));
            });
        },
    );
    call_through.get_mut().impl_flags |= MethodImplFlags::NoInlining;
    module.write().unwrap()
}

/// The entry point of `Catching.Ops::method`.
pub fn entry(runtime: &Runtime, method: &str) -> usize {
    runtime.method_pointer(ASSEMBLY, TYPE, method).unwrap() as usize
}

/// A handle to the string `Item` returns.
pub fn item(runtime: &Runtime) -> ObjectHandle {
    let made = unsafe {
        runtime.call_with_handles(entry(runtime, "Item"), &[], HandleCallResultKind::Handle)
    };
    match made.unwrap() {
        HandleCallResult::Handle(handle) => handle,
        other => panic!("expected a handle, got {other:?}"),
    }
}

/// `Catching.Ops::CodeOf(boom)`, given `CodeOf`'s entry point.
pub fn code_of(runtime: &Runtime, code_of: usize, boom: &ObjectHandle) -> i32 {
    let code = unsafe {
        runtime.call_with_handles(
            code_of,
            &[HandleCallArgument::Handle(boom)],
            HandleCallResultKind::Integer,
        )
    };
    match code {
        Ok(HandleCallResult::Integer(code)) => code as i32,
        other => panic!("expected CodeOf's result, got {other:?}"),
    }
}

/// A shape with the entry points of its two methods, looked up beforehand
/// for a thread that cannot look anything up.
pub struct Prepared {
    pub shape: Shape,
    pub returning: usize,
    pub throwing: usize,
}

/// Every shape, with its methods compiled.
pub fn prepare(runtime: &Runtime) -> Vec<Prepared> {
    shapes()
        .into_iter()
        .map(|shape| Prepared {
            returning: entry(runtime, shape.name),
            throwing: entry(runtime, &format!("{}Throws", shape.name)),
            shape,
        })
        .collect()
}

/// Calls both methods of `prepared` with the arguments of `seed`, keeping
/// what the throwing one throws, and returns what was wrong, if anything.
/// `code_of_entry` and `last_void_entry` are the entry points of `CodeOf`
/// and `GetLastVoid`; the latter is `None` where other threads are making
/// calls, since they share the field it reads.
pub fn check(
    runtime: &Runtime,
    prepared: &Prepared,
    seed: i64,
    item: &ObjectHandle,
    code_of_entry: usize,
    last_void_entry: Option<usize>,
) -> Result<(), String> {
    let shape = &prepared.shape;
    let arguments = shape.arguments(seed, item);
    let sum = shape.sum(seed);
    let name = shape.name;

    // SAFETY: the method takes these arguments and returns this kind.
    let returned = unsafe {
        runtime.call_with_handles_keeping_exception(
            prepared.returning,
            &arguments,
            shape.result_kind(),
        )
    };
    match (shape.returns, returned) {
        (Returns::Nothing, Ok(HandleCallOutcome::Returned(HandleCallResult::Nothing))) => {
            if let Some(last_void_entry) = last_void_entry {
                let stored = unsafe {
                    runtime.call_with_handles(last_void_entry, &[], HandleCallResultKind::Float64)
                };
                if !matches!(stored, Ok(HandleCallResult::Float64(stored)) if stored == sum) {
                    return Err(format!("{name} stored {stored:?}, not {sum}"));
                }
            }
        }
        (
            Returns::Int64 | Returns::NativeInt,
            Ok(HandleCallOutcome::Returned(HandleCallResult::Integer(value))),
        ) if value as i64 == sum as i64 => {}
        (Returns::Float32, Ok(HandleCallOutcome::Returned(HandleCallResult::Float32(value))))
            if value == sum as f32 => {}
        (Returns::Float64, Ok(HandleCallOutcome::Returned(HandleCallResult::Float64(value))))
            if value == sum => {}
        (Returns::Object, Ok(HandleCallOutcome::Returned(HandleCallResult::Handle(handle))))
            if !handle.is_null() && code_of(runtime, code_of_entry, &handle) == sum as i32 => {}
        (_, other) => return Err(format!("{name} gave {other:?} for a sum of {sum}")),
    }

    // SAFETY: as above.
    let thrown = unsafe {
        runtime.call_with_handles_keeping_exception(
            prepared.throwing,
            &arguments,
            shape.result_kind(),
        )
    };
    match thrown {
        Ok(HandleCallOutcome::Threw(caught)) => {
            if caught.type_name != BOOM || caught.message != name {
                return Err(format!(
                    "{name}Throws threw {}: {}",
                    caught.type_name, caught.message
                ));
            }
            let code = code_of(runtime, code_of_entry, &caught.exception);
            if code != sum as i32 {
                return Err(format!(
                    "{name}Throws threw code {code}, not {}",
                    sum as i32
                ));
            }
            Ok(())
        }
        other => Err(format!("{name}Throws gave {other:?}")),
    }
}
