//! `hao-deob` command-line interface.
//!
//! A thin wrapper over the [`hao_deob`] library: load an assembly, run the
//! selected deobfuscators plus the generic cleanup, and write the result back
//! out.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use hao::dotnet::WriterOptions;
use hao::Module;
use hao_deob::{
    builtins, generic_leaves, Deobfuscator, Group, Pipeline, ProgressEvent, ProgressEventValue,
    SymbolMap, DEFAULT_MAX_ROUNDS,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("hao-deob: {e}");
            ExitCode::FAILURE
        }
    }
}

/// What the command line asked for.
#[derive(Default)]
struct Options {
    input: Option<String>,
    out: Option<String>,
    only: Vec<String>,
    force: Vec<String>,
    no_cleanup: bool,
    dry_run: bool,
    keep_debug_info: bool,
    max_rounds: Option<u32>,
    max_inflated_bytes: Option<usize>,
    symbols: Option<String>,
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut options = Options::default();

    while let Some(arg) = args.next() {
        let mut value = |what: &str| args.next().ok_or(format!("{arg} needs {what}"));
        match arg.as_str() {
            "-h" | "--help" => {
                print_help();
                return Ok(());
            }
            "--list" => {
                print_list();
                return Ok(());
            }
            "-o" | "--out" => options.out = Some(value("a path")?),
            "--only" => options.only.push(value("a deobfuscator name")?),
            "--force" => options.force.push(value("a deobfuscator name")?),
            "--symbols" => options.symbols = Some(value("a path")?),
            "--no-cleanup" => options.no_cleanup = true,
            "--dry-run" => options.dry_run = true,
            "--keep-debug-info" => options.keep_debug_info = true,
            "--max-rounds" => options.max_rounds = Some(number(&arg, &value("a number")?)?),
            "--max-inflated-bytes" => {
                options.max_inflated_bytes = Some(number(&arg, &value("a number")?)?)
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option '{other}' (try --help)").into());
            }
            other => {
                if options.input.replace(other.to_string()).is_some() {
                    return Err("more than one input file given".into());
                }
            }
        }
    }

    let input = options
        .input
        .clone()
        .ok_or("no input file given (try --help)")?;
    let out = options
        .out
        .clone()
        .unwrap_or_else(|| default_output(&input));

    // Loading without dependency resolution keeps the CLI robust when the BCL /
    // referenced assemblies aren't beside the target; the passes work off the
    // module's own metadata.
    let mut module = Module::from_path_no_resolve(&input)?;
    if options.keep_debug_info {
        let pdb = Path::new(&input).with_extension("pdb");
        match std::fs::read(&pdb) {
            Ok(bytes) => module.attach_pdb(&bytes)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                eprintln!(
                    "hao-deob: no {} beside the input; nothing to keep",
                    pdb.display()
                );
            }
            Err(error) => return Err(format!("reading {}: {error}", pdb.display()).into()),
        }
    }

    let mut pipeline = build_pipeline(&options)?;
    let outcome = pipeline.run_reporting(module, &mut print_event);
    let report = &outcome.report;
    eprintln!(
        "hao-deob: {} round(s){}; ran: {}",
        report.rounds,
        if report.hit_round_limit {
            ", stopped at the round limit"
        } else {
            ""
        },
        if report.ran.is_empty() {
            "nothing".to_owned()
        } else {
            report.ran.join(", ")
        }
    );
    if let Some(error) = outcome.error {
        return Err(error.into());
    }
    let mut clean = outcome.module;

    if options.dry_run {
        eprintln!("hao-deob: dry run — not writing (would write {out})");
        return Ok(());
    }

    // Opt-in symbol recovery: restore original names from a symbols map.
    if let Some(path) = &options.symbols {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("reading symbols map '{path}': {e}"))?;
        let map = SymbolMap::parse(&text);
        let restored = hao_deob::rename_back(&mut clean, &map);
        eprintln!("hao-deob:   restored {restored} name(s) from {path}");
    }

    if options.keep_debug_info {
        let pdb_path = Path::new(&out).with_extension("pdb");
        let pdb_name = pdb_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let written = clean.write_with_debug(WriterOptions::default().emit_pdb(pdb_name))?;
        std::fs::write(&out, written.pe)?;
        if let Some(pdb) = written.pdb {
            std::fs::write(&pdb_path, pdb)?;
            eprintln!("hao-deob: wrote {}", pdb_path.display());
        }
    } else {
        clean.write_to_path(&out)?;
    }
    eprintln!("hao-deob: wrote {out}");
    Ok(())
}

/// Parses the numeric value of `flag`.
fn number<T: std::str::FromStr>(flag: &str, value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("{flag}: '{value}' is not a number"))
}

