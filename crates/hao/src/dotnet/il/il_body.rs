//! The [`il_body!`](crate::il_body) macro: author an IL [`MethodBody`] in a small
//! imperative DSL that lowers to [`Emitter`] calls — arithmetic, locals,
//! control flow — for code that is too branchy/arithmetic-heavy for
//! [`managed_body!`](crate::managed_body)'s straight-line call DSL (e.g. a
//! bytecode interpreter's dispatch loop).
//!
//! Each `let`/local becomes a real Rust variable holding its IL local slot, so
//! the macro needs no symbol table of its own; value expressions lower through an
//! internal `@emit` muncher to the exact `Emitter` ops they denote.
//!
//! This is the general IL-authoring layer; stack-machine-specific helpers
//! (operand stack, opcode dispatch) live with the obfuscator that needs them.
//!
//! # Grammar (growing)
//!
//! ```text
//! il_body! { |e|                       // e: &mut Emitter, usable in `raw`
//!     locals { name: Ty, ... }         // declare IL locals (Rust vars = slots)
//!     let name: Ty = <vexpr>;          // declare a local and assign
//!     name = <vexpr>;                  // assign an existing local
//!     name += <vexpr>;                 // compound assign (+= -= *= ^= &= |=)
//!     return <vexpr>;  |  return;      // ret (with/without a value)
//!     loop { ... }                     // infinite loop (exit via return)
//!     raw { e.op(...); }               // raw Emitter escape
//! }
//! // <vexpr> ::= <int literal> | name | name <op> name     (op: + - * ^ & |)
//! // Ty      ::= i32 | i64
//! ```
//! More forms (array/field access, `switch`, `if`) land in later slices.

