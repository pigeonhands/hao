//! ConfuserEx constant/string decryption.
//!
//! ConfuserEx replaces every literal with a call to a decrypter — `ldc.i4 <id>;
//! call Decrypt(<id>)` — backed by a static buffer that a module initializer
//! fills (from FieldRVA, via `RuntimeHelpers.InitializeArray`, transformed by a
//! keystream). We undo it by *executing* that runtime with the
//! [interpreter](crate::engine::interp): run the initializers to populate the
//! static buffer, then replace each resolvable decrypter call with the literal
//! it computes.
//!
//! Decryption runs the decrypter — a read-only function of its arguments and the
//! shared statics — so inlining it preserves behavior. Methods that *write*
//! statics are run only as initializers (for their effect on the buffer), never
//! inlined, so no store is ever dropped.

use std::cell::{Cell, RefCell};

use hao::dotnet::il::{MemberToken, OpCode};

use crate::engine::interp::{self, StaticStore};
use crate::engine::{blocks::Blocks, inline};
use crate::prelude::*;

/// Decrypts ConfuserEx constants in `module`: populate the static buffer by
/// running the initializers, then inline every resolvable decrypter call.
/// Returns whether anything was inlined.
/// Folds decrypter/constant calls back to literals across the module, returning
/// how many calls were inlined.
pub fn decrypt(module: &Module) -> usize {
    let mut statics = StaticStore::new();
    run_initializers(module, &mut statics);

    let resolver = DecrypterResolver {
        statics: RefCell::new(statics),
        folded: Cell::new(0),
    };
    for method in module.all_methods() {
        method.edit_body(|body| {
            let mut blocks = Blocks::from_body(body);
            if inline::inline_calls(&mut blocks, &resolver) {
                *body = blocks.to_body();
            }
        });
    }
    resolver.folded.get()
}

/// Runs every interpretable static constructor (`.cctor`) once, against the
/// shared static store — this is what fills ConfuserEx's constant buffer.
fn run_initializers(module: &Module, statics: &mut StaticStore) {
    for ty in module.all_types() {
        let methods = ty.get().methods.clone();
        for method in methods {
            let method = method.get();
            if method.is_cctor() {
                if let Some(body) = method.body.as_ref() {
                    interp::eval_with_statics(body, &[], statics);
                }
            }
        }
    }
}

/// Resolves a decrypter call by running the (read-only) decrypter over the
/// populated static store.
struct DecrypterResolver {
    statics: RefCell<StaticStore>,
    folded: Cell<usize>,
}

impl inline::CallResolver for DecrypterResolver {
    fn resolve(&self, callee: &MemberToken, args: &[Value]) -> Option<Value> {
        // Resolves a generic decrypter (`Decrypt<T>`, a MethodSpec) to its
        // definition too.
        let method = interp::callee_method(callee)?;
        let method = method.get();
        let body = method.body.as_ref()?;
        // Only inline read-only decrypters: a callee that writes a static could
        // not be replaced by its return value without dropping that write.
        if !method.is_static() || writes_static(body) {
            return None;
        }
        let result = interp::eval_with_statics(body, args, &mut self.statics.borrow_mut());
        if result.is_some() {
            self.folded.set(self.folded.get() + 1);
        }
        result
    }
}

/// Whether a method body writes any static field.
fn writes_static(body: &hao::dotnet::il::MethodBody) -> bool {
    body.instructions.iter().any(|i| i.opcode == OpCode::Stsfld)
}
