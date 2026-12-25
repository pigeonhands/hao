//! Reverse of reference-proxy / call-indirection and field-proxy protection
//! (hao-obf's and any equivalent thin forwarder, delegate dispatcher or field
//! accessor).
//!
//! These shapes are restored to direct calls / field accesses:
//!
//! - **Static thin forwarders** — hao-obf's reference proxy: a generated static
//!   method whose whole body is `ldarg.0 … ldarg.(k-1); <call|callvirt> target;
//!   ret`. Every `call forwarder` is rewritten back to `<op> target`.
//! - **Instance thin forwarders** — the same shape on a *non-virtual* instance
//!   method (`ldarg.0` is `this`); callers are redirected the same way.
//! - **Delegate dispatch** — a static delegate field bound once to a static
//!   method (`ldnull; ldftn target; newobj …::.ctor; stsfld F`), invoked as
//!   `ldsfld F; <args>; callvirt Invoke`. The field load is dropped and the
//!   `Invoke` retargeted to a direct `call target`.
//! - **Field accessors** — hao-obf's field proxy: a generated static method
//!   whose whole body is one intra-module field access forwarding its arguments —
//!   `ldsfld F; ret` (get static), `ldarg.0; stsfld F; ret` (set static),
//!   `ldarg.0; ldfld F; ret` (get instance) or `ldarg.0; ldarg.1; stfld F; ret`
//!   (set instance). Every `call accessor` is rewritten back to the single field
//!   instruction; the stack shapes line up exactly.
//!
//! Each is behaviour-preserving: a method (or delegate) that does nothing but
//! forward its arguments to one call or field access is semantically equal to
//! that access, so redirecting its callers is sound — when the caller may
//! reference the target itself (a public forwarder to a private method is
//! left alone), and keeping a `callvirt` site's null check. Only non-virtual
//! forwarders are recognized, so no virtual dispatch is lost; a delegate field
//! whose address is taken (`ldsflda`) is not a constant dispatcher.
//!
//! After inlining, a recognized field proxy with no remaining token references
//! anywhere in the module is itself removed (`remove_dead_field_proxies`) —
//! unless another assembly could call it. A reference-proxy forwarder on an
//! injected type is swept with that type, but a field proxy lives on the
//! user's own type, so it must be dropped individually.
//!

mod delegates;
mod field_accessors;
pub(crate) mod forwarders;
#[cfg(test)]
mod tests;

use self::delegates::inline_delegate_dispatch;
use self::field_accessors::{field_accessor_target, remove_dead_field_proxies};
use self::forwarders::inline_thin_forwarders;
use hao::dotnet::entries::{Entry, Method};
use hao::Module;

/// Whether `method` does nothing but pass its arguments on to one call or
/// `newobj` and return what that gives.
pub(crate) fn is_thin_forwarder(method: &Entry<Method>) -> bool {
    forwarders::forwarder_target(method).is_some()
}

/// Restores all recognized proxy/indirection shapes in `module` to direct calls.
/// Returns how many call sites were redirected.
pub fn inline_forwarders(module: &mut Module) -> usize {
    // Delegate dispatch runs first: it rewrites every `ldsfld F; <args>; callvirt
    // Invoke` (a static-delegate dispatch) back to a direct `call target`,
    // *including the body of a delegate-based reference proxy* — hao-obf's
    // `Delegate` mode generates a forwarder whose body is exactly that shape.
    // Collapsing it first turns such a proxy into a plain `ldarg…; call; ret`
    // thin forwarder, which the thin-forwarder pass then inlines at its call
    // sites. Run the other order and the proxy's delegate-Invoke body is never
    // recognized as a forwarder, leaving one level of indirection behind.
    // Snapshot the field-proxy accessors *before* any inlining. A field accessor
    // is a thin field access from the start, so this set is exactly the generated
    // proxies — never a user method that merely *becomes* thin once its own body
    // is inlined (that is the pitfall a post-inlining scan falls into).
    // The method set is walked by each step; build it once.
    let methods = module.all_methods();
    let field_proxies: Vec<Entry<Method>> = methods
        .iter()
        .filter(|m| field_accessor_target(m).is_some())
        .cloned()
        .collect();

    let mut redirected = inline_delegate_dispatch(&methods);
    redirected += inline_thin_forwarders(&methods);
    // Sweep the field proxies now left dead by the inlining above. (Reference-proxy
    // forwarders live on injected types and are swept with those types by the
    // HaoObf protector's scaffolding removal, so they need no per-method pass.)
    // Counted toward progress so the engine re-runs while still simplifying.
    redirected += remove_dead_field_proxies(module, &field_proxies);
    redirected
}
