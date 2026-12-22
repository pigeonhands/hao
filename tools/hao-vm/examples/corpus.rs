//! Runs every method of an assembly in the VM and ranks why runs stop: a
//! measured list of what to model next. Each method runs on its parameters'
//! default values (`0`, `null`, a zeroed struct; a fresh instance as `this`),
//! sandboxed (no file or network access, no P/Invoke), with a fresh static
//! store and a step limit. A panic is a VM bug: those are listed by method.
//!
//! An abstract type's instance methods run on its first concrete subclass in
//! the module (.NET never makes an instance of the abstract type itself).
//! When a run throws, it runs again with every argument and every field of
//! `this` `Unknown`. A throw that goes away (the rerun returns, or stops at a
//! branch on an input before reaching it) came from the harness's own
//! made-up inputs and is listed apart from the rest.
//!
//! Run with:
//! `cargo run -p hao-vm --release --example corpus -- <assembly.dll> [--steps N] [--top N]
//! [--type Namespace.Type] [--method Type::Name] [--game-dir <dir>]`
//!
//! `--game-dir` loads the assembly's dependencies from a game's install
//! directory, with their method bodies, and runs their code: a call into the
//! engine or an unmodeled BCL method interprets that method's IL instead of
//! being an unmodeled call.
//!
//! `--type` runs only the methods of types whose full name contains the text;
//! `--method` runs only methods whose `Namespace.Type::Name` contains it, and
//! prints each one's report.

// The subclass map's `Entry` keys hash/compare by pointer identity, so their
// interior mutability is irrelevant.
#![allow(clippy::mutable_key_type)]

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};

use hao::dotnet::il::MemberToken;
use hao::dotnet::module::resolver::PathAssemblyResolver;
use hao::dotnet::module::ModuleLoadOptions;
use hao::prelude::*;
use hao_vm::{
    Host, LoadedDependencies, ObjectState, Run, StaticStore, Value, VmError, VmLimits, VmOptions,
    VmReport,
};

struct Arguments {
    assembly: String,
    steps: usize,
    top: usize,
    type_filter: Option<String>,
    method_filter: Option<String>,
    game_dir: Option<String>,
}

/// How each method is run.
#[derive(Clone, Copy)]
struct RunSettings {
    steps: usize,
    /// Run the code of the loaded dependencies (`--game-dir`).
    run_dependencies: bool,
}

fn arguments() -> Result<Arguments, String> {
    let mut args = std::env::args().skip(1);
    let mut parsed = Arguments {
        assembly: String::new(),
        steps: 200_000,
        top: 25,
        type_filter: None,
        method_filter: None,
        game_dir: None,
    };
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or(format!("{name} needs a value"));
        match arg.as_str() {
            "--steps" => parsed.steps = value("--steps")?.parse().map_err(|e| format!("{e}"))?,
            "--top" => parsed.top = value("--top")?.parse().map_err(|e| format!("{e}"))?,
            "--type" => parsed.type_filter = Some(value("--type")?),
            "--method" => parsed.method_filter = Some(value("--method")?),
            "--game-dir" => parsed.game_dir = Some(value("--game-dir")?),
            path if parsed.assembly.is_empty() => parsed.assembly = path.to_owned(),
            other => return Err(format!("unexpected argument {other}")),
        }
    }
    if parsed.assembly.is_empty() {
        return Err(
            "usage: corpus <assembly.dll> [--steps N] [--top N] [--type T] \
                    [--method M] [--game-dir DIR]"
                .into(),
        );
    }
    Ok(parsed)
}

/// How one method's run ended.
enum Outcome {
    Returned { known: bool },
    Threw(String),
    Stopped(String),
    Limit,
    NotInterpretable,
    Panicked(String),
}

/// Counts by key, with one method as an example of each.
#[derive(Default)]
struct Tally(HashMap<String, (usize, String)>);

impl Tally {
    fn add(&mut self, key: String, method: &str) {
        let entry = self.0.entry(key).or_insert_with(|| (0, method.to_owned()));
        entry.0 += 1;
    }

    fn print(&self, title: &str, top: usize) {
        let mut rows: Vec<_> = self.0.iter().collect();
        rows.sort_by(|a, b| b.1 .0.cmp(&a.1 .0).then(a.0.cmp(b.0)));
        let total: usize = rows.iter().map(|(_, (count, _))| count).sum();
        println!("\n{title} ({total} runs, {} distinct)", rows.len());
        for (key, (count, example)) in rows.into_iter().take(top) {
            println!("  {count:>6}  {key}\n          e.g. {example}");
        }
    }
}

/// What the made-up inputs of a run are.
#[derive(Clone, Copy)]
enum Inputs {
    /// Each parameter's default (`null` for a reference) and a fresh `this`
    /// whose fields read as their zero.
    Defaults,
    /// `Unknown` for every parameter and every field of `this`: a made-up zero
    /// can divide by zero as a made-up `null` can be dereferenced.
    Unknown,
}

