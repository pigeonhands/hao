//! The `hao-obf` command-line obfuscator.
//!
//! ```text
//! hao-obf [OPTIONS] <input>
//!
//!   -o, --output <path>     Output assembly (default: <input> + ".obf" before the extension)
//!       --seed <n>          Run seed (decimal, or 0x-prefixed hex)
//!       --only <list>       Comma-separated protections to run (default: all)
//!       --without <list>    Protections to exclude from the full set
//!       --rename-public     Also rename externally-visible members
//!       --cf-mode <m>       Control-flow mode: switch (default) or jump
//!       --symbols <path>    Write the rename symbol map to this file
//!   -v, --verbose           Print each protection as it runs
//!   -h, --help              Show this help
//!
//! Protection names: constants, reference-proxy, rename, anti-debug,
//! control-flow, typescramble, anti-ildasm.
//! ```

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use hao::Module;
use hao_obf::pipeline::ProgressEvent;
#[cfg(feature = "integrity")]
use hao_obf::protections::integrity::Integrity;
use hao_obf::protections::{
    anti_debug::AntiDebug,
    anti_ildasm::AntiIlDasm,
    anti_tamper::AntiTamper,
    constants::Constants,
    controlflow::{ControlFlow, Mode},
    reference_proxy::ReferenceProxy,
    rename::{NameMode, Rename},
    resources::Resources,
    typescramble::TypeScramble,
};
use hao_obf::Obfuscator;

/// The protections, in pipeline order, by CLI name.
const PROTECTIONS: &[&str] = &[
    "constants",
    "reference-proxy",
    "rename",
    "anti-debug",
    "control-flow",
    "typescramble",
    "resources",
    "anti-tamper",
    #[cfg(feature = "integrity")]
    "integrity",
    "anti-ildasm",
];

/// The default set when no `--only` is given: the always-on built-ins
/// (`Obfuscator::all`). The opt-in protections are only run when named.
const DEFAULT_PROTECTIONS: &[&str] = &[
    "constants",
    "reference-proxy",
    "rename",
    "anti-debug",
    "control-flow",
    "typescramble",
    "anti-ildasm",
];

const HELP: &str = "\
hao-obf — obfuscate a .NET assembly

USAGE:
    hao-obf [OPTIONS] <input>

OPTIONS:
    -o, --output <path>    Output assembly (default: <input> + \".obf\")
        --seed <n>         Run seed (decimal or 0x-hex)
        --only <list>      Comma-separated protections to run (default: all)
        --without <list>   Protections to exclude from the full set
        --rename-public    Also rename externally-visible members
        --cf-mode <m>      Control-flow mode: switch (default) or jump
        --symbols <path>   Write the rename symbol map to this file
    -v, --verbose          Print each protection as it runs
    -h, --help             Show this help

PROTECTIONS: constants, reference-proxy, rename, anti-debug, control-flow,
             typescramble, anti-ildasm
OPT-IN (use --only): resources, anti-tamper, integrity";

struct Args {
    input: PathBuf,
    output: Option<PathBuf>,
    seed: Option<u64>,
    only: Option<Vec<String>>,
    without: Vec<String>,
    rename_public: bool,
    cf_mode: Mode,
    symbols: Option<PathBuf>,
    verbose: bool,
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.iter().any(|a| a == "-h" || a == "--help") {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    match parse(raw).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("hao-obf: {e}");
            ExitCode::FAILURE
        }
    }
}

fn parse(raw: Vec<String>) -> Result<Args, String> {
    let (mut input, mut output, mut seed) = (None, None, None);
    let (mut only, mut without) = (None, Vec::new());
    let (mut rename_public, mut cf_mode, mut symbols, mut verbose) =
        (false, Mode::Switch, None, false);

    let mut it = raw.into_iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().ok_or(format!("{name} needs a value"));
        match arg.as_str() {
            "-o" | "--output" => output = Some(PathBuf::from(value("--output")?)),
            "--seed" => {
                let v = value("--seed")?;
                let parsed = v
                    .strip_prefix("0x")
                    .map(|h| u64::from_str_radix(h, 16))
                    .unwrap_or_else(|| v.parse())
                    .map_err(|_| format!("invalid --seed: {v}"))?;
                seed = Some(parsed);
            }
            "--only" => only = Some(split_list(&value("--only")?)),
            "--without" => without = split_list(&value("--without")?),
            "--rename-public" => rename_public = true,
            "--cf-mode" => {
                cf_mode = match value("--cf-mode")?.as_str() {
                    "switch" => Mode::Switch,
                    "jump" => Mode::Jump,
                    other => return Err(format!("invalid --cf-mode: {other}")),
                }
            }
            "--symbols" => symbols = Some(PathBuf::from(value("--symbols")?)),
            "-v" | "--verbose" => verbose = true,
            other if other.starts_with('-') => return Err(format!("unknown option: {other}")),
            _ => {
                if input.replace(PathBuf::from(&arg)).is_some() {
                    return Err("more than one input given".into());
                }
            }
        }
    }

    let input = input.ok_or("no input assembly given (try --help)")?;
    for name in only.iter().flatten().chain(without.iter()) {
        if !PROTECTIONS.contains(&name.as_str()) {
            return Err(format!("unknown protection: {name}"));
        }
    }
    Ok(Args {
        input,
        output,
        seed,
        only,
        without,
        rename_public,
        cf_mode,
        symbols,
        verbose,
    })
}

