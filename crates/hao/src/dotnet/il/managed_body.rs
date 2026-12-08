//! The [`managed_body!`](crate::managed_body) macro: declarative method
//! bodies for linear sequences of managed `call`/`callvirt` with typed
//! locals — the reflection/interop glue shape, e.g. "resolve a type, fetch a
//! method, prepare it, take its function pointer".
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
//! - **arithmetic/bitwise** — `let c: Ty = a + b;`, `x = a ^ b;`, compound
//!   `x += b;` (operators `+ - * / % & | ^ << >>`, each operand a local or an
//!   integer literal);
//! - **arrays** — `[u8]`/`[i32]`/`[i64]`/`[object]` locals with element load
//!   `let v: Ty = arr[i];` and store `arr[i] = v;` (the right `ldelem`/`stelem`
//!   comes from the array local's [`ElemKind`]);
//! - **control flow** — `if`/`for`, an infinite `loop { .. }` (exited by
//!   `return;`), and a `switch (idx) { case { .. } .. default { .. } }` jump
//!   table.
//!
//! Anything not expressed by a form drops to the `raw | e | { ... }` escape
//! hatch, which hands back the [`Emitter`] for direct use.

use crate::dotnet::il::{Emitter, MemberToken, OpCode};
use crate::dotnet::signature::{PrimitiveType, TypeSig};

/// The element type of an array [`ManagedLocal`], picking the `ldelem`/`stelem`
/// opcode used to index it. [`None`](ElemKind::None) is a non-array local.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElemKind {
    /// Not an array local; indexing it is a bug.
    None,
    /// `byte`/`sbyte`/`bool` elements: `ldelem.u1` / `stelem.i1`.
    U1,
    /// `int`/`uint` elements: `ldelem.i4` / `stelem.i4`.
    I4,
    /// `long`/`ulong` elements: `ldelem.i8` / `stelem.i8`.
    I8,
    /// Reference elements (`object`, `string`, classes): `ldelem.ref` / `stelem.ref`.
    Ref,
}

/// The element kind of `sig` if it is an sz-array, else [`ElemKind::None`].
fn elem_kind(sig: &TypeSig) -> ElemKind {
    let TypeSig::SzArray(inner) = sig else {
        return ElemKind::None;
    };
    match inner.as_ref() {
        TypeSig::Primitive(PrimitiveType::U1 | PrimitiveType::I1 | PrimitiveType::Boolean) => {
            ElemKind::U1
        }
        TypeSig::Primitive(PrimitiveType::I4 | PrimitiveType::U4) => ElemKind::I4,
        TypeSig::Primitive(PrimitiveType::I8 | PrimitiveType::U8) => ElemKind::I8,
        // object, string, classes, generic instances, nested arrays, ...
        _ => ElemKind::Ref,
    }
}

/// A typed IL local declared by [`managed_body!`](crate::managed_body):
/// its slot index plus whether it holds a value type, which decides how it
/// is loaded as a call receiver.
#[derive(Debug, Clone, Copy)]
pub struct ManagedLocal {
    /// The local's slot, as passed to `ldloc`/`stloc`.
    pub index: u16,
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
            is_value_type,
            elem,
        }
    }

    /// Emits the `ldelem.*` for this array local's [element kind](Self::elem),
    /// consuming an array reference and an index already on the stack and
    /// leaving the element. Panics if the local is not an array.
    pub fn load_elem(&self, e: &mut Emitter) {
        e.op(match self.elem {
            ElemKind::U1 => OpCode::Ldelem_U1,
            ElemKind::I4 => OpCode::Ldelem_I4,
            ElemKind::I8 => OpCode::Ldelem_I8,
            ElemKind::Ref => OpCode::Ldelem_Ref,
            ElemKind::None => panic!("load_elem on a non-array local"),
        });
    }

    /// Emits the `stelem.*` for this array local's [element kind](Self::elem),
    /// consuming an array reference, an index and a value already on the stack.
    /// Panics if the local is not an array.
    pub fn store_elem(&self, e: &mut Emitter) {
        e.op(match self.elem {
            ElemKind::U1 => OpCode::Stelem_I1,
            ElemKind::I4 => OpCode::Stelem_I4,
            ElemKind::I8 => OpCode::Stelem_I8,
            ElemKind::Ref => OpCode::Stelem_Ref,
            ElemKind::None => panic!("store_elem on a non-array local"),
        });
    }

    /// Loads the local's value (`ldloc`).
    pub fn load(&self, e: &mut Emitter) {
        e.ldloc(self.index);
    }

    /// Loads the local as an instance-call receiver: `ldloca` for a value
    /// type (the receiver is passed by reference), `ldloc` otherwise.
    pub fn load_receiver(&self, e: &mut Emitter) {
        if self.is_value_type {
            e.ldloca(self.index);
        } else {
            e.ldloc(self.index);
        }
    }

    /// Stores the value on top of the stack into the local (`stloc`).
    pub fn store(&self, e: &mut Emitter) {
        e.stloc(self.index);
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
        _ => false,
    }
}