/// Whether instances of `ty` can't exist: an interface, or an abstract class.
fn is_abstract(ty: &Entry<TypeDef>) -> bool {
    let t = ty.get();
    t.is_interface() || t.flags.contains(TypeAttributes::Abstract)
}

/// For each abstract in-module type, the first closed concrete type of the
/// module that derives from it.
fn concrete_subclasses(module: &Module) -> HashMap<Entry<TypeDef>, Entry<TypeDef>> {
    let mut subclasses = HashMap::new();
    for ty in module.all_types() {
        if is_abstract(&ty) || !is_closed_type(Some(ty.clone())) {
            continue;
        }
        let mut base = ty
            .get()
            .extends
            .as_ref()
            .and_then(|b| b.resolve_definition());
        while let Some(ancestor) = base {
            if is_abstract(&ancestor) {
                subclasses
                    .entry(ancestor.clone())
                    .or_insert_with(|| ty.clone());
            }
            base = ancestor
                .get()
                .extends
                .as_ref()
                .and_then(|b| b.resolve_definition());
        }
    }
    subclasses
}

/// The `this` of an instance method of `declaring`: a fresh instance of it,
/// or of its concrete subclass when it is abstract. `None` when it is
/// abstract and the module has no concrete subclass of it.
fn this_object(
    declaring: Entry<TypeDef>,
    subclasses: &HashMap<Entry<TypeDef>, Entry<TypeDef>>,
    inputs: Inputs,
) -> Option<Value> {
    let ty = if is_abstract(&declaring) {
        subclasses.get(&declaring)?.clone()
    } else {
        declaring
    };
    let mut state = ObjectState::new(ty.clone());
    if let Inputs::Unknown = inputs {
        let mut level = Some(ty);
        while let Some(current) = level {
            for field in current.get().fields.iter().filter(|f| !f.get().is_static()) {
                state.store(field, Value::Unknown);
            }
            level = current
                .get()
                .extends
                .as_ref()
                .and_then(|b| b.resolve_definition());
        }
    }
    Some(state.into_object())
}

/// The arguments a method runs on: `this`, then a value for each parameter.
/// `None` when `this` can't be made (see [`this_object`]).
fn arguments_of(
    method: &Entry<Method>,
    subclasses: &HashMap<Entry<TypeDef>, Entry<TypeDef>>,
    inputs: Inputs,
) -> Option<Vec<Value>> {
    let m = method.get();
    let mut values = Vec::new();
    if m.signature.has_this() {
        values.push(match m.declaring_type.upgrade() {
            Some(ty) => this_object(ty, subclasses, inputs)?,
            None => Value::Unknown,
        });
    }
    values.extend(m.signature.params.iter().map(|param| match inputs {
        Inputs::Defaults => Value::default_of(param),
        Inputs::Unknown => Value::Unknown,
    }));
    Some(values)
}

/// Whether a method can be run without choosing type arguments.
fn is_closed(method: &Entry<Method>) -> bool {
    let m = method.get();
    m.generic_params.is_empty() && is_closed_type(m.declaring_type.upgrade())
}

/// Whether neither `ty` nor a type it is nested in is generic.
fn is_closed_type(mut ty: Option<Entry<TypeDef>>) -> bool {
    while let Some(t) = ty {
        if !t.get().generic_params.is_empty() {
            return false;
        }
        ty = t.get().declaring_type.upgrade();
    }
    true
}

fn run(
    method: &Entry<Method>,
    args: &[Value],
    settings: RunSettings,
) -> (Outcome, Option<VmReport>) {
    let opts = VmOptions {
        host: Host {
            external: settings
                .run_dependencies
                .then_some(&LoadedDependencies::LIBRARIES as &dyn hao_vm::ExternalModules),
            ..Host::default()
        },
        limits: VmLimits {
            steps: settings.steps,
            call_depth: 64,
            ..VmLimits::default()
        },
        init_types: true,
        ..VmOptions::default()
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        Run::method(method)
            .args(args)
            .statics(&mut StaticStore::new())
            .options(opts)
            .reported()
    }));
    match result {
        Err(payload) => {
            let message = payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                .unwrap_or_else(|| "(non-text panic)".to_owned());
            (Outcome::Panicked(message), None)
        }
        Ok(Err(VmError::NotInterpretable)) => (Outcome::NotInterpretable, None),
        Ok(Err(other)) => (Outcome::Stopped(format!("{other:?}")), None),
        Ok(Ok((Some(value), report))) => (
            Outcome::Returned {
                known: value.is_known(),
            },
            Some(report),
        ),
        Ok(Ok((None, report))) => {
            let outcome = if let Some(thrown) = &report.thrown {
                let ty = thrown.split(':').next().unwrap_or(thrown);
                Outcome::Threw(ty.to_owned())
            } else if report.limit_hit.is_some() {
                Outcome::Limit
            } else if let Some(site) = &report.stop {
                Outcome::Stopped(match &site.callee {
                    Some(callee) => format!("{:?} {callee}", site.opcode),
                    None => format!("{:?}", site.opcode),
                })
            } else {
                // It reached `ret`: a `void` method, or a result not known.
                Outcome::Returned { known: false }
            };
            (outcome, Some(report))
        }
    }
}

