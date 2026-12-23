//! The managed side of the tests that call a hooked method's original: static
//! methods of every shape that count their runs and throw on request, each
//! with a managed caller that catches.

#![allow(dead_code, reason = "each test binary uses the part of this it needs")]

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

pub use super::catching::Target;

pub const ASSEMBLY: &str = "HookedMethods";
pub const TYPE: &str = "HookedMethods.Ops";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Parameter {
    Int32,
    Float32,
    Float64,
    /// The string `item-7`, counted by its length.
    Object,
    Decimal,
    /// Three floats, counted by their sum.
    Vector,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Returns {
    Nothing,
    Int32,
    Float32,
    Float64,
    /// A string as long as the sum.
    Object,
    Decimal,
}

pub struct Shape {
    pub name: &'static str,
    pub parameters: &'static [Parameter],
    pub returns: Returns,
}

use Parameter::{Decimal, Float32, Float64, Int32, Object, Vector};

pub const SHAPES: &[Shape] = &[
    shape("Short", &[Object, Int32], Returns::Int32),
    shape("NoArguments", &[], Returns::Int32),
    shape("OnlyFloats", &[Float64, Float32], Returns::Float64),
    shape("Single", &[Float32, Int32], Returns::Float32),
    shape(
        "Objects",
        &[Int32, Object, Float64, Object],
        Returns::Object,
    ),
    shape("Nothing", &[Int32, Float64], Returns::Nothing),
    shape("Seven", &[Int32; 7], Returns::Int32),
    shape(
        "Twelve",
        &[
            Float32, Int32, Object, Int32, Float64, Int32, Int32, Int32, Int32, Float32, Object,
            Float64,
        ],
        Returns::Float64,
    ),
    shape(
        "Sixteen",
        &[
            Int32, Float64, Float64, Float64, Float64, Float64, Float64, Float64, Float64, Float64,
            Float32, Int32, Object, Int32, Int32, Int32,
        ],
        Returns::Int32,
    ),
    shape("Seventeen", &[Int32; 17], Returns::Int32),
    shape("Price", &[Object, Decimal, Int32], Returns::Int32),
    shape(
        "PriceOnStack",
        &[Int32, Int32, Int32, Int32, Int32, Int32, Decimal, Int32],
        Returns::Int32,
    ),
    shape(
        "PriceSplit",
        &[Int32, Int32, Int32, Int32, Int32, Decimal, Int32],
        Returns::Int32,
    ),
    shape("PriceReturned", &[Int32], Returns::Decimal),
    shape("Position", &[Object, Vector, Int32], Returns::Int32),
];

const fn shape(name: &'static str, parameters: &'static [Parameter], returns: Returns) -> Shape {
    Shape {
        name,
        parameters,
        returns,
    }
}

impl Parameter {
    /// The value its caller passes at `index`, as a number.
    pub fn value(self, index: usize) -> f64 {
        let index = index as f64;
        match self {
            Int32 => index + 1.0,
            Float32 => index + 0.5,
            Float64 => index * 1.25,
            Object => 6.0,
            Decimal => index + 2.0,
            Vector => 3.0 * index + 3.0,
        }
    }
}

impl Shape {
    pub fn named(name: &str) -> &'static Shape {
        SHAPES.iter().find(|shape| shape.name == name).unwrap()
    }

    /// What the method returns to its caller: each argument times its
    /// position from 1, added up.
    pub fn sum(&self) -> f64 {
        let values = self.parameters.iter().enumerate();
        let sum: f64 = values
            .map(|(index, parameter)| parameter.value(index) * (index as f64 + 1.0))
            .sum();
        match self.returns {
            Returns::Nothing | Returns::Float32 | Returns::Float64 => sum,
            Returns::Int32 | Returns::Object | Returns::Decimal => sum.trunc(),
        }
    }
}

/// `MethodImplOptions.AggressiveOptimization`.
const OPTIMIZED_AT_ONCE: MethodImplFlags = MethodImplFlags::from_bits_retain(0x200);

