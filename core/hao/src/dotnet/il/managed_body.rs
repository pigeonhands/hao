//! Support types for the [`managed_body!`](crate::managed_body) macro:
//! declarative method bodies for linear sequences of managed `call`/`callvirt`
//! with typed locals — the reflection/interop glue shape, e.g. "resolve a type,
//! fetch a method, prepare it, take its function pointer".
//!
//! The `managed_body!` macro itself is a procedural macro in the `hao-macros`
//! crate, re-exported as [`crate::managed_body`]; this module holds the types
//! its expansion builds ([`ManagedLocal`], [`ManagedMethod`], [`CallKind`],
//! [`ElemKind`]).
//!
//! Where [`callchain!`](crate::callchain) calls native function pointers with
//! monomorphic `i64` values, `managed_body!` calls managed methods through
//! [`MemberToken`]s, with class- and value-typed locals.  The macro does no
//! type reasoning of its own: the `types` and `methods` sections bind names
//! to small emit-time values ([`TypeSig`], [`ManagedMethod`]), and locals
//! bind to [`ManagedLocal`] instead of a bare `u16` — receiver loading
//! (`ldloc` for classes, `ldloca` for value types) and `call` vs `callvirt`
//! are decided from those values when the IL is emitted.
//!
//! Beyond straight-line calls the DSL also covers the imperative forms an
//! emitted helper (e.g. a bytecode interpreter) needs:
//!
//! - **arithmetic/bitwise/comparison** — `let c: Ty = a + b;`, `x = a ^ b;`,
//!   compound `x += b;` (operators `+ - * / % & | ^ << >>`, each with its
//!   compound form, and the comparisons `== != < > <= >=`; each operand a
//!   local or a literal). Opcodes follow the
//!   operand types: unsigned locals use `div.un`/`rem.un`/`shr.un`/`clt.un`/
//!   `cgt.un`, and a literal is loaded at the width of what it combines with or
//!   is stored into (`ldc.i8` beside an `i64`, `ldc.r4`/`ldc.r8` beside a float);
//! - **arrays** — `[u8]`/`[i32]`/`[i64]`/`[object]` locals with element load
//!   `let v: Ty = arr[i];`, store `arr[i] = v;` and `for x: Ty in arr { .. }`
//!   (the right `ldelem`/`stelem` comes from the array local's [`ElemKind`]);
//!   `arr.Length` / `len(arr)` is the length; `*T`/`&T` name a pointer /
//!   managed-reference local;
//! - **pointers** — `*p` reads and `*p = v;` writes through a `*T` or `&T` local
//!   (`ldind.*`/`stind.*`, or `ldobj`/`stobj` for a struct; a reference stored
//!   through a `&T` gets the collector's write barrier). `p + n` moves by `n`
//!   bytes;
//! - **numeric conversion** — `x as T` for a numeric local `x` and a numeric `T`
//!   (`conv.*`), extending by the signedness of `x`;
//! - **references** — the `null` literal (`ldnull`) as any operand/argument/result
//!   source, and `&obj.Field` for a field's address (`ldflda`, the byref mirror of
//!   the `obj.Field` read);
//! - **static fields** — `let v: Ty = Type::Field;` (`ldsfld`) and
//!   `Type::Field = v;` / `Type::Field = a <op> b;` (`stsfld`), where `Type` is a
//!   `types`/`import`-bound type: a field the module defines, or one of the
//!   [well-known fields](crate::dotnet::entries::well_known::WellKnownField)
//!   of an imported type (`String::Empty`), referenced from its assembly;
//! - **allocation, boxing and casts** — `let a: [T] = array(n);` (`newarr`); `box x`
//!   as an argument or a `let` source (boxing a value-type local), with an
//!   `[object]` element store auto-boxing a value; `let v: T = x as T;`
//!   (`unbox.any`, when `x` is an object), `let v: T = x as! T;` (`castclass`), and `x is T` as an
//!   `if`/`while` leaf (`isinst`). `T` is any type the body can spell,
//!   constructed ones included (`[[i32]]`, `List<i32>`). The type tokens
//!   resolve against the module, so these need a `module:`;
//! - **data-init tokens** — `typeof(T)` (`ldtoken T; call Type.GetTypeFromHandle`)
//!   as a `let` source or argument, and `init_array(arr, Type::Field)` (`ldtoken
//!   Type::Field; call RuntimeHelpers.InitializeArray`) for the array-initializer
//!   decrypt-stub shape;
//! - **instance methods** — `this: <type>,` before `params(..)` binds argument
//!   0 as the local `this` and loads the params from argument 1 on (a
//!   `bind(T)` receiver also gets `this.Field` access); `dotnet_class!`
//!   supplies it for instance methods and constructors;
//! - **reflection marshal** — `boxed_params()` builds an `object[]` of all the
//!   method's params, each value type boxed, for the box-args → invoke → unbox
//!   reflection-call stub (as a `let` source or a call argument);
//! - **control flow** — `if`/`else`, `while`, `for x: Ty in arr`, an infinite
//!   `loop { .. }`, and a `switch (idx) { case { .. } .. default { .. } }` jump
//!   table. A condition is a comparison of two operands (`i < 5`,
//!   `o != null`), a call, a truthy local or `x is T`, combined with `!`,
//!   `&&`, `||` and parentheses. `break;` and `continue;` act on the
//!   innermost loop (a `switch` is not one).
//! - **exceptions** — `try { .. } catch (Type) |ex| { .. } finally { .. }`:
//!   any number of `catch` clauses, tried in order, each naming a class
//!   (a `types`/`import` name) and optionally binding the exception to a
//!   local; an optional `finally`; or, without clauses, `try { .. } fault
//!   { .. }`, whose block runs only when an exception leaves the `try`.
//!   `throw x;` throws the exception in a local and a bare `throw;` in a
//!   `catch` block rethrows the one being handled. `return`, `break` and
//!   `continue` may leave a `try` or `catch` block (its `finally` runs) but
//!   not a `finally` or `fault` block:
//!
//!   ```
//!   use hao::prelude::well_known::{ExceptionMethod, SystemType};
//!   use hao::prelude::*;
//!
//!   fn main() -> hao::error::Result<()> {
//!       let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
//!       // static int Attempts(int limit)
//!       let body = hao::managed_body! {
//!           module: &mut module,
//!           import {
//!               class SystemType::Exception { ExceptionMethod::NewMessage }
//!           }
//!           params(limit: i32),
//!           result: i32,
//!           body {
//!               let attempts: i32 = 0;
//!               loop {
//!                   try {
//!                       if attempts >= limit {
//!                           break;
//!                       }
//!                       let failure: Exception = new Exception("try again");
//!                       throw failure;
//!                   } catch (Exception) |caught| {
//!                       _ = caught;
//!                   } finally {
//!                       attempts += 1;
//!                   }
//!               }
//!               return attempts;
//!           },
//!       }?;
//!       assert_eq!(body.exception_handlers.len(), 2);
//!       Ok(())
//!   }
//!   ```
//! - **result/return** — `result = <src>;` writes the return slot (`<src>` is a
//!   local, `const <expr>`, or an `[recv.]m(args)` call); `return;` branches to
//!   the single epilogue; and `return <src>;` is sugar that does both at once.
//! - **bound args** — with an optional `module: <expr>,` a `bind(T)` param/local
//!   (`T: DotnetType`; or `register(T)`, which registers `T` first if the module
//!   lacks it) resolves its .NET type against the module, so the body can
//!   read (`let x: ty = obj.Field;`) and write (`obj.Field = v;` or
//!   `obj.Field = a <op> b;`) its fields, or (also valid as the `result:` type)
//!   `new` one (`let p: bind(T) = new(<a T value>);` — the parameterless
//!   constructor of a class, an in-place `initobj` of a value type; a bound value
//!   type is declared `valuetype`). A module makes
//!   the macro expand to [`Result`](crate::error::Result)`<MethodBody>`.
//!
//! Anything not expressed by a form drops to the `raw | e | { ... }` escape
//! hatch, which hands back the [`Emitter`] for direct use.

