//! The protection pipeline: the [`Protection`] trait, the [`Context`] passed to
//! each one, and progress reporting.
//!
//! A run builds a [`Context`] around the module and a seeded
//! [`Random`], then applies each protection in turn. Each
//! protection draws from its own named RNG stream, so adding or reordering
//! protections does not disturb another's choices.

use std::collections::HashSet;
use std::sync::Arc;

use crate::rng::Random;
use crate::Result;
use hao::dotnet::entries::{Entry, Method};
use hao::Module;

/// Something that happens during a run, reported to a [`Progress`] sink.
///
/// Owned (no borrows) so it is `'static` and can be reflected and handed to a
/// consumer verbatim.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "reflect", derive(facet::Facet), repr(u8))]
pub enum ProgressEvent {
    /// The run is starting, with the number of protections to apply.
    Begin {
        /// How many protections will run.
        protections: usize,
    },
    /// A protection is starting.
    ProtectionBegin {
        /// The protection's name.
        name: String,
    },
    /// A protection has finished.
    ProtectionEnd {
        /// The protection's name.
        name: String,
    },
    /// A free-form message from a protection.
    Message(String),
    /// A protection reports a count of what it did, e.g. `42` `"strings
    /// encrypted"` — emitted between its [`ProtectionBegin`](Self::ProtectionBegin)
    /// and [`ProtectionEnd`](Self::ProtectionEnd).
    Report {
        /// How many items the protection transformed.
        count: usize,
        /// What they were, e.g. `"strings encrypted"` / `"methods flattened"`.
        detail: String,
    },
    /// The run has finished.
    End,
}

/// A receiver of [`ProgressEvent`]s. Attach one to observe a run; the default
/// run is silent.
pub trait Progress {
    /// Called for each event, in order.
    fn event(&mut self, event: &ProgressEvent);
}

/// A [`Progress`] sink that ignores everything.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoProgress;

impl Progress for NoProgress {
    fn event(&mut self, _event: &ProgressEvent) {}
}

/// A [`Progress`] sink that calls a closure for each event.
impl<F: FnMut(&ProgressEvent)> Progress for F {
    fn event(&mut self, event: &ProgressEvent) {
        self(event)
    }
}

/// A recorded name change (e.g. from the rename protection), old to new.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct Symbol {
    /// The original name (a type's full name, or a member's simple name).
    pub old: String,
    /// The generated name.
    pub new: String,
}

/// A count one protection reported, keyed by the protection's name — the
/// recorded form of a [`ProgressEvent::Report`] (e.g. `"constants"`, `42`,
/// `"strings encrypted"`). A protection may record more than one (strings and
/// arrays, say), so a pass can contribute several entries.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "reflect", derive(facet::Facet))]
pub struct PassStat {
    /// The reporting protection's [`name`](Protection::name).
    pub pass: String,
    /// How many items it transformed.
    pub count: usize,
    /// What they were, e.g. `"strings encrypted"` / `"methods flattened"`.
    pub detail: String,
}

/// A predicate selecting methods for a [`Scope::Matching`].
type MethodPredicate = Arc<dyn Fn(&Entry<Method>) -> bool>;

/// Which methods a protection applies to. A protection registered with a narrow
/// scope (e.g. the heavy VM virtualization) only touches the methods that match;
/// the default is [`All`](Scope::All).
///
/// A narrow scope is evaluated once, against the module as it was handed in,
/// before any protection runs. So `Scope::named("Foo")` still means `Foo` after
/// an earlier rename. A method that an earlier protection adds is never in a
/// narrow scope.
#[derive(Clone, Default)]
pub enum Scope {
    /// Every method in the module.
    #[default]
    All,
    /// Only methods for which the predicate returns `true`.
    Matching(MethodPredicate),
}

impl Scope {
    /// Every method (the default).
    pub fn all() -> Self {
        Scope::All
    }

    /// Only methods for which `predicate` returns `true`.
    pub fn matching(predicate: impl Fn(&Entry<Method>) -> bool + 'static) -> Self {
        Scope::Matching(Arc::new(predicate))
    }

    /// Only methods whose simple name equals `name`.
    pub fn named(name: impl Into<String>) -> Self {
        let name = name.into();
        Scope::matching(move |m| m.get().name == name)
    }

    /// Only the given method, by handle identity.
    pub fn method(target: Entry<Method>) -> Self {
        Scope::matching(move |m| m.ptr_eq(&target))
    }

    /// The methods of `module` in scope, by handle identity; `None` for every
    /// method.
    fn resolve(&self, module: &Module) -> Option<HashSet<Entry<Method>>> {
        match self {
            Scope::All => None,
            Scope::Matching(predicate) => Some(
                module
                    .all_methods()
                    .into_iter()
                    .filter(|m| predicate(m))
                    .collect(),
            ),
        }
    }
}

impl std::fmt::Debug for Scope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Scope::All => f.write_str("Scope::All"),
            Scope::Matching(_) => f.write_str("Scope::Matching(..)"),
        }
    }
}