/// How a managed method is invoked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// Emits a [`MethodBody`](crate::dotnet::il::MethodBody) of straight-line
/// managed calls — see the [module docs](mod@crate::dotnet::il::managed_body).
///
/// # Grammar
///
/// ```text
/// managed_body! {
///     exception: <expr: TypeDefOrRef>,                  // catch type
///     types {                                           // named local types
///         Name: class(<expr: TypeDefOrRef>),
///         Name: valuetype(<expr: TypeDefOrRef>),
///         Name: array(Earlier),         // sz-array of a previously declared name
///     },
///     methods {                                         // named methods
///         name: static <expr: impl Into<MemberToken>>,  // call, no receiver
///         name: instance <expr>,                        // call, receiver first
///         name: virtual <expr>,                         // callvirt, receiver first
///     },
///     params(name: i64 | i32 | nint, ...),              // args -> typed locals
///     result: i32 | i64 | nint = <int literal>,         // or `result: ()`
///     body {
///         let x: Ty = m(a, b);      // Ty: a `types` name, or a primitive
///         let x: Ty = recv.m(a);    //   (string/object/i64/i32/nint/f64/bool)
///         let x: Ty = str <expr>;   // ldstr init (string literal or expr)
///         let n: i32 = len(arr);    // array length (ldlen + conv.i4)
///         m(a); | recv.m(a);        // void call
///         _ = m(a);                 // call, discard result
///         x = [recv.]m(a);          // assign an existing local
///         result = [recv.]m(a);     // call -> conv to result type -> store
///         result = const <expr>;    // set the result to an emit-time i32
///         for x: Ty in arr { ... }  // index loop over an array local
///         if <cond> { ... }         // structured if; optional else { ... }
///         return;                   // early exit to the function epilogue
///         raw |e| { ... }           // &mut Emitter; add `, r` for the result
///         raw |e, r| { ... }        //   local as a ManagedLocal
///     },
///     // <cond> ::= local            (truthy: non-null / non-zero)
///     //          | [recv.]m(a, b)   (call result, truthy)
///     //          | a == b           (i32 equality)
///     catch |e| { ... },            // optional; default handler is `pop`.
///     catch |e, r| { ... },         //   The exception object is on the stack.
/// }
/// ```
///
/// Argument positions take a local/param name, `const <expr>` (an emit-time
/// `i32`, loaded with `ldc_i4`), or `str <expr>` (`ldstr` of a string literal
/// or any `impl Into<String>` expression).  A non-`()` result
/// requires a default literal; it is returned when the body throws.
/// `len`, `str`, `const`, `for`, `if`, `return` and `raw` are reserved words
/// in the body DSL.  Anything the statement forms cannot express — further
/// loop shapes, arithmetic — belongs in `raw` or directly on `Emitter`.
///
/// # Example
///
/// ```
/// use hao::dotnet::entries::well_known::{
///     ExceptionMethod, MarshalMethod, SystemType, WellKnownMethod,
/// };
/// use hao::dotnet::module::{ModuleKind, TargetRuntime};
/// use hao::Module;
///
/// let mut module = Module::new(
///     "Example",
///     ModuleKind::Dll,
///     TargetRuntime::NetCoreImplementation(9),
/// );
/// let exception = module.corlib_type(SystemType::Exception).unwrap();
/// let to_string = module
///     .import_well_known_method(WellKnownMethod::Marshal(MarshalMethod::PtrToStringAuto))
///     .unwrap();
/// let hresult = module
///     .import_well_known_method(WellKnownMethod::Exception(ExceptionMethod::GetHResult))
///     .unwrap();
///
/// // int StringLength(IntPtr text) — returns the HResult on failure.
/// let body = hao::managed_body! {
///     exception: exception.clone(),
///     methods {
///         to_string: static &to_string,
///         hresult: virtual &hresult,
///     },
///     params(text: nint),
///     result: i32 = 0,
///     body {
///         let s: string = to_string(text);
///         raw |e, r| {
///             e.ldloc(s.index);
///             // ... use the string ...
///             let _ = r;
///         }
///     },
///     catch |e, r| {
///         hresult.emit_call(e);   // the exception object is the receiver
///         r.store(e);
///     },
/// };
/// assert!(!body.instructions.is_empty());
/// ```
#[macro_export]
macro_rules! managed_body {
    // ── public entry ─────────────────────────────────────────────────
    (
        exception: $exc:expr,
        $( types { $($tname:ident : $tkind:ident ( $texpr:expr )),+ $(,)? }, )?
        $( methods { $($mname:ident : $mkind:tt $mexpr:expr),+ $(,)? }, )?
        $( params( $($pname:ident : $pkind:tt),+ $(,)? ), )?
        result: $rty:tt $( = $rdefault:literal )?,
        body { $($stmts:tt)* }
        $( , catch | $ce:ident $(, $cr:ident)? | $cbody:block )?
        $(,)?
    ) => {
        $crate::managed_body!(@build ($exc),
            types( $($( $tname : $tkind ( $texpr ), )+)? ),
            methods( $($( $mname : $mkind $mexpr, )+)? ),
            params( $($( $pname : $pkind, )+)? ),
            result( $rty $( = $rdefault )? ),
            body( $($stmts)* ),
            catch( $( | $ce $(, $cr)? | $cbody )? )
        )
    };

    // ── public entry, no exception handler (no try/catch) ───────────
    (
        $( types { $($tname:ident : $tkind:ident ( $texpr:expr )),+ $(,)? }, )?
        $( methods { $($mname:ident : $mkind:tt $mexpr:expr),+ $(,)? }, )?
        $( params( $($pname:ident : $pkind:tt),+ $(,)? ), )?
        result: $rty:tt $( = $rdefault:literal )?,
        body { $($stmts:tt)* }
        $(,)?
    ) => {
        $crate::managed_body!(@build_plain
            types( $($( $tname : $tkind ( $texpr ), )+)? ),
            methods( $($( $mname : $mkind $mexpr, )+)? ),
            params( $($( $pname : $pkind, )+)? ),
            result( $rty $( = $rdefault )? ),
            body( $($stmts)* )
        )
    };

    // ── entry used by `dotnet_class!`: params come from the declaration ──
    (@from_class params( $($pname:ident : $pkind:tt),* $(,)? ),
        exception: $exc:expr,
        $( types { $($tname:ident : $tkind:ident ( $texpr:expr )),+ $(,)? }, )?
        $( methods { $($mname:ident : $mkind:tt $mexpr:expr),+ $(,)? }, )?
        result: $rty:tt $( = $rdefault:literal )?,
        body { $($stmts:tt)* }
        $( , catch | $ce:ident $(, $cr:ident)? | $cbody:block )?
        $(,)?
    ) => {
        $crate::managed_body!(@build ($exc),
            types( $($( $tname : $tkind ( $texpr ), )+)? ),
            methods( $($( $mname : $mkind $mexpr, )+)? ),
            params( $( $pname : $pkind, )* ),
            result( $rty $( = $rdefault )? ),
            body( $($stmts)* ),
            catch( $( | $ce $(, $cr)? | $cbody )? )
        )
    };

    // @from_class, no exception handler.
    (@from_class params( $($pname:ident : $pkind:tt),* $(,)? ),
        $( types { $($tname:ident : $tkind:ident ( $texpr:expr )),+ $(,)? }, )?
        $( methods { $($mname:ident : $mkind:tt $mexpr:expr),+ $(,)? }, )?
        result: $rty:tt $( = $rdefault:literal )?,
        body { $($stmts:tt)* }
        $(,)?
    ) => {
        $crate::managed_body!(@build_plain
            types( $($( $tname : $tkind ( $texpr ), )+)? ),
            methods( $($( $mname : $mkind $mexpr, )+)? ),
            params( $( $pname : $pkind, )* ),
            result( $rty $( = $rdefault )? ),
            body( $($stmts)* )
        )
    };

    // ── the single expansion ─────────────────────────────────────────
    (@build ($exc:expr),
        types( $($tname:ident : $tkind:ident ( $texpr:expr ),)* ),
        methods( $($mname:ident : $mkind:tt $mexpr:expr,)* ),
        params( $($pname:ident : $pkind:tt,)* ),
        result( $rty:tt $( = $rdefault:literal )? ),
        body( $($stmts:tt)* ),
        catch( $( | $ce:ident $(, $cr:ident)? | $cbody:block )? )
    ) => {{
        let __exc = $exc;
        $(
            #[allow(non_snake_case)]
            let $tname: $crate::dotnet::signature::TypeSig =
                $crate::managed_body!(@type_sig $tkind, $texpr);
        )*
        $(
            #[allow(non_snake_case)]
            let $mname: $crate::dotnet::il::ManagedMethod =
                $crate::dotnet::il::ManagedMethod::new(
                    $mexpr,
                    $crate::managed_body!(@call_kind $mkind),
                );
        )*
        $crate::dotnet::il::Emitter::build(|__e| {
            // Parameters → typed locals, by position.
            $crate::managed_body!(@params __e, 0u16, $($pname : $pkind,)*);
            // Result local + default, unless the body is void.
            $crate::managed_body!(@result_decl __e, __result, $rty $( = $rdefault )?);
            let __done = __e.label();
            __e.try_catch(
                __exc,
                |__e| {
                    $crate::managed_body!(@stmts __e, __result, $rty, __done,
                        ($crate::dotnet::il::OpCode::Leave), $($stmts)*);
                },
                |__e| {
                    $crate::managed_body!(@catch __e, __result,
                        $( | $ce $(, $cr)? | $cbody )?);
                },
            );
            __e.mark(__done);
            $crate::managed_body!(@result_ret __e, __result, $rty);
        })
    }};

    // ── expansion with no exception handler (no try/catch) ──────────
    (@build_plain
        types( $($tname:ident : $tkind:ident ( $texpr:expr ),)* ),
        methods( $($mname:ident : $mkind:tt $mexpr:expr,)* ),
        params( $($pname:ident : $pkind:tt,)* ),
        result( $rty:tt $( = $rdefault:literal )? ),
        body( $($stmts:tt)* )
    ) => {{
        $(
            #[allow(non_snake_case)]
            let $tname: $crate::dotnet::signature::TypeSig =
                $crate::managed_body!(@type_sig $tkind, $texpr);
        )*
        $(
            #[allow(non_snake_case)]
            let $mname: $crate::dotnet::il::ManagedMethod =
                $crate::dotnet::il::ManagedMethod::new(
                    $mexpr,
                    $crate::managed_body!(@call_kind $mkind),
                );
        )*
        $crate::dotnet::il::Emitter::build(|__e| {
            $crate::managed_body!(@params __e, 0u16, $($pname : $pkind,)*);
            $crate::managed_body!(@result_decl __e, __result, $rty $( = $rdefault )?);
            let __done = __e.label();
            // No try region: `return;` is an ordinary `br` to the epilogue.
            $crate::managed_body!(@stmts __e, __result, $rty, __done,
                ($crate::dotnet::il::OpCode::Br), $($stmts)*);
            __e.mark(__done);
            $crate::managed_body!(@result_ret __e, __result, $rty);
        })
    }};

    // ── sections ─────────────────────────────────────────────────────
    (@type_sig class, $e:expr) => { $crate::dotnet::signature::TypeSig::class($e) };
    (@type_sig valuetype, $e:expr) => { $crate::dotnet::signature::TypeSig::value_type($e) };
    // array(Name) — an sz-array of a previously declared `types` name.
    (@type_sig array, $e:expr) => { $crate::dotnet::signature::TypeSig::sz_array($e.clone()) };
    (@call_kind static) => { $crate::dotnet::il::CallKind::Static };
    (@call_kind instance) => { $crate::dotnet::il::CallKind::Instance };
    (@call_kind virtual) => { $crate::dotnet::il::CallKind::Virtual };
    (@call_kind ctor) => { $crate::dotnet::il::CallKind::Ctor };

    (@params $e:ident, $idx:expr,) => {};
    (@params $e:ident, $idx:expr, $pname:ident : $pkind:tt, $($rest:tt)*) => {
        let $pname: $crate::dotnet::il::ManagedLocal = {
            let __local = $crate::dotnet::il::ManagedLocal::declare(
                $e,
                $crate::managed_body!(@local_sig $pkind),
            );
            $e.ldarg($idx);
            __local.store($e);
            __local
        };
        $crate::managed_body!(@params $e, $idx + 1u16, $($rest)*);
    };

    // ── result handling ──────────────────────────────────────────────
    (@result_decl $e:ident, $r:ident, ()) => {
        let $r: $crate::dotnet::il::ManagedLocal = $crate::dotnet::il::ManagedLocal {
            index: 0,
            is_value_type: false,
            elem: $crate::dotnet::il::ElemKind::None,
        };
        let _ = $r; // void body: no result local
    };
    (@result_decl $e:ident, $r:ident, $rty:tt = $default:literal) => {
        let $r: $crate::dotnet::il::ManagedLocal =
            $crate::dotnet::il::ManagedLocal::declare(
                $e,
                $crate::managed_body!(@prim_sig $rty),
            );
        $e.ldc_i4($default);
        $crate::managed_body!(@result_conv $e, $rty);
        $r.store($e);
    };
    // No default: any return type; the local is zero/null-initialised and the
    // body assigns it (`result = ...`). Used by the no-exception form, where
    // there is no throwing path that needs a fallback value.
    (@result_decl $e:ident, $r:ident, $rty:tt) => {
        #[allow(unused_variables)]
        let $r: $crate::dotnet::il::ManagedLocal =
            $crate::dotnet::il::ManagedLocal::declare(
                $e,
                $crate::managed_body!(@local_sig $rty),
            );
    };
    (@result_ret $e:ident, $r:ident, ()) => {
        $e.ret();
    };
    (@result_ret $e:ident, $r:ident, $rty:tt) => {
        $r.load($e);
        $e.ret();
    };
    (@result_conv $e:ident, i32) => {};
    (@result_conv $e:ident, i64) => {
        $e.op($crate::dotnet::il::OpCode::Conv_I8);
    };
    (@result_conv $e:ident, nint) => {
        $e.op($crate::dotnet::il::OpCode::Conv_I);
    };
    // Any other result type (string, f64, a class, ...): the producing call
    // already yields that type, so no conversion.
    (@result_conv $e:ident, $other:tt) => {};

    (@catch $e:ident, $r:ident,) => {
        $e.pop(); // discard the exception
    };
    (@catch $e:ident, $r:ident, | $ce:ident | $cbody:block) => {
        {
            let $ce: &mut $crate::dotnet::il::Emitter = &mut *$e;
            $cbody
        }
    };
    (@catch $e:ident, $r:ident, | $ce:ident , $cr:ident | $cbody:block) => {
        {
            let $cr: $crate::dotnet::il::ManagedLocal = $r;
            let $ce: &mut $crate::dotnet::il::Emitter = &mut *$e;
            $cbody
        }
    };

    // ── body statements (muncher; arm order matters) ─────────────────
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,) => {};
    // let x: Ty = str "lit";
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        let $dst:ident : $ty:tt = str $s:expr ; $($rest:tt)*
    ) => {
        let $dst: $crate::dotnet::il::ManagedLocal =
            $crate::dotnet::il::ManagedLocal::declare(
                $e,
                $crate::managed_body!(@local_sig $ty),
            );
        $e.ldstr($s);
        $dst.store($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    // let n: i32 = len(arr);
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        let $dst:ident : i32 = len ( $arr:ident ) ; $($rest:tt)*
    ) => {
        let $dst: $crate::dotnet::il::ManagedLocal =
            $crate::dotnet::il::ManagedLocal::declare(
                $e,
                $crate::dotnet::signature::TypeSig::INT32,
            );
        $arr.load($e);
        $e.op($crate::dotnet::il::OpCode::Ldlen)
            .op($crate::dotnet::il::OpCode::Conv_I4);
        $dst.store($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        let $dst:ident : $ty:tt = $recv:ident . $m:ident ( $($args:tt)* ) ; $($rest:tt)*
    ) => {
        let $dst: $crate::dotnet::il::ManagedLocal =
            $crate::dotnet::il::ManagedLocal::declare(
                $e,
                $crate::managed_body!(@local_sig $ty),
            );
        $recv.load_receiver($e);
        $crate::managed_body!(@args $e, $($args)*);
        $m.emit_call($e);
        $dst.store($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        let $dst:ident : $ty:tt = $m:ident ( $($args:tt)* ) ; $($rest:tt)*
    ) => {
        let $dst: $crate::dotnet::il::ManagedLocal =
            $crate::dotnet::il::ManagedLocal::declare(
                $e,
                $crate::managed_body!(@local_sig $ty),
            );
        $crate::managed_body!(@args $e, $($args)*);
        $m.emit_call($e);
        $dst.store($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    // let dst: Ty = raw | e | { ... };  — initialize from a raw block that
    // leaves exactly one value on the stack (for ops with no dedicated form).
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        let $dst:ident : $ty:tt = raw | $re:ident | $body:block ; $($rest:tt)*
    ) => {
        let $dst: $crate::dotnet::il::ManagedLocal =
            $crate::dotnet::il::ManagedLocal::declare(
                $e,
                $crate::managed_body!(@local_sig $ty),
            );
        {
            let $re: &mut $crate::dotnet::il::Emitter = &mut *$e;
            $body
        }
        $dst.store($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    // result = <local>;  — set the method result to a local's value.
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        result = $src:ident ; $($rest:tt)*
    ) => {
        $src.load($e);
        $crate::managed_body!(@result_conv $e, $rty);
        $r.store($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    // result = const <expr>;
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        result = const $c:expr ; $($rest:tt)*
    ) => {
        $e.ldc_i4($c);
        $crate::managed_body!(@result_conv $e, $rty);
        $r.store($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        result = $recv:ident . $m:ident ( $($args:tt)* ) ; $($rest:tt)*
    ) => {
        $recv.load_receiver($e);
        $crate::managed_body!(@args $e, $($args)*);
        $m.emit_call($e);
        $crate::managed_body!(@result_conv $e, $rty);
        $r.store($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        result = $m:ident ( $($args:tt)* ) ; $($rest:tt)*
    ) => {
        $crate::managed_body!(@args $e, $($args)*);
        $m.emit_call($e);
        $crate::managed_body!(@result_conv $e, $rty);
        $r.store($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        _ = $recv:ident . $m:ident ( $($args:tt)* ) ; $($rest:tt)*
    ) => {
        $recv.load_receiver($e);
        $crate::managed_body!(@args $e, $($args)*);
        $m.emit_call($e);
        $e.pop();
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        _ = $m:ident ( $($args:tt)* ) ; $($rest:tt)*
    ) => {
        $crate::managed_body!(@args $e, $($args)*);
        $m.emit_call($e);
        $e.pop();
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    // return; — leave the try region for the function epilogue.
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        return ; $($rest:tt)*
    ) => {
        $e.branch($lv, $d);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    // for x: Ty in arr { ... }
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        for $x:ident : $ty:tt in $arr:ident { $($body:tt)* } $($rest:tt)*
    ) => {
        let __idx = $crate::dotnet::il::ManagedLocal::declare(
            $e,
            $crate::dotnet::signature::TypeSig::INT32,
        );
        $e.ldc_i4(0);
        __idx.store($e);
        let $x: $crate::dotnet::il::ManagedLocal =
            $crate::dotnet::il::ManagedLocal::declare(
                $e,
                $crate::managed_body!(@local_sig $ty),
            );
        $e.while_loop(
            |__e| {
                __idx.load(__e);
                $arr.load(__e);
                __e.op($crate::dotnet::il::OpCode::Ldlen)
                    .op($crate::dotnet::il::OpCode::Conv_I4)
                    .op($crate::dotnet::il::OpCode::Clt);
            },
            |__e| {
                $arr.load(__e);
                __idx.load(__e);
                __e.op($crate::dotnet::il::OpCode::Ldelem_Ref);
                $x.store(__e);
                $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($body)*);
                __idx.load(__e);
                __e.ldc_i4(1).op($crate::dotnet::il::OpCode::Add);
                __idx.store(__e);
            },
        );
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    // loop { body }  — infinite loop; exit via `return;` or a branch inside.
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        loop { $($body:tt)* } $($rest:tt)*
    ) => {
        $e.while_loop(
            |__e| {
                __e.ldc_i4(1);
            },
            |__e| {
                $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($body)*);
            },
        );
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    // while <cond> { body }  — loop while the condition holds: relational
    // (`a < b` / `a > b` / `a == b`) or truthy (`while flag`).
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        while $a:ident < $b:ident { $($body:tt)* } $($rest:tt)*
    ) => {
        $crate::managed_body!(@while_cmp $e, $r, $rty, $d, $lv,
            $a, $b, Clt, ($($body)*), ($($rest)*));
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        while $a:ident > $b:ident { $($body:tt)* } $($rest:tt)*
    ) => {
        $crate::managed_body!(@while_cmp $e, $r, $rty, $d, $lv,
            $a, $b, Cgt, ($($body)*), ($($rest)*));
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        while $a:ident == $b:ident { $($body:tt)* } $($rest:tt)*
    ) => {
        $crate::managed_body!(@while_cmp $e, $r, $rty, $d, $lv,
            $a, $b, Ceq, ($($body)*), ($($rest)*));
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        while $x:ident { $($body:tt)* } $($rest:tt)*
    ) => {
        $e.while_loop(
            |__e| {
                $x.load(__e);
            },
            |__e| {
                $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($body)*);
            },
        );
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    // Shared lowering for a relational `while`: loop while `a <op> b`.
    (@while_cmp $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        $a:ident, $b:ident, $op:ident, ($($body:tt)*), ($($rest:tt)*)
    ) => {
        $e.while_loop(
            |__e| {
                $a.load(__e);
                $b.load(__e);
                __e.op($crate::dotnet::il::OpCode::$op);
            },
            |__e| {
                $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($body)*);
            },
        );
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    // switch (idx) { case { .. } .. default { .. } }  — a jump table on `idx`
    // (a local or integer literal). Case k is taken when idx == k, in source
    // order; `default` is the out-of-range fall-through. Each arm then
    // continues after the switch.
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        switch ( $idx:tt ) {
            $( case { $($cb:tt)* } )+
            default { $($db:tt)* }
        } $($rest:tt)*
    ) => {{
        let __end = $e.label();
        // One label per case, in source order; __cases[k] is case k's entry.
        let __cases: ::std::vec::Vec<$crate::dotnet::il::EmitLabel> =
            ::std::vec![ $( $crate::managed_body!(@case_label $e, $($cb)*) ),+ ];
        $crate::managed_body!(@push $e, $idx);
        $e.switch(__cases.clone());
        // default: the switch falls through here for an out-of-range index.
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($db)*);
        $e.branch($crate::dotnet::il::OpCode::Br, __end);
        // each case body at its label, then jump past the remaining cases.
        let mut __i = 0usize;
        $(
            $e.mark(__cases[__i]);
            __i += 1;
            $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($cb)*);
            $e.branch($crate::dotnet::il::OpCode::Br, __end);
        )+
        let _ = __i;
        $e.mark(__end);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    }};
    // if <cond> { ... } [else { ... }]
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        if $a:ident == $b:ident { $($then:tt)* } else { $($else:tt)* } $($rest:tt)*
    ) => {
        $a.load($e);
        $b.load($e);
        $e.op($crate::dotnet::il::OpCode::Ceq);
        $e.if_else(
            |__e| { $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($then)*); },
            |__e| { $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($else)*); },
        );
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        if $a:ident == $b:ident { $($then:tt)* } $($rest:tt)*
    ) => {
        $a.load($e);
        $b.load($e);
        $e.op($crate::dotnet::il::OpCode::Ceq);
        $e.if_then(|__e| { $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($then)*); });
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    // Relational `if a < b` / `if a > b` (equality is handled above).
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        if $a:ident < $b:ident { $($then:tt)* } else { $($else:tt)* } $($rest:tt)*
    ) => {
        $crate::managed_body!(@if_cmp $e, $r, $rty, $d, $lv, $a, $b, Clt,
            ($($then)*), ($($else)*), ($($rest)*));
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        if $a:ident < $b:ident { $($then:tt)* } $($rest:tt)*
    ) => {
        $crate::managed_body!(@if_then_cmp $e, $r, $rty, $d, $lv, $a, $b, Clt,
            ($($then)*), ($($rest)*));
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        if $a:ident > $b:ident { $($then:tt)* } else { $($else:tt)* } $($rest:tt)*
    ) => {
        $crate::managed_body!(@if_cmp $e, $r, $rty, $d, $lv, $a, $b, Cgt,
            ($($then)*), ($($else)*), ($($rest)*));
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        if $a:ident > $b:ident { $($then:tt)* } $($rest:tt)*
    ) => {
        $crate::managed_body!(@if_then_cmp $e, $r, $rty, $d, $lv, $a, $b, Cgt,
            ($($then)*), ($($rest)*));
    };
    // Shared lowering for relational `if`/`if-else`.
    (@if_cmp $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        $a:ident, $b:ident, $op:ident, ($($then:tt)*), ($($else:tt)*), ($($rest:tt)*)
    ) => {
        $a.load($e);
        $b.load($e);
        $e.op($crate::dotnet::il::OpCode::$op);
        $e.if_else(
            |__e| { $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($then)*); },
            |__e| { $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($else)*); },
        );
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@if_then_cmp $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        $a:ident, $b:ident, $op:ident, ($($then:tt)*), ($($rest:tt)*)
    ) => {
        $a.load($e);
        $b.load($e);
        $e.op($crate::dotnet::il::OpCode::$op);
        $e.if_then(|__e| { $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($then)*); });
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        if $recv:ident . $m:ident ( $($args:tt)* ) { $($then:tt)* } else { $($else:tt)* } $($rest:tt)*
    ) => {
        $recv.load_receiver($e);
        $crate::managed_body!(@args $e, $($args)*);
        $m.emit_call($e);
        $e.if_else(
            |__e| { $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($then)*); },
            |__e| { $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($else)*); },
        );
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        if $recv:ident . $m:ident ( $($args:tt)* ) { $($then:tt)* } $($rest:tt)*
    ) => {
        $recv.load_receiver($e);
        $crate::managed_body!(@args $e, $($args)*);
        $m.emit_call($e);
        $e.if_then(|__e| { $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($then)*); });
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        if $m:ident ( $($args:tt)* ) { $($then:tt)* } else { $($else:tt)* } $($rest:tt)*
    ) => {
        $crate::managed_body!(@args $e, $($args)*);
        $m.emit_call($e);
        $e.if_else(
            |__e| { $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($then)*); },
            |__e| { $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($else)*); },
        );
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        if $m:ident ( $($args:tt)* ) { $($then:tt)* } $($rest:tt)*
    ) => {
        $crate::managed_body!(@args $e, $($args)*);
        $m.emit_call($e);
        $e.if_then(|__e| { $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($then)*); });
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        if $x:ident { $($then:tt)* } else { $($else:tt)* } $($rest:tt)*
    ) => {
        $x.load($e);
        $e.if_else(
            |__e| { $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($then)*); },
            |__e| { $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($else)*); },
        );
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        if $x:ident { $($then:tt)* } $($rest:tt)*
    ) => {
        $x.load($e);
        $e.if_then(|__e| { $crate::managed_body!(@stmts __e, $r, $rty, $d, $lv, $($then)*); });
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        raw | $re:ident | $body:block $($rest:tt)*
    ) => {
        {
            let $re: &mut $crate::dotnet::il::Emitter = &mut *$e;
            $body
        }
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        raw | $re:ident , $rr:ident | $body:block $($rest:tt)*
    ) => {
        {
            let $rr: $crate::dotnet::il::ManagedLocal = $r;
            let $re: &mut $crate::dotnet::il::Emitter = &mut *$e;
            $body
        }
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    // x = [recv.]m(...); — assign to an existing local.
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        $x:ident = $recv:ident . $m:ident ( $($args:tt)* ) ; $($rest:tt)*
    ) => {
        $recv.load_receiver($e);
        $crate::managed_body!(@args $e, $($args)*);
        $m.emit_call($e);
        $x.store($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        $x:ident = $m:ident ( $($args:tt)* ) ; $($rest:tt)*
    ) => {
        $crate::managed_body!(@args $e, $($args)*);
        $m.emit_call($e);
        $x.store($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        $recv:ident . $m:ident ( $($args:tt)* ) ; $($rest:tt)*
    ) => {
        $recv.load_receiver($e);
        $crate::managed_body!(@args $e, $($args)*);
        $m.emit_call($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        $m:ident ( $($args:tt)* ) ; $($rest:tt)*
    ) => {
        $crate::managed_body!(@args $e, $($args)*);
        $m.emit_call($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };

    // ── array element load / store (before arithmetic: `arr[i]` must not be
    //    read as a binop) ───────────────────────────────────────────────
    // let dst: Ty = arr[idx];  — element load into a new local.
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        let $dst:ident : $ty:tt = $arr:ident [ $idx:tt ] ; $($rest:tt)*
    ) => {
        let $dst: $crate::dotnet::il::ManagedLocal =
            $crate::dotnet::il::ManagedLocal::declare(
                $e,
                $crate::managed_body!(@local_sig $ty),
            );
        $arr.load($e);
        $crate::managed_body!(@push $e, $idx);
        $arr.load_elem($e);
        $dst.store($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    // x = arr[idx];  — element load into an existing local.
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        $x:ident = $arr:ident [ $idx:tt ] ; $($rest:tt)*
    ) => {
        $arr.load($e);
        $crate::managed_body!(@push $e, $idx);
        $arr.load_elem($e);
        $x.store($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    // arr[idx] = val;  — element store (val: a local or an integer literal).
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        $arr:ident [ $idx:tt ] = $val:tt ; $($rest:tt)*
    ) => {
        $arr.load($e);
        $crate::managed_body!(@push $e, $idx);
        $crate::managed_body!(@push $e, $val);
        $arr.store_elem($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };

    // let dst: Ty = <literal>;  — a constant local (e.g. `let i: i32 = 0;`).
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        let $dst:ident : $ty:tt = $v:literal ; $($rest:tt)*
    ) => {
        let $dst: $crate::dotnet::il::ManagedLocal =
            $crate::dotnet::il::ManagedLocal::declare(
                $e,
                $crate::managed_body!(@local_sig $ty),
            );
        $crate::managed_body!(@push_lit $e, $ty, $v);
        $dst.store($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };

    // ── arithmetic / bitwise (muncher; place last so the specific `let`/
    //    assign/call arms above are matched first) ─────────────────────
    // let dst: Ty = a <op> b;  — binary op into a new local.
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        let $dst:ident : $ty:tt = $a:tt $op:tt $b:tt ; $($rest:tt)*
    ) => {
        let $dst: $crate::dotnet::il::ManagedLocal =
            $crate::dotnet::il::ManagedLocal::declare(
                $e,
                $crate::managed_body!(@local_sig $ty),
            );
        $crate::managed_body!(@push $e, $a);
        $crate::managed_body!(@push $e, $b);
        $e.op($crate::managed_body!(@binop_code $op));
        $dst.store($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    // x = a <op> b;  — binary op into an existing local.
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        $x:ident = $a:tt $op:tt $b:tt ; $($rest:tt)*
    ) => {
        $crate::managed_body!(@push $e, $a);
        $crate::managed_body!(@push $e, $b);
        $e.op($crate::managed_body!(@binop_code $op));
        $x.store($e);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    // x <op>= b;  — compound assignment (x = x <op> b).
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        $x:ident += $b:tt ; $($rest:tt)*
    ) => {
        $crate::managed_body!(@compound $e, $x, $b, Add);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        $x:ident -= $b:tt ; $($rest:tt)*
    ) => {
        $crate::managed_body!(@compound $e, $x, $b, Sub);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        $x:ident *= $b:tt ; $($rest:tt)*
    ) => {
        $crate::managed_body!(@compound $e, $x, $b, Mul);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        $x:ident &= $b:tt ; $($rest:tt)*
    ) => {
        $crate::managed_body!(@compound $e, $x, $b, And);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        $x:ident |= $b:tt ; $($rest:tt)*
    ) => {
        $crate::managed_body!(@compound $e, $x, $b, Or);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };
    (@stmts $e:ident, $r:ident, $rty:tt, $d:ident, $lv:tt,
        $x:ident ^= $b:tt ; $($rest:tt)*
    ) => {
        $crate::managed_body!(@compound $e, $x, $b, Xor);
        $crate::managed_body!(@stmts $e, $r, $rty, $d, $lv, $($rest)*);
    };

    // Push one operand (a local's value, or an integer literal) onto the stack.
    (@push $e:ident, $x:ident) => { $x.load($e); };
    (@push $e:ident, $n:literal) => { $e.ldc_i4($n); };

    // Compound-assign body: x = x <op> b, for an `OpCode` ident.
    (@compound $e:ident, $x:ident, $b:tt, $op:ident) => {
        $x.load($e);
        $crate::managed_body!(@push $e, $b);
        $e.op($crate::dotnet::il::OpCode::$op);
        $x.store($e);
    };

    // Operator token → `OpCode`.
    // Push an integer literal of the local's type (`let x: Ty = N`).
    (@push_lit $e:ident, i32, $v:literal) => { $e.ldc_i4($v); };
    (@push_lit $e:ident, i64, $v:literal) => { $e.ldc_i8($v); };

    (@binop_code +) => { $crate::dotnet::il::OpCode::Add };
    (@binop_code -) => { $crate::dotnet::il::OpCode::Sub };
    (@binop_code *) => { $crate::dotnet::il::OpCode::Mul };
    (@binop_code /) => { $crate::dotnet::il::OpCode::Div };
    (@binop_code %) => { $crate::dotnet::il::OpCode::Rem };
    (@binop_code &) => { $crate::dotnet::il::OpCode::And };
    (@binop_code |) => { $crate::dotnet::il::OpCode::Or };
    (@binop_code ^) => { $crate::dotnet::il::OpCode::Xor };
    (@binop_code <<) => { $crate::dotnet::il::OpCode::Shl };
    (@binop_code >>) => { $crate::dotnet::il::OpCode::Shr };
    // Comparisons push 0/1 (signed / ordered).
    (@binop_code ==) => { $crate::dotnet::il::OpCode::Ceq };
    (@binop_code <) => { $crate::dotnet::il::OpCode::Clt };
    (@binop_code >) => { $crate::dotnet::il::OpCode::Cgt };

    // One fresh label per `switch` case; the body tokens only drive the count.
    (@case_label $e:ident, $($cb:tt)*) => { $e.label() };

    // ── call arguments: locals, `const <i32 expr>`, or `str "lit"` ───
    (@args $e:ident,) => {};
    (@args $e:ident, str $s:expr) => {
        $e.ldstr($s);
    };
    (@args $e:ident, str $s:expr, $($rest:tt)*) => {
        $e.ldstr($s);
        $crate::managed_body!(@args $e, $($rest)*);
    };
    (@args $e:ident, const $c:expr) => {
        $e.ldc_i4($c);
    };
    (@args $e:ident, const $c:expr, $($rest:tt)*) => {
        $e.ldc_i4($c);
        $crate::managed_body!(@args $e, $($rest)*);
    };
    (@args $e:ident, $a:ident) => {
        $a.load($e);
    };
    (@args $e:ident, $a:ident, $($rest:tt)*) => {
        $a.load($e);
        $crate::managed_body!(@args $e, $($rest)*);
    };

    // ── primitive type tokens ────────────────────────────────────────
    (@prim_sig i32) => { $crate::dotnet::signature::TypeSig::INT32 };
    (@prim_sig i64) => { $crate::dotnet::signature::TypeSig::INT64 };
    (@prim_sig nint) => { $crate::dotnet::signature::TypeSig::NATIVE_INT };
    // Local types: primitives first, then any `types`-declared name.
    (@local_sig string) => { $crate::dotnet::signature::TypeSig::STRING };
    (@local_sig object) => { $crate::dotnet::signature::TypeSig::OBJECT };
    (@local_sig i32) => { $crate::dotnet::signature::TypeSig::INT32 };
    (@local_sig i64) => { $crate::dotnet::signature::TypeSig::INT64 };
    (@local_sig u8) => {
        $crate::dotnet::signature::TypeSig::Primitive($crate::dotnet::signature::PrimitiveType::U1)
    };
    (@local_sig nint) => { $crate::dotnet::signature::TypeSig::NATIVE_INT };
    // An sz-array of the element type: `[u8]`, `[i32]`, `[object]`, ...
    (@local_sig [ $elem:tt ]) => {
        $crate::dotnet::signature::TypeSig::sz_array($crate::managed_body!(@local_sig $elem))
    };
    (@local_sig f32) => { $crate::dotnet::signature::TypeSig::Primitive($crate::dotnet::signature::PrimitiveType::R4) };
    (@local_sig f64) => { $crate::dotnet::signature::TypeSig::FLOAT64 };
    (@local_sig bool) => { $crate::dotnet::signature::TypeSig::BOOL };
    (@local_sig { $e:expr }) => { $e };
    (@local_sig $t:ident) => { $t.clone() };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::entries::well_known::{SystemCollectionsGenericType, SystemType};
    use crate::dotnet::il::OpCode;
    use crate::dotnet::module::{ModuleKind, TargetRuntime};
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
