use super::Module;
use crate::{dotnet::entries::*, error::HaoError};

mod foreign;
mod members;
mod references;

/// Rejoins a `(namespace, name)` pair for lookups and error messages. Cold path.
fn display_name(namespace: &str, name: &str) -> String {
    if namespace.is_empty() {
        name.to_string()
    } else {
        format!("{namespace}.{name}")
    }
}

fn not_found(what: String) -> HaoError {
    HaoError::NotFound(what)
}

impl Entry<Method> {
    /// Runs `f` on the method body. Returns `None` if the method has no body.
    ///
    /// The body is taken *out* of the method for the duration of `f`, so the
    /// method entry itself is not borrowed while the callback runs. Passes
    /// routinely resolve metadata inside `f` — for example the signature of a
    /// `call`, which may target *this* method (direct recursion) — and that
    /// resolution calls [`get`](Entry::get) on the method. Holding a
    /// [`get_mut`](Entry::get_mut) across `f` would make such a re-entrant `get`
    /// panic (or, with the `sync` feature, deadlock on the same thread). A
    /// re-entrant `edit_body` on the same method therefore observes no body
    /// (returns `None`) rather than deadlocking.
    pub fn edit_body<R>(
        &self,
        f: impl FnOnce(&mut crate::dotnet::il::MethodBody) -> R,
    ) -> Option<R> {
        let mut body = self.get_mut().body.take()?;
        let r = f(&mut body);
        self.get_mut().body = Some(body);
        Some(r)
    }
}
#[cfg(test)]
mod tests {
    use crate::dotnet::entries::Entry;

    use crate::prelude::*;

    /// `edit_body` must not keep the method borrowed while the callback runs:
    /// passes resolve metadata inside it — e.g. a `call`'s signature, which for a
    /// directly recursive method targets *this* method — and that resolution
    /// `get()`s the method. Holding the borrow across the callback made that
    /// re-entrant `get()` panic (`already mutably borrowed`) or, under `sync`,
    /// deadlock; this is the regression guard for that fix.
    #[test]
    fn edit_body_allows_a_reentrant_get_of_the_same_method() {
        let method = Entry::new(
            Method::public_static("Recurse", MethodSig::new_static(TypeSig::VOID, vec![]))
                .with_body(Emitter::build(|e| {
                    e.ret();
                })),
        );

        // Inside the edit, read the same method's own metadata — exactly what
        // resolving a self-call's signature does.
        let same = method.clone();
        let observed = method.edit_body(|body| {
            let name_len = same.get().name.len();
            body.instructions.len() + name_len
        });

        assert_eq!(observed, Some(1 + "Recurse".len()));
        // The body is put back after the callback.
        assert_eq!(
            method.get().body.as_ref().unwrap().instructions.len(),
            1,
            "edit_body must restore the body it took out"
        );
    }
}
