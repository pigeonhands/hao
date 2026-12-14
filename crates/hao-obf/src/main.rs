//! The `hao-obf` command-line obfuscator.
//!
//! ```text
//! hao-obf [OPTIONS] <input>
//!
//!   -o, --output <path>     Output assembly (default: <input> + ".obf" before the extension)
//!       --seed <n>          Run seed (decimal, or 0x-prefixed hex)
//!       --only <list>       Comma-separated protections to run (default: the recommended set)
//!       --without <list>    Protections to exclude from the default set
//!       --rename-public     Also rename externally-visible members
//!       --rename-mode <m>   Rename style: short (default), sequential or confusable
//!       --rename-reuse      Reuse token-equal member names across types
//!       --no-rename-params  Keep original parameter names
//!       --const-buffer      Pack encrypted literals into one FieldRVA byte[] buffer
//!       --const-per-site-key  Give each literal site its own decryption key
//!       --cf-mode <m>       Control-flow mode: keyed (default), switch or jump
//!       --symbols <path>    Write the rename symbol map to this file
//!   -v, --verbose           Print each protection as it runs
//!   -h, --help              Show this help
//!
//! The protection names come from the reflected
//! [`BuiltinProtection`](hao_obf::BuiltinProtection) enum; run `--help` for the
//! current list.
//! ```

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use hao::Module;
use hao_obf::pipeline::{ProgressEvent, Protection};
use hao_obf::protections::constants::{Constants, LiteralStorage};
use hao_obf::protections::controlflow::{ControlFlow, Mode};
use hao_obf::protections::rename::{NameMode, Rename};
use hao_obf::{BuiltinProtection, Obfuscator};

/// The default set when no `--only` is given — the recommended always-on
/// protections. The rest (opt-in or heavy, e.g. `vm`) run only when named.
const DEFAULT_PROTECTIONS: &[&str] = &[
    "constants",
    "reference-proxy",
    "field-proxy",
    "rename",
    "anti-debug",
    "control-flow",
    "opaque-predicates",
    "typescramble",
    "anti-ildasm",
];

/// Every protection's CLI name, in pipeline order, from the reflected
/// [`BuiltinProtection`] catalog — the single source of truth.
fn protection_names() -> Vec<String> {
    BuiltinProtection::all()
        .iter()
        .map(|p| p.name().to_owned())
        .collect()
}

fn help() -> String {
    format!(
        "\
hao-obf — obfuscate a .NET assembly

USAGE:
    hao-obf [OPTIONS] <input>

OPTIONS:
    -o, --output <path>    Output assembly (default: <input> + \".obf\")
        --seed <n>         Run seed (decimal or 0x-hex)
        --only <list>      Comma-separated protections to run (default: recommended set)
        --without <list>   Protections to exclude from the default set
        --rename-public    Also rename externally-visible members
        --rename-mode <m>  Rename style: short (default), sequential or confusable
        --rename-reuse     Reuse token-equal member names across types
        --no-rename-params Keep original parameter names (default: rename them)
        --const-buffer     Pack encrypted literals into one FieldRVA byte[] buffer
        --const-per-site-key  Give each literal site its own decryption key
        --cf-mode <m>      Control-flow mode: keyed (default), switch or jump
        --symbols <path>   Write the rename symbol map to this file
    -v, --verbose          Print each protection as it runs
    -h, --help             Show this help

PROTECTIONS: {all}
DEFAULT (no --only): {default}",
        all = protection_names().join(", "),
        default = DEFAULT_PROTECTIONS.join(", "),
    )
}

struct Args {
    input: PathBuf,
    output: Option<PathBuf>,
    seed: Option<u64>,
    only: Option<Vec<String>>,
    without: Vec<String>,
    rename_public: bool,
    rename_mode: NameMode,
    rename_reuse: bool,
    rename_params: bool,
    const_buffer: bool,
    const_per_site: bool,
    cf_mode: Mode,
    symbols: Option<PathBuf>,
    verbose: bool,
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.iter().any(|a| a == "-h" || a == "--help") {
        println!("{}", help());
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
        (false, Mode::KeyedSwitch, None, false);
    let (mut rename_mode, mut rename_reuse, mut rename_params) = (NameMode::Short, false, true);
    let mut const_buffer = false;
    let mut const_per_site = false;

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
            "--rename-mode" => {
                rename_mode = match value("--rename-mode")?.as_str() {
                    "short" => NameMode::Short,
                    "sequential" => NameMode::Sequential,
                    "confusable" => NameMode::Confusable,
                    other => return Err(format!("invalid --rename-mode: {other}")),
                }
            }
            "--rename-reuse" => rename_reuse = true,
            "--no-rename-params" => rename_params = false,
            "--const-buffer" => const_buffer = true,
            "--const-per-site-key" => const_per_site = true,
            "--cf-mode" => {
                cf_mode = match value("--cf-mode")?.as_str() {
                    "keyed" => Mode::KeyedSwitch,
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
    let valid = protection_names();
    for name in only.iter().flatten().chain(without.iter()) {
        if !valid.iter().any(|v| v == name) {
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
        rename_mode,
        rename_reuse,
        rename_params,
        const_buffer,
        const_per_site,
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

    // The set of protection names to run (order is applied in pipeline order by
    // `build`, which walks the catalog).
    let selected: Vec<String> = match &args.only {
        Some(names) => names.clone(),
        None => {
            let mut v = Vec::new();
            for &p in DEFAULT_PROTECTIONS {
                if !args.without.iter().any(|w| w == p) {
                    v.push(p.to_owned());
                }
            }
            v
        }
    };

    let obfuscator = build(&args, &selected);

    let report = if args.verbose {
        let mut sink = |e: &ProgressEvent| match e {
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

/// Builds the obfuscator by walking the [`BuiltinProtection`] catalog in pipeline
/// order, keeping the `selected` names and applying the CLI's config flags to the
/// `rename` / `control-flow` passes.
fn build(args: &Args, selected: &[String]) -> Obfuscator {
    let mut obfuscator = Obfuscator::new();
    if let Some(seed) = args.seed {
        obfuscator = obfuscator.with_seed(seed);
    }
    for proto in BuiltinProtection::all() {
        if !selected.iter().any(|n| n == proto.name()) {
            continue;
        }
        let proto = match proto {
            BuiltinProtection::Rename(_) => BuiltinProtection::Rename(Rename {
                mode: args.rename_mode,
                rename_public: args.rename_public,
                reuse: args.rename_reuse,
                rename_params: args.rename_params,
            }),
            BuiltinProtection::ControlFlow(_) => {
                BuiltinProtection::ControlFlow(ControlFlow { mode: args.cf_mode })
            }
            BuiltinProtection::Constants(c) if args.const_buffer || args.const_per_site => {
                BuiltinProtection::Constants(Constants {
                    storage: if args.const_buffer {
                        LiteralStorage::Buffer
                    } else {
                        c.storage
                    },
                    per_site_keys: args.const_per_site || c.per_site_keys,
                    ..c
                })
            }
            other => other,
        };
        obfuscator = obfuscator.add_protection(proto);
    }
    obfuscator
}

/// `foo.dll` -> `foo.obf.dll`.
fn default_output(input: &Path) -> PathBuf {
    let stem = input.file_stem().and_then(|s| s.to_str()).unwrap_or("out");
    let ext = input.extension().and_then(|s| s.to_str()).unwrap_or("dll");
    input.with_file_name(format!("{stem}.obf.{ext}"))
}