use crate::dotnet::il::{Emitter, MemberToken, OpCode};
use crate::dotnet::signature::{PrimitiveType, TypeSig};

/// The element type of an array [`ManagedLocal`], picking the `ldelem`/`stelem`
/// opcode used to index it. [`None`](ElemKind::None) is a non-array local.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(C))]
pub enum ElemKind {
    /// Not an array local; indexing it is a bug.
    None,
    /// `sbyte` elements: `ldelem.i1` / `stelem.i1`.
    I1,
    /// `byte`/`bool` elements: `ldelem.u1` / `stelem.i1`.
    U1,
    /// `short` elements: `ldelem.i2` / `stelem.i2`.
    I2,
    /// `char`/`ushort` elements: `ldelem.u2` / `stelem.i2`.
    U2,
    /// `int`/`uint` elements: `ldelem.i4` / `stelem.i4`.
    I4,
    /// `long`/`ulong` elements: `ldelem.i8` / `stelem.i8`.
    I8,
    /// `float` elements: `ldelem.r4` / `stelem.r4`.
    R4,
    /// `double` elements: `ldelem.r8` / `stelem.r8`.
    R8,
    /// `nint`/`nuint` and pointer elements: `ldelem.i` / `stelem.i`.
    I,
    /// Reference elements (`object`, `string`, classes): `ldelem.ref` / `stelem.ref`.
    Ref,
    /// Struct, enum and generic-parameter elements: `ldelem T` / `stelem T`,
    /// with the element type taken from the local's declared type.
    Value,
}