/// ```csharp
/// public struct HookedMethods.Vector { public float X, Y, Z; }
/// public static class HookedMethods.Ops {
///     static int runs; static bool fail; static double lastVoid;
///     static object last, weak, caught;
///     static void Fail() {
///         var thrown = new Exception("boom");
///         last = thrown; weak = new WeakReference(thrown); throw thrown;
///     }
///     // One of these for each shape, and a caller of it:
///     [NoInlining] public static R Name(P0 p0, P1 p1, …) {
///         runs++; if (fail) Fail(); return (R)(p0 * 1 + p1 * 2 + …);
///     }
///     [NoInlining] public static double CallName() {
///         try { return (double)Name(1, 1.25, "item-7", …); }
///         catch (Exception e) { caught = e; return -1; }
///     }
///     public static void SetFail(int value) { fail = value; }
///     public static int Runs() => runs;
///     public static int CaughtIsLast() => caught != null && caught == last ? 1 : 0;
///     public static int HasCaught() => caught != null ? 1 : 0;
///     public static void Forget() { last = null; caught = null; }
///     public static int WeakIsAlive() => ((WeakReference)weak).IsAlive ? 1 : 0;
///     public static void Collect(int count) { while (count-- > 0) GC.Collect(); }
///     public static int Down(int n, int, …) => n == 0 ? 0 : Down(n - 1, 0, …) + 1;
///     public static Mask Masked(Vector at, Mask mask) { mask.Bits += 1; return mask; }
///     public static int CallDown(int n) => Down(n, 0, …);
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
    let new_string = module
        .import_corlib_method(
            SystemType::String,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::CHAR, TypeSig::INT32]),
        )
        .unwrap();
    let exception = module.corlib_type(SystemType::Exception).unwrap();
    let new_exception = module
        .import_corlib_method(
            SystemType::Exception,
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::STRING]),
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
    let decimal = TypeSig::ValueType(module.corlib_type("System.Decimal").unwrap());
    let new_decimal = module
        .import_corlib_method(
            "System.Decimal",
            ".ctor",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .unwrap();
    let decimal_to_double = module
        .import_corlib_method(
            "System.Decimal",
            "ToDouble",
            MethodSig::new_static(TypeSig::FLOAT64, vec![decimal.clone()]),
        )
        .unwrap();
    let value_type = module.corlib_type(SystemType::ValueType).unwrap();
    let vector = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed | TypeAttributes::SequentialLayout,
        ASSEMBLY,
        "Vector",
        Some(value_type),
    ));
    let sides = ["X", "Y", "Z"].map(|name| {
        vector.add_field(Field::new(
            FieldFlags::Public,
            name,
            FieldSig::new(TypeSig::FLOAT32),
        ))
    });
    let vector = TypeSig::ValueType(TypeDefOrRef::TypeDef(vector.clone()));

    let value_type = module.corlib_type(SystemType::ValueType).unwrap();
    let mask = module.add_type(TypeDef::new(
        TypeAttributes::Public | TypeAttributes::Sealed | TypeAttributes::SequentialLayout,
        ASSEMBLY,
        "Mask",
        Some(value_type),
    ));
    let bits = mask.add_field(Field::new(
        FieldFlags::Public,
        "Bits",
        FieldSig::new(TypeSig::INT32),
    ));
    let mask = TypeSig::ValueType(TypeDefOrRef::TypeDef(mask.clone()));

    let ty = module.add_static_class(ASSEMBLY, "Ops").unwrap();
    let field = |name: &str, signature: TypeSig| {
        ty.add_field(Field::public_static(name, FieldSig::new(signature)))
    };
    let runs = field("runs", TypeSig::INT32);
    let fail_next = field("fail", TypeSig::INT32);
    let last_void = field("lastVoid", TypeSig::FLOAT64);
    let last = field("last", TypeSig::OBJECT);
    let weak = field("weak", TypeSig::OBJECT);
    let caught = field("caught", TypeSig::OBJECT);
    let add = |name: &str, returns: TypeSig, params: Vec<TypeSig>, body: &dyn Fn(&mut Emitter)| {
        let method = ty.add_method(
            Method::public_static(name, MethodSig::new_static(returns, params))
                .with_body(Emitter::build(|e| body(e))),
        );
        // Compiled once and for all, so that a patch in the code stays in use.
        method.get_mut().impl_flags |= MethodImplFlags::NoInlining | OPTIMIZED_AT_ONCE;
        method
    };
    let fail = add("Fail", TypeSig::VOID, vec![], &|e| {
        let thrown = e.declare_local(TypeSig::OBJECT);
        e.ldstr("boom").newobj(new_exception.clone()).stloc(thrown);
        e.ldloc(thrown).stsfld(last.clone());
        e.ldloc(thrown)
            .newobj(new_weak_reference.clone())
            .stsfld(weak.clone());
        e.ldloc(thrown).op(OpCode::Throw);
    });
    add("SetFail", TypeSig::VOID, vec![TypeSig::INT32], &|e| {
        e.ldarg(0).stsfld(fail_next.clone()).ret();
    });
    add("Runs", TypeSig::INT32, vec![], &|e| {
        e.ldsfld(runs.clone()).ret();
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
    add("HasCaught", TypeSig::INT32, vec![], &|e| {
        e.ldsfld(caught.clone()).ldnull().op(OpCode::Cgt_Un).ret();
    });
    add("Forget", TypeSig::VOID, vec![], &|e| {
        e.ldnull().stsfld(last.clone());
        e.ldnull().stsfld(caught.clone()).ret();
    });
    add("WeakIsAlive", TypeSig::INT32, vec![], &|e| {
        e.ldsfld(weak.clone())
            .castclass(weak_reference.clone())
            .callvirt(is_alive.clone())
            .ret();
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

    add("Masked", mask.clone(), vec![vector.clone(), mask], &|e| {
        e.ldarga(1).ldarga(1).ldfld(bits.clone());
        e.ldc_i4(1).op(OpCode::Add).stfld(bits.clone());
        e.ldarg(1).ret();
    });

    // `static int Down(int n, int, …) => n == 0 ? 0 : Down(n - 1, 0, …) + 1`,
    // with seventeen parameters.
    let down = Method::public_static(
        "Down",
        MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32; 17]),
    );
    let down = ty.add_method(down);
    down.get_mut().impl_flags |= MethodImplFlags::NoInlining | OPTIMIZED_AT_ONCE;
    down.get_mut().body = Some(Emitter::build(|e| {
        e.ldarg(0).if_else(
            |e| {
                e.ldarg(0).ldc_i4(1).op(OpCode::Sub);
                for _ in 1..17 {
                    e.ldc_i4(0);
                }
                e.call(down.clone()).ldc_i4(1).op(OpCode::Add);
            },
            |e| {
                e.ldc_i4(0);
            },
        );
        e.ret();
    }));
    add("CallDown", TypeSig::INT32, vec![TypeSig::INT32], &|e| {
        e.ldarg(0);
        for _ in 1..17 {
            e.ldc_i4(0);
        }
        e.call(down.clone()).ret();
    });

    for shape in SHAPES {
        let params: Vec<TypeSig> = shape
            .parameters
            .iter()
            .map(|parameter| match parameter {
                Int32 => TypeSig::INT32,
                Float32 => TypeSig::FLOAT32,
                Float64 => TypeSig::FLOAT64,
                Object => TypeSig::OBJECT,
                Decimal => decimal.clone(),
                Vector => vector.clone(),
            })
            .collect();
        let returns = match shape.returns {
            Returns::Nothing => TypeSig::VOID,
            Returns::Int32 => TypeSig::INT32,
            Returns::Float32 => TypeSig::FLOAT32,
            Returns::Float64 => TypeSig::FLOAT64,
            Returns::Object => TypeSig::OBJECT,
            Returns::Decimal => decimal.clone(),
        };
        let method = add(shape.name, returns, params, &|e| {
            let sum = e.declare_local(TypeSig::FLOAT64);
            e.ldsfld(runs.clone())
                .ldc_i4(1)
                .op(OpCode::Add)
                .stsfld(runs.clone());
            e.ldsfld(fail_next.clone()).if_then(|e| {
                e.call(fail.clone());
            });
            e.ldc_r8(0.0);
            for (index, parameter) in shape.parameters.iter().enumerate() {
                let argument = index as u16;
                match parameter {
                    Int32 | Float32 | Float64 => {
                        e.ldarg(argument).op(OpCode::Conv_R8);
                    }
                    Object => {
                        e.ldarg(argument)
                            .castclass(string.clone())
                            .callvirt(length.clone())
                            .op(OpCode::Conv_R8);
                    }
                    Decimal => {
                        e.ldarg(argument).call(decimal_to_double.clone());
                    }
                    Vector => {
                        for (nth, side) in sides.iter().enumerate() {
                            e.ldarga(argument).ldfld(side.clone()).op(OpCode::Conv_R8);
                            if nth > 0 {
                                e.op(OpCode::Add);
                            }
                        }
                    }
                }
                e.ldc_r8(index as f64 + 1.0).op(OpCode::Mul).op(OpCode::Add);
            }
            e.stloc(sum);
            match shape.returns {
                Returns::Nothing => {
                    e.ldloc(sum).stsfld(last_void.clone());
                }
                Returns::Int32 => {
                    e.ldloc(sum).op(OpCode::Conv_I4);
                }
                Returns::Float32 => {
                    e.ldloc(sum).op(OpCode::Conv_R4);
                }
                Returns::Float64 => {
                    e.ldloc(sum);
                }
                Returns::Object => {
                    e.ldc_i4('x' as i32)
                        .ldloc(sum)
                        .op(OpCode::Conv_I4)
                        .newobj(new_string.clone());
                }
                Returns::Decimal => {
                    e.ldloc(sum).op(OpCode::Conv_I4).newobj(new_decimal.clone());
                }
            }
            e.ret();
        });
        add(
            &format!("Call{}", shape.name),
            TypeSig::FLOAT64,
            vec![],
            &|e| {
                let result = e.declare_local(TypeSig::FLOAT64);
                let seen = e.declare_local(TypeSig::Class(exception.clone()));
                let made = e.declare_local(vector.clone());
                e.try_catch(
                    exception.clone(),
                    |e| {
                        if let Some(index) = shape.parameters.iter().position(|p| *p == Vector) {
                            for (nth, side) in sides.iter().enumerate() {
                                e.ldloca(made)
                                    .ldc_r4((index + nth) as f32)
                                    .stfld(side.clone());
                            }
                        }
                        for (index, parameter) in shape.parameters.iter().enumerate() {
                            let value = parameter.value(index);
                            match parameter {
                                Int32 => {
                                    e.ldc_i4(value as i32);
                                }
                                Float32 => {
                                    e.ldc_r4(value as f32);
                                }
                                Float64 => {
                                    e.ldc_r8(value);
                                }
                                Object => {
                                    e.ldstr("item").ldstr("-7").call(concat.clone());
                                }
                                Decimal => {
                                    e.ldc_i4(value as i32).newobj(new_decimal.clone());
                                }
                                Vector => {
                                    e.ldloc(made);
                                }
                            }
                        }
                        e.call(method.clone());
                        match shape.returns {
                            Returns::Nothing => {
                                e.ldsfld(last_void.clone());
                            }
                            Returns::Int32 | Returns::Float32 | Returns::Float64 => {
                                e.op(OpCode::Conv_R8);
                            }
                            Returns::Object => {
                                e.castclass(string.clone())
                                    .callvirt(length.clone())
                                    .op(OpCode::Conv_R8);
                            }
                            Returns::Decimal => {
                                e.call(decimal_to_double.clone());
                            }
                        }
                        e.stloc(result);
                    },
                    |e| {
                        e.stloc(seen);
                        e.ldloc(seen).stsfld(caught.clone());
                        e.ldc_r8(-1.0).stloc(result);
                    },
                );
                e.ldloc(result).ret();
            },
        );
    }
    module.write().unwrap()
}
