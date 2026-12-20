//! Runs every method of an assembly in the VM and ranks why runs stop: a
//! measured list of what to model next. Each method runs on its parameters'
//! default values (`0`, `null`, a zeroed struct; a fresh instance as `this`),
//! sandboxed (no file or network access, no P/Invoke), with a fresh static
//! store and a step limit. A panic is a VM bug: those are listed by method.
//!
//! Run with:
//! `cargo run -p hao-vm --release --example corpus -- <assembly.dll> [--steps N] [--top N]
//! [--type Namespace.Type] [--method Type::Name]`
//!
//! `--type` runs only the methods of types whose full name contains the text;
//! `--method` runs only methods whose `Namespace.Type::Name` contains it, and
//! prints each one's report.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};

use hao::dotnet::il::MemberToken;
use hao::prelude::*;
use hao_vm::{
    run_method_reported_with, ObjectState, StaticStore, Value, VmError, VmLimits, VmOptions,
    VmReport,
};

struct Arguments {
    assembly: String,
    steps: usize,
    top: usize,
    type_filter: Option<String>,
    method_filter: Option<String>,
}

fn arguments() -> Result<Arguments, String> {
    let mut args = std::env::args().skip(1);
    let mut parsed = Arguments {
        assembly: String::new(),
        steps: 200_000,
        top: 25,
        type_filter: None,
        method_filter: None,
    };
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or(format!("{name} needs a value"));
        match arg.as_str() {
            "--steps" => parsed.steps = value("--steps")?.parse().map_err(|e| format!("{e}"))?,
            "--top" => parsed.top = value("--top")?.parse().map_err(|e| format!("{e}"))?,
            "--type" => parsed.type_filter = Some(value("--type")?),
            "--method" => parsed.method_filter = Some(value("--method")?),
            path if parsed.assembly.is_empty() => parsed.assembly = path.to_owned(),
            other => return Err(format!("unexpected argument {other}")),
        }
    }
    if parsed.assembly.is_empty() {
        return Err(
            "usage: corpus <assembly.dll> [--steps N] [--top N] [--type T] [--method M]".into(),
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

/// The arguments a method runs on: `this` and each parameter's default.
fn arguments_of(method: &Entry<Method>) -> Vec<Value> {
    let m = method.get();
    let mut values = Vec::new();
    if m.signature.has_this() {
        let declaring = m.declaring_type.upgrade();
        values.push(match declaring {
            Some(ty) => ObjectState::new(ty).into_object(),
            None => Value::Unknown,
        });
    }
    values.extend(m.signature.params.iter().map(Value::default_of));
    values
}

/// Whether a method can be run without choosing type arguments.
fn is_closed(method: &Entry<Method>) -> bool {
    let m = method.get();
    let mut ty = m.declaring_type.upgrade();
    if !m.generic_params.is_empty() {
        return false;
    }
    while let Some(t) = ty {
        if !t.get().generic_params.is_empty() {
            return false;
        }
        ty = t.get().declaring_type.upgrade();
    }
    true
}

fn run(method: &Entry<Method>, steps: usize) -> (Outcome, Option<VmReport>) {
    let args = arguments_of(method);
    let opts = VmOptions {
        limits: VmLimits {
            steps,
            call_depth: 64,
            ..VmLimits::default()
        },
        init_types: true,
        ..VmOptions::default()
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        run_method_reported_with(method, &args, &mut StaticStore::new(), opts)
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
    // Panics are counted; their default message would bury the report.
    std::panic::set_hook(Box::new(|_| {}));

    let (mut returned, mut returned_unknown, mut limits, mut not_interpretable) = (0, 0, 0, 0);
    let (mut open_generic, mut no_body) = (0, 0);
    let mut stops = Tally::default();
    let mut thrown = Tally::default();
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
            let (outcome, report) = run(&method, args.steps);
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
                Outcome::Threw(ty) => thrown.add(ty, &name),
                Outcome::Stopped(site) => stops.add(site, &name),
                Outcome::Limit => limits += 1,
                Outcome::NotInterpretable => not_interpretable += 1,
                Outcome::Panicked(message) => panics.add(message, &name),
            }
        }
    }

    let stopped: usize = stops.0.values().map(|(count, _)| count).sum();
    let threw: usize = thrown.0.values().map(|(count, _)| count).sum();
    let panicked: usize = panics.0.values().map(|(count, _)| count).sum();
    let ran = returned + returned_unknown + stopped + threw + limits + not_interpretable + panicked;
    println!("{}: {ran} methods run", args.assembly);
    println!("  returned a known value            {returned}");
    println!("  returned, result void or unknown  {returned_unknown}");
    println!("  threw                             {threw}");
    println!("  stopped                           {stopped}");
    println!("  step/depth limit                  {limits}");
    println!("  not interpretable                 {not_interpretable}");
    println!("  panicked                          {panicked}");
    println!("  skipped: {open_generic} open generic, {no_body} without a body");
    panics.print("Panics (VM bugs)", args.top);
    stops.print("Where runs stopped", args.top);
    thrown.print("Exceptions left uncaught", args.top);
    unmodeled.print("BCL calls not modeled (run on as Unknown)", args.top);
}