/// The element type of `sig` if it is an sz-array.
fn sz_array_element(sig: &TypeSig) -> Option<&TypeSig> {
    match sig.unmodified() {
        TypeSig::SzArray(element) => Some(element),
        TypeSig::Primitive(_)
        | TypeSig::ValueType(_)
        | TypeSig::Class(_)
        | TypeSig::Ptr(_)
        | TypeSig::ByRef(_)
        | TypeSig::Pinned(_)
        | TypeSig::Array { .. }
        | TypeSig::GenericInst { .. }
        | TypeSig::Var(_)
        | TypeSig::MVar(_)
        | TypeSig::FnPtr(_)
        | TypeSig::Modified { .. } => None,
    }
}

/// The element kind of `sig` if it is an sz-array, else [`ElemKind::None`].
fn elem_kind(sig: &TypeSig) -> ElemKind {
    let Some(element) = sz_array_element(sig) else {
        return ElemKind::None;
    };
    match element.unmodified() {
        TypeSig::Primitive(primitive) => match primitive {
            PrimitiveType::I1 => ElemKind::I1,
            PrimitiveType::U1 | PrimitiveType::Boolean => ElemKind::U1,
            PrimitiveType::I2 => ElemKind::I2,
            PrimitiveType::U2 | PrimitiveType::Char => ElemKind::U2,
            PrimitiveType::I4 | PrimitiveType::U4 => ElemKind::I4,
            PrimitiveType::I8 | PrimitiveType::U8 => ElemKind::I8,
            PrimitiveType::R4 => ElemKind::R4,
            PrimitiveType::R8 => ElemKind::R8,
            PrimitiveType::I | PrimitiveType::U => ElemKind::I,
            PrimitiveType::String | PrimitiveType::Object => ElemKind::Ref,
            PrimitiveType::TypedByRef | PrimitiveType::Void => ElemKind::Value,
        },
        TypeSig::Ptr(_) | TypeSig::FnPtr(_) => ElemKind::I,
        TypeSig::ValueType(_) | TypeSig::Var(_) | TypeSig::MVar(_) => ElemKind::Value,
        TypeSig::GenericInst { generic, .. } if is_value_type(generic) => ElemKind::Value,
        TypeSig::Class(_)
        | TypeSig::GenericInst { .. }
        | TypeSig::SzArray(_)
        | TypeSig::Array { .. } => ElemKind::Ref,
        // Not valid array elements; `ldelem T` lets the runtime reject them.
        TypeSig::ByRef(_) | TypeSig::Pinned(_) | TypeSig::Modified { .. } => ElemKind::Value,
    }
}

