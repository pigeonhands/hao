//! `hao-deob` command-line interface.
//!
//! A thin wrapper over the [`hao_deob`] library: load an assembly, run the
//! selected protector deobfuscators plus the engine cleanup, and write the
//! result back out.

use std::path::Path;
use std::process::ExitCode;

use hao::Module;
use hao_deob::{pipeline, Pipeline, SymbolMap};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("hao-deob: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut input: Option<String> = None;
    let mut out: Option<String> = None;
    let mut only: Vec<String> = Vec::new();
    let mut force = false;
    let mut cleanup = true;
    let mut dry_run = false;
    let mut max_rounds: Option<u32> = None;
    let mut symbols: Option<String> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_help();
                return Ok(());
            }
            "--list" => {
                for d in pipeline::builtins() {
                    println!("{}", d.name());
                }
                return Ok(());
            }
            "-o" | "--out" => out = Some(args.next().ok_or("-o/--out needs a path")?),
            "--only" => only.push(args.next().ok_or("--only needs a deobfuscator name")?),
            "--symbols" => symbols = Some(args.next().ok_or("--symbols needs a path")?),
            "--force" => force = true,
            "--no-cleanup" => cleanup = false,
            "--dry-run" => dry_run = true,
            "--max-rounds" => {
                let value = args.next().ok_or("--max-rounds needs a number")?;
                max_rounds = Some(
                    value
                        .parse::<u32>()
                        .map_err(|_| format!("--max-rounds: '{value}' is not a number"))?,
                );
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown option '{other}' (try --help)").into());
            }
            other => {
                if input.replace(other.to_string()).is_some() {
                    return Err("more than one input file given".into());
                }
            }
        }
    }

    let input = input.ok_or("no input file given (try --help)")?;
    let out = out.unwrap_or_else(|| default_output(&input));

    // Loading without dependency resolution keeps the CLI robust when the BCL /
    // referenced assemblies aren't beside the target; the passes work off the
    // module's own metadata.
    let module = Module::from_path_no_resolve(&input)?;

    let mut pipe = Pipeline::new().cleanup(cleanup);
    if let Some(rounds) = max_rounds {
        pipe = pipe.max_rounds(rounds);
    }
    let mut selected = 0usize;
    for d in pipeline::builtins() {
        let wanted = only.is_empty() || only.iter().any(|n| n.eq_ignore_ascii_case(d.name()));
        if wanted {
            selected += 1;
            pipe = if force {
                pipe.force_boxed(d)
            } else {
                pipe.with_boxed(d)
            };
        }
    }
    if !only.is_empty() && selected == 0 {
        return Err(
            format!("no built-in deobfuscator matched --only {only:?} (see --list)").into(),
        );
    }

    // Report detections and what each deobfuscator did.
    let clean = pipe.run_with(module, &mut |e: &pipeline::ProgressEvent| match e {
        pipeline::ProgressEvent::Detected { name, confidence } => {
            eprintln!("hao-deob: detected {name} ({confidence:?})");
        }
        pipeline::ProgressEvent::StringsDecrypted { count } => {
            eprintln!("hao-deob:   decrypted {count} string/constant call(s)");
        }
        pipeline::ProgressEvent::Custom {
            description, value, ..
        } => match value {
            pipeline::ProgressEventValue::None => eprintln!("hao-deob:   {description}"),
            value => eprintln!("hao-deob:   {description}: {value}"),
        },
        _ => {}
    })?;

    if dry_run {
        eprintln!("hao-deob: dry run — not writing (would write {out})");
        return Ok(());
    }

    // Opt-in symbol recovery: restore original names from an hao-obf symbols.map.
    if let Some(path) = &symbols {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("reading symbols map '{path}': {e}"))?;
        let map = SymbolMap::parse(&text);
        let restored = hao_deob::rename_back(&clean, &map);
        eprintln!("hao-deob:   restored {restored} name(s) from {path}");
    }

    clean.write_to_path(&out)?;
    eprintln!("hao-deob: wrote {out}");
    Ok(())
}

fn default_output(input: &str) -> String {
    let path = Path::new(input);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("dll");
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    parent
        .join(format!("{stem}.clean.{ext}"))
        .to_string_lossy()
        .into_owned()
}

fn print_help() {
    print!(
        "hao-deob — a static .NET deobfuscator\n\
         \n\
         USAGE:\n\
         \u{20}   hao-deob <input> [-o <output>] [--only <name>]... [--force]\n\
         \u{20}            [--no-cleanup] [--max-rounds <n>] [--dry-run]\n\
         \u{20}   hao-deob --list\n\
         \n\
         ARGS:\n\
         \u{20}   <input>            the .NET assembly to deobfuscate\n\
         \n\
         OPTIONS:\n\
         \u{20}   -o, --out <path>   output path (default: <input>.clean.<ext>)\n\
         \u{20}   --only <name>      run only the named deobfuscator(s); repeatable, case-insensitive\n\
         \u{20}   --symbols <path>   restore original names from an hao-obf symbols.map\n\
         \u{20}   --force            run the selected deobfuscators even if they don't detect the module\n\
         \u{20}   --no-cleanup       skip the generic cleanup of every method; change only what\n\
         \u{20}                      the selected deobfuscators touch\n\
         \u{20}   --max-rounds <n>   cap the detect→deobfuscate→cleanup re-runs (default picks a\n\
         \u{20}                      sensible ceiling); a hostile module can keep changing\n\
         \u{20}   --dry-run          report detections and what each pass would do, without\n\
         \u{20}                      writing an output file\n\
         \u{20}   --list             list the available deobfuscators and exit\n\
         \u{20}   -h, --help         show this help\n\
         \n\
         The protector-agnostic engine cleanup (control-flow simplification, inlining,\n\
         constant folding) always runs after any matching deobfuscator.\n"
    );
}