/// The state a protection operates on: the module being obfuscated, the run's
/// random generator, and a place to record name changes.
pub struct Context<'a> {
    /// The module being obfuscated, mutated in place.
    pub module: &'a mut Module,
    /// The run's root generator. Call [`Random::stream`] with a protection id
    /// for an independent, reproducible sub-stream.
    pub rng: Random,
    /// Name changes recorded during the run (see [`Symbol`]).
    pub symbols: Vec<Symbol>,
    /// Per-pass counts recorded during the run (see [`PassStat`]), captured from
    /// every [`report_count`](Self::report_count) alongside the progress events.
    pub stats: Vec<PassStat>,
    /// The name of the protection currently running, tagged onto the
    /// [`PassStat`]s it records. Empty outside a protection's `run`.
    current_pass: String,
    /// The progress sink a protection reports to (see [`report`](Self::report)).
    progress: &'a mut dyn Progress,
    /// The methods the currently-running protection may touch (`None` = all),
    /// resolved by [`run_all`]; read it via [`target_methods`](Self::target_methods).
    scope: Option<HashSet<Entry<Method>>>,
}

impl<'a> Context<'a> {
    /// A context over `module`, seeded with `seed`, reporting to `progress`.
    pub fn new(module: &'a mut Module, seed: u64, progress: &'a mut dyn Progress) -> Self {
        Self {
            module,
            rng: Random::new(seed),
            symbols: Vec::new(),
            stats: Vec::new(),
            current_pass: String::new(),
            progress,
            scope: None,
        }
    }

    /// The methods the current protection should transform: every method in the
    /// module, filtered by the active [`Scope`]. Per-method protections iterate
    /// this instead of `module.all_methods()` so a scoped registration narrows
    /// them; a `Scope::All` registration (the default) yields every method. A
    /// protection that needs to scan the set more than once, or to snapshot it
    /// before injecting new methods, collects it into a `Vec` itself.
    pub fn target_methods(&self) -> impl Iterator<Item = Entry<Method>> + '_ {
        let scope = self.scope.as_ref();
        self.module
            .all_methods()
            .into_iter()
            .filter(move |m| scope.is_none_or(|methods| methods.contains(m)))
    }

    /// Reports a progress event from the current protection.
    pub fn report(&mut self, event: &ProgressEvent) {
        self.progress.event(event);
    }

    /// Reports that the current protection transformed `count` items (nothing if
    /// `count` is 0), e.g. `cx.report_count(n, "strings encrypted")`.
    pub fn report_count(&mut self, count: usize, detail: &str) {
        if count > 0 {
            self.stats.push(PassStat {
                pass: self.current_pass.clone(),
                count,
                detail: detail.to_owned(),
            });
            self.progress.event(&ProgressEvent::Report {
                count,
                detail: detail.to_owned(),
            });
        }
    }
}

/// One obfuscation pass. Implement this and register it with
/// [`Obfuscator::add_protection`](crate::Obfuscator::add_protection) to add a
/// pass of your own.
pub trait Protection: std::any::Any + std::fmt::Debug {
    /// A short, stable name, also used as the RNG stream id.
    fn name(&self) -> &str;

    /// Applies the protection to the module in `cx`.
    fn run(&self, cx: &mut Context<'_>) -> Result<()>;

    /// A chance to configure the write, called with the shared
    /// [`WriterOptions`](hao::dotnet::WriterOptions) before the module is
    /// serialized by [`Obfuscator::write`](crate::Obfuscator::write). A
    /// protection may register any number of write-time hooks (e.g. a
    /// tamper-detection trailer) via
    /// [`add_hook`](hao::dotnet::WriterOptions::add_hook), or otherwise adjust
    /// the options. Defaulted to a no-op.
    fn on_write(&self, options: &mut hao::dotnet::WriterOptions) {
        let _ = options;
    }
}

/// Applies `protections` (each with its method [`Scope`]) to `cx`, reporting to
/// the sink in `cx`. Every scope is resolved against the module before the first
/// protection runs, so a rename can't move a method out of a later scope; the
/// active one is set on `cx` so [`Context::target_methods`] narrows accordingly.
pub fn run_all(cx: &mut Context<'_>, protections: &[(&dyn Protection, &Scope)]) -> Result<()> {
    cx.report(&ProgressEvent::Begin {
        protections: protections.len(),
    });
    let scopes: Vec<_> = protections
        .iter()
        .map(|(_, scope)| scope.resolve(cx.module))
        .collect();
    for (&(protection, _), scope) in protections.iter().zip(scopes) {
        cx.scope = scope;
        let name = protection.name().to_owned();
        cx.current_pass = name.clone();
        cx.report(&ProgressEvent::ProtectionBegin { name: name.clone() });
        protection.run(cx)?;
        cx.report(&ProgressEvent::ProtectionEnd { name });
    }
    cx.current_pass = String::new();
    cx.scope = None;
    cx.report(&ProgressEvent::End);
    Ok(())
}