/// The type token `ldelem T`/`stelem T` name for the elements of the array
/// local `index`.
fn element_token(e: &Emitter, index: u16) -> MemberToken {
    let element = e
        .local_type(index)
        .and_then(sz_array_element)
        .expect("value-element array local has an sz-array type")
        .unmodified();
    MemberToken::for_type(element)
}

/// A typed variable of a [`managed_body!`](crate::managed_body) body: a
/// declared local or one of the method's arguments. It carries the slot index
/// plus whether it holds a value type, which decides how it is loaded as a
/// call receiver.
///
/// ```
/// use hao::dotnet::il::{Emitter, ManagedLocal, OpCode};
/// use hao::dotnet::signature::TypeSig;
///
/// // `static int Next(int n) { int sum = n; return sum; }`
/// let body = Emitter::build(|e| {
///     let n = ManagedLocal::argument(e, 0, TypeSig::INT32);
///     let sum = ManagedLocal::declare(e, TypeSig::INT32);
///     n.load(e);
///     sum.store(e);
///     sum.load(e);
///     e.ret();
/// });
/// let opcodes: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
/// assert_eq!(opcodes, [OpCode::Ldarg_0, OpCode::Stloc_0, OpCode::Ldloc_0, OpCode::Ret]);
/// ```
#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ManagedLocal {
    /// The variable's slot: a local index as passed to `ldloc`/`stloc`, or an
    /// argument index as passed to `ldarg`/`starg` when
    /// [`is_argument`](Self::is_argument) is set.
    pub index: u16,
    /// Whether [`index`](Self::index) names an argument of the method rather
    /// than a local.
    pub is_argument: bool,
    /// Whether the local is a value type, so it is loaded with `ldloca` as a receiver.
    pub is_value_type: bool,
    /// The element kind if this local is an sz-array, for `ldelem`/`stelem`
    /// (see [`load_elem`](Self::load_elem)); [`ElemKind::None`] otherwise.
    pub elem: ElemKind,
}

impl ManagedLocal {
    /// Declares a local of type `sig` on `e`.
    ///
    /// A [`TypeSig::ValueType`], a primitive other than `string` and `object`
    /// (`int`, `bool`, `nint`, ...) and a generic instance of a value type
    /// (`Nullable<int>`) count as value types.
    pub fn declare(e: &mut Emitter, sig: TypeSig) -> Self {
        let is_value_type = is_value_type(&sig);
        let elem = elem_kind(&sig);
        Self {
            index: e.declare_local(sig),
            is_argument: false,
            is_value_type,
            elem,
        }
    }

    /// Binds the method argument `argument_index`, of type `sig`, to be read
    /// and written in place (`ldarg`/`starg`/`ldarga`).
    ///
    /// An array of struct, enum or generic-parameter elements is the
    /// exception: indexing one needs its element type, which is looked up
    /// from a local's declared type, so the argument is copied into a fresh
    /// local (`ldarg; stloc`) and that local is returned.
    pub fn argument(e: &mut Emitter, argument_index: u16, sig: TypeSig) -> Self {
        if elem_kind(&sig) == ElemKind::Value {
            let local = Self::declare(e, sig);
            e.ldarg(argument_index);
            local.store(e);
            return local;
        }
        Self {
            index: argument_index,
            is_argument: true,
            is_value_type: is_value_type(&sig),
            elem: elem_kind(&sig),
        }
    }