/// Author an IL [`MethodBody`](crate::dotnet::il::MethodBody) in an imperative
/// DSL — see the [module docs](mod@crate::dotnet::il::il_body).
#[macro_export]
macro_rules! il_body {
    ( | $e:ident | $($stmts:tt)* ) => {{
        let mut __emitter = $crate::dotnet::il::Emitter::new();
        {
            let $e: &mut $crate::dotnet::il::Emitter = &mut __emitter;
            $crate::il_body!(@stmts $e | $($stmts)*);
        }
        __emitter.finish()
    }};

    // ── statement muncher ────────────────────────────────────────────
    // Block statements (no trailing `;`) are matched first; everything else is a
    // `;`-terminated statement, collected token-by-token by `@acc` (so a value
    // expression's tokens never race the terminating `;`).
    (@stmts $e:ident | ) => {};

    // locals { a: i32, b: i64, ... }  — declare each as a Rust slot variable.
    (@stmts $e:ident | locals { $($ln:ident : $lty:tt),* $(,)? } $($rest:tt)* ) => {
        $( let $ln: u16 = $e.declare_local($crate::il_body!(@ty $lty)); )*
        $crate::il_body!(@stmts $e | $($rest)*);
    };

    // loop { ... }  — infinite loop (condition always true); exit via return.
    (@stmts $e:ident | loop { $($body:tt)* } $($rest:tt)* ) => {
        $e.while_loop(
            |$e| { $e.ldc_i4(1); },
            |$e| { $crate::il_body!(@stmts $e | $($body)*); },
        );
        $crate::il_body!(@stmts $e | $($rest)*);
    };

    // raw { ...uses $e... }
    (@stmts $e:ident | raw { $($raw:tt)* } $($rest:tt)* ) => {
        { $($raw)* }
        $crate::il_body!(@stmts $e | $($rest)*);
    };

    // a `;`-terminated statement: shift its tokens into `@acc` until the `;`.
    (@stmts $e:ident | $head:tt $($rest:tt)* ) => {
        $crate::il_body!(@acc $e [$head] $($rest)*);
    };

    // ── accumulator: collect up to the `;`, then dispatch + continue ──
    (@acc $e:ident [$($s:tt)*] ; $($rest:tt)* ) => {
        $crate::il_body!(@stmt $e $($s)*);
        $crate::il_body!(@stmts $e | $($rest)*);
    };
    (@acc $e:ident [$($s:tt)*] $head:tt $($rest:tt)* ) => {
        $crate::il_body!(@acc $e [$($s)* $head] $($rest)*);
    };

    // ── `;`-free statement dispatch (value exprs are terminal here) ───
    (@stmt $e:ident let $n:ident : $ty:tt = $($v:tt)+ ) => {
        let $n: u16 = $e.declare_local($crate::il_body!(@ty $ty));
        $crate::il_body!(@emit $e | $($v)+);
        $e.stloc($n);
    };
    (@stmt $e:ident return ) => { $e.ret(); };
    (@stmt $e:ident return $($v:tt)+ ) => {
        $crate::il_body!(@emit $e | $($v)+);
        $e.ret();
    };
    (@stmt $e:ident $n:ident += $($v:tt)+ ) => { $crate::il_body!(@compound $e $n [Add] $($v)+); };
    (@stmt $e:ident $n:ident -= $($v:tt)+ ) => { $crate::il_body!(@compound $e $n [Sub] $($v)+); };
    (@stmt $e:ident $n:ident *= $($v:tt)+ ) => { $crate::il_body!(@compound $e $n [Mul] $($v)+); };
    (@stmt $e:ident $n:ident ^= $($v:tt)+ ) => { $crate::il_body!(@compound $e $n [Xor] $($v)+); };
    (@stmt $e:ident $n:ident = $($v:tt)+ ) => {
        $crate::il_body!(@emit $e | $($v)+);
        $e.stloc($n);
    };

    // ── compound-assign helper: name = name <op> <vexpr> ─────────────
    (@compound $e:ident $n:ident [$op:ident] $($v:tt)+ ) => {
        $e.ldloc($n);
        $crate::il_body!(@emit $e | $($v)+);
        $e.op($crate::dotnet::il::OpCode::$op);
        $e.stloc($n);
    };

    // ── value-expression muncher: leaves one value on the stack ──────
    (@emit $e:ident | $lit:literal ) => { $e.ldc_i4($lit); };
    (@emit $e:ident | $x:ident ) => { $e.ldloc($x); };
    (@emit $e:ident | $a:ident + $b:ident ) => {
        $e.ldloc($a); $e.ldloc($b); $e.op($crate::dotnet::il::OpCode::Add);
    };
    (@emit $e:ident | $a:ident - $b:ident ) => {
        $e.ldloc($a); $e.ldloc($b); $e.op($crate::dotnet::il::OpCode::Sub);
    };
    (@emit $e:ident | $a:ident * $b:ident ) => {
        $e.ldloc($a); $e.ldloc($b); $e.op($crate::dotnet::il::OpCode::Mul);
    };
    (@emit $e:ident | $a:ident ^ $b:ident ) => {
        $e.ldloc($a); $e.ldloc($b); $e.op($crate::dotnet::il::OpCode::Xor);
    };
    (@emit $e:ident | $a:ident & $b:ident ) => {
        $e.ldloc($a); $e.ldloc($b); $e.op($crate::dotnet::il::OpCode::And);
    };
    (@emit $e:ident | $a:ident | $b:ident ) => {
        $e.ldloc($a); $e.ldloc($b); $e.op($crate::dotnet::il::OpCode::Or);
    };

    // ── local-type mapper ────────────────────────────────────────────
    (@ty i32) => { $crate::dotnet::signature::TypeSig::INT32 };
    (@ty i64) => { $crate::dotnet::signature::TypeSig::INT64 };
}

#[cfg(test)]
mod tests {
    use crate::dotnet::il::OpCode;

    #[test]
    fn emits_arithmetic_and_locals() {
        // int: c = a + b; c += c; return c;   (a, b start zero-initialised)
        let body = crate::il_body! { |e|
            locals { a: i32, b: i32 }
            let c: i32 = a + b;
            c += c;
            return c;
        };
        let ops: Vec<OpCode> = body.instructions.iter().map(|i| i.opcode).collect();
        // a,b are locals 0,1; c is local 2.
        assert!(ops.contains(&OpCode::Add));
        assert_eq!(ops.last(), Some(&OpCode::Ret));
        assert_eq!(body.locals.len(), 3);
    }

    #[test]
    fn raw_escape_runs() {
        let body = crate::il_body! { |e|
            raw { e.ldc_i4(7); }
            return;
        };
        assert_eq!(
            body.instructions.first().map(|i| i.opcode),
            Some(OpCode::Ldc_I4_7)
        );
    }
}