fn split_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty())
        .collect()
}

fn run(args: Args) -> Result<(), String> {
    let mut module =
        Module::from_path_no_resolve(&args.input).map_err(|e| format!("reading input: {e}"))?;

    let selected: Vec<&str> = match &args.only {
        Some(names) => PROTECTIONS
            .iter()
            .copied()
            .filter(|p| names.iter().any(|n| n == p))
            .collect(),
        // Default set = the always-on built-ins (Obfuscator::all), minus
        // --without. The opt-in ones (resources, anti-tamper) run only with --only.
        None => DEFAULT_PROTECTIONS
            .iter()
            .copied()
            .filter(|p| !args.without.iter().any(|n| n == p))
            .collect(),
    };

    let obfuscator = build(&args, &selected);

    let report = if args.verbose {
        let mut sink = |e: &ProgressEvent<'_>| match e {
            ProgressEvent::ProtectionBegin { name } => eprintln!("  {name}"),
            ProgressEvent::Report { count, detail } => eprintln!("    {count} {detail}"),
            _ => {}
        };
        obfuscator.obfuscate_with(&mut module, &mut sink)
    } else {
        obfuscator.obfuscate_with(&mut module, &mut hao_obf::pipeline::NoProgress)
    }
    .map_err(|e| format!("obfuscating: {e}"))?;

    let output = args.output.unwrap_or_else(|| default_output(&args.input));
    let bytes = obfuscator
        .write(&module)
        .map_err(|e| format!("writing output: {e}"))?;
    std::fs::write(&output, bytes).map_err(|e| format!("writing output: {e}"))?;
    eprintln!("wrote {}", output.display());

    if let Some(path) = args.symbols {
        std::fs::write(&path, report.symbols_map()).map_err(|e| format!("writing symbols: {e}"))?;
        eprintln!("wrote {} ({} names)", path.display(), report.symbols.len());
    }
    Ok(())
}

/// Builds the obfuscator from the selected protection names and options.
fn build(args: &Args, selected: &[&str]) -> Obfuscator {
    let mut obfuscator = Obfuscator::new();
    if let Some(seed) = args.seed {
        obfuscator = obfuscator.with_seed(seed);
    }
    for name in selected {
        obfuscator = match *name {
            "constants" => obfuscator.add_protection(Constants::new()),
            "reference-proxy" => obfuscator.add_protection(ReferenceProxy::new()),
            "rename" => obfuscator.add_protection(Rename {
                mode: NameMode::Short,
                rename_public: args.rename_public,
            }),
            "anti-debug" => obfuscator.add_protection(AntiDebug::new()),
            "control-flow" => obfuscator.add_protection(ControlFlow { mode: args.cf_mode }),
            "typescramble" => obfuscator.add_protection(TypeScramble::new()),
            "resources" => obfuscator.add_protection(Resources::new()),
            "anti-tamper" => obfuscator.add_protection(AntiTamper::new()),
            #[cfg(feature = "integrity")]
            "integrity" => obfuscator.add_protection(Integrity::new()),
            "anti-ildasm" => obfuscator.add_protection(AntiIlDasm::new()),
            _ => obfuscator,
        };
    }
    obfuscator
}

/// `foo.dll` -> `foo.obf.dll`.
fn default_output(input: &Path) -> PathBuf {
    let stem = input.file_stem().and_then(|s| s.to_str()).unwrap_or("out");
    let ext = input.extension().and_then(|s| s.to_str()).unwrap_or("dll");
    input.with_file_name(format!("{stem}.obf.{ext}"))
}