    /// Emits the `ldelem.*` for this array local's [element kind](Self::elem),
    /// consuming an array reference and an index already on the stack and
    /// leaving the element. Panics if the local is not an array.
    pub fn load_elem(&self, e: &mut Emitter) {
        let opcode = match self.elem {
            ElemKind::I1 => OpCode::Ldelem_I1,
            ElemKind::U1 => OpCode::Ldelem_U1,
            ElemKind::I2 => OpCode::Ldelem_I2,
            ElemKind::U2 => OpCode::Ldelem_U2,
            ElemKind::I4 => OpCode::Ldelem_I4,
            ElemKind::I8 => OpCode::Ldelem_I8,
            ElemKind::R4 => OpCode::Ldelem_R4,
            ElemKind::R8 => OpCode::Ldelem_R8,
            ElemKind::I => OpCode::Ldelem_I,
            ElemKind::Ref => OpCode::Ldelem_Ref,
            ElemKind::Value => {
                let element = element_token(e, self.index);
                e.ldelem(element);
                return;
            }
            ElemKind::None => panic!("load_elem on a non-array local"),
        };
        e.op(opcode);
    }

    /// Emits the `stelem.*` for this array local's [element kind](Self::elem),
    /// consuming an array reference, an index and a value already on the stack.
    /// Panics if the local is not an array.
    pub fn store_elem(&self, e: &mut Emitter) {
        let opcode = match self.elem {
            ElemKind::I1 | ElemKind::U1 => OpCode::Stelem_I1,
            ElemKind::I2 | ElemKind::U2 => OpCode::Stelem_I2,
            ElemKind::I4 => OpCode::Stelem_I4,
            ElemKind::I8 => OpCode::Stelem_I8,
            ElemKind::R4 => OpCode::Stelem_R4,
            ElemKind::R8 => OpCode::Stelem_R8,
            ElemKind::I => OpCode::Stelem_I,
            ElemKind::Ref => OpCode::Stelem_Ref,
            ElemKind::Value => {
                let element = element_token(e, self.index);
                e.stelem(element);
                return;
            }
            ElemKind::None => panic!("store_elem on a non-array local"),
        };
        e.op(opcode);
    }

    /// Loads the variable's value (`ldloc`, or `ldarg` for an argument).
    pub fn load(&self, e: &mut Emitter) {
        if self.is_argument {
            e.ldarg(self.index);
        } else {
            e.ldloc(self.index);
        }
    }

    /// Loads the variable's address (`ldloca`, or `ldarga` for an argument),
    /// to pass it by reference.
    pub fn load_address(&self, e: &mut Emitter) {
        if self.is_argument {
            e.ldarga(self.index);
        } else {
            e.ldloca(self.index);
        }
    }

    /// Loads the variable as an instance-call receiver: its address for a
    /// value type (the receiver is passed by reference), its value otherwise.
    pub fn load_receiver(&self, e: &mut Emitter) {
        if self.is_value_type {
            self.load_address(e);
        } else {
            self.load(e);
        }
    }

    /// Stores the value on top of the stack into the variable (`stloc`, or
    /// `starg` for an argument).
    pub fn store(&self, e: &mut Emitter) {
        if self.is_argument {
            e.starg(self.index);
        } else {
            e.stloc(self.index);
        }
    }
}

/// Whether a local of type `sig` holds a value type, which is passed to an
/// instance method by address.
fn is_value_type(sig: &TypeSig) -> bool {
    match sig {
        TypeSig::Primitive(p) => !matches!(p, PrimitiveType::String | PrimitiveType::Object),
        TypeSig::ValueType(_) => true,
        TypeSig::GenericInst { generic, .. } => is_value_type(generic),
        TypeSig::Modified { ty, .. } | TypeSig::Pinned(ty) => is_value_type(ty),
        TypeSig::Class(_)
        | TypeSig::Ptr(_)
        | TypeSig::ByRef(_)
        | TypeSig::SzArray(_)
        | TypeSig::Array { .. }
        | TypeSig::Var(_)
        | TypeSig::MVar(_)
        | TypeSig::FnPtr(_) => false,
    }
}

/// How a managed method is invoked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(C))]
pub enum CallKind {
    /// `call`, no receiver.
    Static,
    /// `call`, receiver first (non-virtual instance call; `ldloca` receiver
    /// for value types).
    Instance,
    /// `callvirt`, receiver first.
    Virtual,
    /// `newobj`, no receiver (a constructor); pushes the new object.
    Ctor,
}