/// Whether `method` still throws `exception` when its arguments and the
/// fields of `this` are `Unknown`: when it doesn't, the first throw
/// came from the harness's made-up `null`s and zeros.
fn throws_without_inputs(
    method: &Entry<Method>,
    subclasses: &HashMap<Entry<TypeDef>, Entry<TypeDef>>,
    exception: &str,
    settings: RunSettings,
) -> bool {
    let Some(inputs) = arguments_of(method, subclasses, Inputs::Unknown) else {
        return true;
    };
    matches!(run(method, &inputs, settings).0, Outcome::Threw(ty) if ty == exception)
}

fn main() {
    let args = match arguments() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let module = match Module::from_path_no_resolve(&args.assembly) {
        Ok(module) => module,
        Err(error) => {
            eprintln!("can't load {}: {error}", args.assembly);
            std::process::exit(1);
        }
    };
    if let Some(game_dir) = &args.game_dir {
        let mut resolver = PathAssemblyResolver::for_game(std::path::Path::new(game_dir))
            .with_load_options(ModuleLoadOptions::default());
        if let Err(error) = module.load_dependencies(&mut resolver) {
            eprintln!("can't load the dependencies in {game_dir}: {error}");
            std::process::exit(1);
        }
    }
    let settings = RunSettings {
        steps: args.steps,
        run_dependencies: args.game_dir.is_some(),
    };
    // Panics are counted; their default message would bury the report.
    std::panic::set_hook(Box::new(|_| {}));

    let (mut returned, mut returned_unknown, mut limits, mut not_interpretable) = (0, 0, 0, 0);
    let (mut open_generic, mut no_body, mut no_instance) = (0, 0, 0);
    let subclasses = concrete_subclasses(&module);
    let mut stops = Tally::default();
    let mut thrown = Tally::default();
    let mut thrown_by_inputs = Tally::default();
    let mut panics = Tally::default();
    let mut unmodeled = Tally::default();
    for ty in module.all_types() {
        if let Some(filter) = &args.type_filter {
            if !ty.get().full_name().contains(filter.as_str()) {
                continue;
            }
        }
        let methods = ty.get().methods.clone();
        for method in methods {
            let name = MemberToken::Method(method.clone()).display_name();
            if let Some(filter) = &args.method_filter {
                if !name.contains(filter.as_str()) {
                    continue;
                }
            }
            if method.get().body.is_none() {
                no_body += 1;
                continue;
            }
            if !is_closed(&method) {
                open_generic += 1;
                continue;
            }
            let Some(inputs) = arguments_of(&method, &subclasses, Inputs::Defaults) else {
                no_instance += 1;
                continue;
            };
            let (outcome, report) = run(&method, &inputs, settings);
            if let Some(report) = &report {
                for call in &report.unmodeled_calls {
                    unmodeled.add(call.to_string(), &name);
                }
                if args.method_filter.is_some() {
                    println!("{name}\n{report:#?}\n");
                }
            }
            match outcome {
                Outcome::Returned { known: true } => returned += 1,
                Outcome::Returned { known: false } => returned_unknown += 1,
                Outcome::Threw(ty) => {
                    if throws_without_inputs(&method, &subclasses, &ty, settings) {
                        thrown.add(ty, &name)
                    } else {
                        thrown_by_inputs.add(ty, &name)
                    }
                }
                Outcome::Stopped(site) => stops.add(site, &name),
                Outcome::Limit => limits += 1,
                Outcome::NotInterpretable => not_interpretable += 1,
                Outcome::Panicked(message) => panics.add(message, &name),
            }
        }
    }

    let stopped: usize = stops.0.values().map(|(count, _)| count).sum();
    let threw_by_inputs: usize = thrown_by_inputs.0.values().map(|(count, _)| count).sum();
    let threw: usize = thrown.0.values().map(|(count, _)| count).sum::<usize>() + threw_by_inputs;
    let panicked: usize = panics.0.values().map(|(count, _)| count).sum();
    let ran = returned + returned_unknown + stopped + threw + limits + not_interpretable + panicked;
    println!("{}: {ran} methods run", args.assembly);
    println!("  returned a known value            {returned}");
    println!("  returned, result void or unknown  {returned_unknown}");
    println!("  threw                             {threw}");
    println!("    because of a default input      {threw_by_inputs}");
    println!("  stopped                           {stopped}");
    println!("  step/depth limit                  {limits}");
    println!("  not interpretable                 {not_interpretable}");
    println!("  panicked                          {panicked}");
    println!(
        "  skipped: {open_generic} open generic, {no_body} without a body, \
         {no_instance} on an abstract type with no concrete subclass"
    );
    panics.print("Panics (VM bugs)", args.top);
    stops.print("Where runs stopped", args.top);
    thrown.print("Exceptions left uncaught", args.top);
    thrown_by_inputs.print(
        "Exceptions from default inputs (gone when they are Unknown)",
        args.top,
    );
    unmodeled.print("BCL calls not modeled (run on as Unknown)", args.top);
}