/// The pipeline the options select.
///
/// A protector (or `vm-devirt`) goes on the pipeline as it is. The engine
/// steps picked with `--only` work on one method at a time as well as on the
/// module, which a [`Group`] drives, so they run together in one.
fn build_pipeline(options: &Options) -> Result<Pipeline, String> {
    let is_named = |names: &[String], d: &dyn Deobfuscator| {
        names.iter().any(|n| n.eq_ignore_ascii_case(d.name()))
    };
    let known: Vec<String> = builtins()
        .iter()
        .chain(generic_leaves().iter())
        .map(|d| d.name().to_owned())
        .collect();
    for name in options.only.iter().chain(&options.force) {
        if !known.iter().any(|k| k.eq_ignore_ascii_case(name)) {
            return Err(format!("no deobfuscator named '{name}' (see --list)"));
        }
    }

    let mut pipeline = Pipeline::new()
        .cleanup(!options.no_cleanup)
        .keep_debug_info(options.keep_debug_info);
    if let Some(rounds) = options.max_rounds {
        pipeline = pipeline.max_rounds(rounds);
    }
    if let Some(limit) = options.max_inflated_bytes {
        pipeline = pipeline.max_inflated_bytes(limit);
    }
    for d in builtins() {
        let forced = is_named(&options.force, d.as_ref());
        let selected = options.only.is_empty() || is_named(&options.only, d.as_ref());
        if forced {
            pipeline = pipeline.force_boxed(d);
        } else if selected {
            pipeline = pipeline.with_boxed(d);
        }
    }
    let steps: Vec<Box<dyn Deobfuscator>> = generic_leaves()
        .into_iter()
        .filter(|d| is_named(&options.only, d.as_ref()) || is_named(&options.force, d.as_ref()))
        .collect();
    if !steps.is_empty() {
        let group = steps
            .into_iter()
            .fold(Group::new("engine steps"), Group::with_boxed)
            .max_rounds(DEFAULT_MAX_ROUNDS);
        pipeline = pipeline.with(group);
    }
    Ok(pipeline)
}

/// Prints what a run reports as it happens.
fn print_event(event: &ProgressEvent) {
    match event {
        ProgressEvent::Detected { name, confidence } => {
            eprintln!("hao-deob: detected {name} ({confidence:?})");
        }
        ProgressEvent::DeobfuscateBegin { name } => eprintln!("hao-deob: running {name}"),
        ProgressEvent::AssemblyUnpacked { layers } => {
            eprintln!("hao-deob:   unpacked {layers} layer(s)");
        }
        ProgressEvent::StringsDecrypted { count } => {
            eprintln!("hao-deob:   decrypted {count} string/constant call(s)");
        }
        ProgressEvent::MethodsDevirtualized { count } => {
            eprintln!("hao-deob:   devirtualized {count} method(s)");
        }
        ProgressEvent::Custom {
            description, value, ..
        } => match value {
            ProgressEventValue::None => eprintln!("hao-deob:   {description}"),
            value => eprintln!("hao-deob:   {description}: {value}"),
        },
        ProgressEvent::Begin { .. } | ProgressEvent::DeobfuscateEnd { .. } | ProgressEvent::End => {
        }
    }
}

fn default_output(input: &str) -> String {
    let path = Path::new(input);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("dll");
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    PathBuf::from(parent)
        .join(format!("{stem}.clean.{ext}"))
        .to_string_lossy()
        .into_owned()
}

fn print_list() {
    println!("deobfuscators (run when they detect the module):");
    for d in builtins() {
        println!("  {}", d.name());
    }
    println!("engine steps (run with --only):");
    for d in generic_leaves() {
        println!("  {}", d.name());
    }
}

fn print_help() {
    print!(
        "hao-deob — a static .NET deobfuscator\n\
         \n\
         USAGE:\n\
         \u{20}   hao-deob <input> [-o <output>] [--only <name>]... [--force <name>]...\n\
         \u{20}            [--no-cleanup] [--max-rounds <n>] [--max-inflated-bytes <n>]\n\
         \u{20}            [--keep-debug-info] [--symbols <path>] [--dry-run]\n\
         \u{20}   hao-deob --list\n\
         \n\
         ARGS:\n\
         \u{20}   <input>            the .NET assembly to deobfuscate\n\
         \n\
         OPTIONS:\n\
         \u{20}   -o, --out <path>   output path (default: <input>.clean.<ext>)\n\
         \u{20}   --only <name>      run only the named deobfuscator or engine step instead of\n\
         \u{20}                      every deobfuscator; repeatable, case-insensitive. An engine\n\
         \u{20}                      step (unpack, cflow, ...) runs whatever the module is\n\
         \u{20}   --force <name>     run the named deobfuscator even if it doesn't detect the\n\
         \u{20}                      module; repeatable. The others still run on detection\n\
         \u{20}   --no-cleanup       skip the generic cleanup of every method; change only what\n\
         \u{20}                      the selected deobfuscators touch\n\
         \u{20}   --max-rounds <n>   cap the detect, deobfuscate, cleanup rounds (default {DEFAULT_MAX_ROUNDS});\n\
         \u{20}                      a hostile module can keep changing\n\
         \u{20}   --max-inflated-bytes <n>\n\
         \u{20}                      leave a packed module packed if its payload inflates past\n\
         \u{20}                      <n> bytes (default 512 MiB)\n\
         \u{20}   --keep-debug-info  read <input>.pdb, keep the sequence points of the methods\n\
         \u{20}                      that change, and write a .pdb beside the output\n\
         \u{20}   --symbols <path>   restore original names from a symbols map\n\
         \u{20}   --dry-run          run everything and report it, without writing any file\n\
         \u{20}   --list             list the deobfuscators and engine steps, and exit\n\
         \u{20}   -h, --help         show this help\n\
         \n\
         Each round runs the deobfuscators that detect the module, then the generic\n\
         cleanup (control-flow simplification, inlining, constant folding) of every\n\
         method unless --no-cleanup is given. Rounds repeat until one changes nothing.\n"
    );
}