/// A managed method a [`managed_body!`](crate::managed_body) can call: its
/// metadata token plus how to invoke it.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct ManagedMethod {
    /// The method to call.
    pub token: MemberToken,
    /// How to call it.
    pub kind: CallKind,
}

impl ManagedMethod {
    /// A method called with `kind`.
    pub fn new(token: impl Into<MemberToken>, kind: CallKind) -> Self {
        Self {
            token: token.into(),
            kind,
        }
    }

    /// Whether calls take a receiver before the arguments.
    pub fn has_receiver(&self) -> bool {
        matches!(self.kind, CallKind::Instance | CallKind::Virtual)
    }

    /// Emits the call instruction (`call` or `callvirt`).
    pub fn emit_call(&self, e: &mut Emitter) {
        match self.kind {
            CallKind::Virtual => e.callvirt(self.token.clone()),
            CallKind::Static | CallKind::Instance => e.call(self.token.clone()),
            CallKind::Ctor => e.newobj(self.token.clone()),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::entries::well_known::{SystemCollectionsGenericType, SystemType};
    use crate::dotnet::il::{OpCode, Operand};
    use crate::dotnet::module::{ModuleKind, TargetRuntime};
    use crate::managed_body;
    use crate::Module;

    fn receiver_opcode(sig: TypeSig) -> OpCode {
        let body = Emitter::build(|e| ManagedLocal::declare(e, sig).load_receiver(e));
        body.instructions[0].opcode
    }

    #[test]
    fn value_type_receivers_load_by_address() {
        let mut module = Module::new(
            "Test",
            ModuleKind::Dll,
            TargetRuntime::NetCoreImplementation(9),
        );
        let nullable = module.corlib_type(SystemType::Nullable_1).unwrap();
        let list = module
            .corlib_type(SystemCollectionsGenericType::List_1)
            .unwrap();
        let generic = |base: TypeSig| TypeSig::GenericInst {
            generic: Box::new(base),
            args: vec![TypeSig::INT32],
        };

        assert_eq!(receiver_opcode(TypeSig::INT32), OpCode::Ldloca_S);
        assert_eq!(receiver_opcode(TypeSig::BOOL), OpCode::Ldloca_S);
        assert_eq!(receiver_opcode(TypeSig::NATIVE_INT), OpCode::Ldloca_S);
        assert_eq!(
            receiver_opcode(generic(TypeSig::value_type(nullable))),
            OpCode::Ldloca_S
        );
        assert_eq!(receiver_opcode(TypeSig::STRING), OpCode::Ldloc_0);
        assert_eq!(receiver_opcode(TypeSig::OBJECT), OpCode::Ldloc_0);
        assert_eq!(
            receiver_opcode(generic(TypeSig::class(list))),
            OpCode::Ldloc_0
        );
    }

    #[test]
    fn arithmetic_and_compound_lower_to_expected_ops() {
        // params a, b → locals 0, 1; result local → 2; c → 3; d → 4.
        let body = managed_body! {
            params(a: i32, b: i32),
            result: i32,
            body {
                let c: i32 = a + b;   // ldloc.0; ldloc.1; add; stloc.3
                c += 1;               // ldloc.3; ldc.i4.1; add; stloc.3
                let d: i32 = c ^ a;   // ldloc.3; ldloc.0; xor; stloc.4
                return;
            },
        };
        // The op stream after the generated param prologue (ldarg/stloc ×2).
        let ops: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
        // Isolate the three arithmetic ops in order.
        let arith: Vec<OpCode> = ops
            .iter()
            .copied()
            .filter(|o| matches!(o, OpCode::Add | OpCode::Xor))
            .collect();
        assert_eq!(
            arith,
            vec![OpCode::Add, OpCode::Add, OpCode::Xor],
            "two adds (binop + compound) then the xor, in source order"
        );
        // The compound `c += 1` pushes the literal 1 (ldc.i4.1 is the compact form).
        assert!(
            ops.iter().any(|o| matches!(o, OpCode::Ldc_I4_1)),
            "the literal operand is emitted"
        );
    }

    #[test]
    fn array_index_and_store_pick_element_ops() {
        // Element kind travels on the array local, so each index picks its own
        // ldelem/stelem. (Every declared local is used, or `-D warnings` trips.)
        let body = managed_body! {
            params(code: [u8], nums: [i32], objs: [object], ip: i32),
            result: i32,
            body {
                let b: i32 = code[ip];     // ldelem.u1
                let n: i32 = nums[ip];     // ldelem.i4
                let o: object = objs[ip];  // ldelem.ref
                nums[ip] = b;              // stelem.i4
                nums[ip] = n;              // stelem.i4 (uses n)
                objs[ip] = o;              // stelem.ref
                return;
            },
        };
        let ops: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
        for want in [
            OpCode::Ldelem_U1,
            OpCode::Ldelem_I4,
            OpCode::Ldelem_Ref,
            OpCode::Stelem_I4,
            OpCode::Stelem_Ref,
        ] {
            assert!(ops.contains(&want), "expected {want:?} in {ops:?}");
        }
    }

    #[test]
    fn element_ops_match_the_element_type() {
        let mut module = Module::new("Test", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let guid = module.corlib_type(SystemType::Guid).unwrap();
        let nullable = module.corlib_type(SystemType::Nullable_1).unwrap();
        let element_ops = |element: TypeSig| {
            let body = Emitter::build(|e| {
                let array = ManagedLocal::declare(e, TypeSig::sz_array(element));
                array.load_elem(e);
                array.store_elem(e);
            });
            let [load, store] = body.instructions.as_slice() else {
                panic!("one load and one store");
            };
            (load.clone(), store.clone())
        };
        let ops = |element: TypeSig| {
            let (load, store) = element_ops(element);
            (load.opcode, store.opcode)
        };

        use PrimitiveType as P;
        let signed_byte = TypeSig::Primitive(P::I1);
        assert_eq!(ops(signed_byte), (OpCode::Ldelem_I1, OpCode::Stelem_I1));
        assert_eq!(ops(TypeSig::U1), (OpCode::Ldelem_U1, OpCode::Stelem_I1));
        let short = TypeSig::Primitive(P::I2);
        assert_eq!(ops(short), (OpCode::Ldelem_I2, OpCode::Stelem_I2));
        assert_eq!(ops(TypeSig::CHAR), (OpCode::Ldelem_U2, OpCode::Stelem_I2));
        assert_eq!(
            ops(TypeSig::FLOAT32),
            (OpCode::Ldelem_R4, OpCode::Stelem_R4)
        );
        assert_eq!(
            ops(TypeSig::FLOAT64),
            (OpCode::Ldelem_R8, OpCode::Stelem_R8)
        );
        assert_eq!(
            ops(TypeSig::NATIVE_INT),
            (OpCode::Ldelem_I, OpCode::Stelem_I)
        );
        assert_eq!(
            ops(TypeSig::STRING),
            (OpCode::Ldelem_Ref, OpCode::Stelem_Ref)
        );

        // Structs carry their type token; constructed value types a TypeSpec.
        let (load, store) = element_ops(TypeSig::value_type(guid.clone()));
        assert_eq!(
            (load.opcode, store.opcode),
            (OpCode::Ldelem, OpCode::Stelem)
        );
        assert_eq!(load.operand, Operand::Token(guid.into()));
        let nullable_int = TypeSig::generic_value_type(nullable, vec![TypeSig::INT32]);
        let (load, _) = element_ops(nullable_int.clone());
        let Operand::Token(MemberToken::TypeSpec(spec)) = &load.operand else {
            panic!("expected a TypeSpec token, got {:?}", load.operand);
        };
        assert_eq!(spec.get().signature, nullable_int);
        let (load, _) = element_ops(TypeSig::MVar(0));
        assert_eq!(load.opcode, OpCode::Ldelem);
    }

    #[test]
    fn loop_and_switch_build_a_dispatch_table() {
        // The shape the VM interpreter uses: fetch an opcode from a blob and
        // dispatch on it, forever, until a handler returns.
        let body = managed_body! {
            params(code: [u8], ip: i32),
            result: i32,
            body {
                loop {
                    let op: i32 = code[ip];   // fetch
                    ip += 1;                  // advance
                    switch (op) {
                        case { result = const 10; return; }   // op == 0
                        case { result = const 20; return; }   // op == 1
                        default { return; }                   // trap
                    }
                }
            },
        };
        let ops: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
        assert!(
            ops.contains(&OpCode::Switch),
            "a switch jump table is emitted"
        );
        assert!(
            ops.contains(&OpCode::Ldelem_U1),
            "the opcode fetch reads the byte blob"
        );
        // Each of the two cases + the default jump past the rest to the shared
        // end, and the loop has a back-edge: several unconditional branches.
        assert!(
            ops.iter().filter(|o| matches!(o, OpCode::Br)).count() >= 3,
            "cases and loop back-edge branch unconditionally: {ops:?}"
        );
    }

    #[test]
    fn comparison_raw_and_result_local_forms() {
        let body = managed_body! {
            params(a: i32, b: i32),
            result: i32,
            body {
                let lt: i32 = a < b;                                     // clt
                let neg: i32 = raw |e| { a.load(e); e.op(OpCode::Neg); }; // -a
                let s: i32 = lt + neg;                                   // use both
                result = s;                                              // result local
                return;
            },
        };
        let ops: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
        assert!(ops.contains(&OpCode::Clt), "a < b lowers to clt: {ops:?}");
        assert!(
            ops.contains(&OpCode::Neg),
            "the raw block emitted neg: {ops:?}"
        );
    }

    #[test]
    fn return_value_sugar_matches_set_then_return() {
        // `return <expr>;` is just sugar for `result = <expr>; return;` — it must
        // store the slot and branch to the single epilogue, producing the same IL.
        let sugar = managed_body! {
            params(a: i32, b: i32),
            result: i32,
            body {
                let s: i32 = a + b;
                return s;
            },
        };
        let explicit = managed_body! {
            params(a: i32, b: i32),
            result: i32,
            body {
                let s: i32 = a + b;
                result = s;
                return;
            },
        };
        let sugar_ops: Vec<OpCode> = sugar.instructions.iter().map(|i| i.opcode).collect();
        let explicit_ops: Vec<OpCode> = explicit.instructions.iter().map(|i| i.opcode).collect();
        assert_eq!(
            sugar_ops, explicit_ops,
            "return <expr>; must lower to the same IL as result = <expr>; return;",
        );
    }

    #[test]
    fn while_const_let_and_relational_if_lower() {
        // sum(0..n): bare-constant `let`, relational `while`, compound assign.
        let body = managed_body! {
            params(n: i32),
            result: i32,
            body {
                let sum: i32 = 0;
                let i: i32 = 0;
                while i < n {
                    sum += i;
                    i += 1;
                }
                result = sum;
                return;
            },
        };
        let ops: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
        assert!(
            ops.contains(&OpCode::Clt),
            "while i < n lowers to clt: {ops:?}"
        );
        assert!(
            ops.contains(&OpCode::Br),
            "the loop has a back-edge branch: {ops:?}"
        );
        assert!(
            ops.iter().filter(|o| matches!(o, OpCode::Add)).count() >= 2,
            "sum += i and i += 1: {ops:?}"
        );

        // relational if.
        let body2 = managed_body! {
            params(a: i32, b: i32),
            result: i32,
            body {
                if a > b { result = a; } else { result = b; }
                return;
            },
        };
        let ops2: Vec<OpCode> = body2.instructions.iter().map(|i| i.opcode).collect();
        assert!(
            ops2.contains(&OpCode::Cgt),
            "if a > b lowers to cgt: {ops2:?}"
        );
    }
}
