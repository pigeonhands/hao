//! The [`dotnet_class!`](crate::dotnet_class) macro: declare a static .NET
//! class and its methods with Rust-shaped signatures, instead of hand-building
//! [`MethodSig`](crate::dotnet::signature::MethodSig)s out of
//! [`TypeSig`](crate::dotnet::signature::TypeSig) vectors.
//!
//! Bodies are any expression yielding a
//! [`MethodBody`](crate::dotnet::il::MethodBody) (prebuilt bodies welcome), an
//! inline `managed { ... }` ([`managed_body!`](crate::managed_body)), or a
//! `chain { ... }` ([`callchain!`](crate::callchain)) — the latter two with the
//! method's own parameter list injected, so the registered signature can never
//! drift out of sync with the body.
//!
//! The macro itself is a procedural macro in the `hao-macros` crate, re-exported
//! as [`crate::dotnet_class`].
