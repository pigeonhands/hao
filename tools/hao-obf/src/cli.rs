//! Command-line argument parsing and obfuscator construction for the `hao-obf`
//! binary, kept apart from the thin `main` driver.

use std::path::PathBuf;

use hao_obf::pipeline::Protection;
use hao_obf::protections::anti_tamper::AntiTamper;
use hao_obf::protections::constants::{Constants, LiteralStorage};
use hao_obf::protections::controlflow::{ControlFlow, Mode};
use hao_obf::protections::reference_proxy::{ProxyMode, ReferenceProxy};
use hao_obf::protections::rename::{NameMode, Rename};
use hao_obf::protections::tamper::TamperAction;
use hao_obf::protections::typescramble::{Aggression, TypeScramble};
use hao_obf::{BuiltinProtection, Obfuscator, Scope};

#[cfg(feature = "integrity")]
use hao_obf::protections::integrity::Integrity;

/// The write-time metadata-trick names `--meta-tricks` accepts, each mapping to
/// an [`Obfuscator`] write-side builder.
const META_TRICKS: &[&str] = &[
    "unsorted-tables",
    "decoy-stream",
    "shadow-heap",
    "shrink-data-directories",
];

/// The parsed command line.
pub struct Args {
    pub input: PathBuf,
    pub output: Option<PathBuf>,
    pub seed: Option<u64>,
    pub only: Option<Vec<String>>,
    pub without: Vec<String>,
    pub rename_public: bool,
    pub rename_mode: NameMode,
    pub rename_reuse: bool,
    pub rename_params: bool,
    pub const_buffer: bool,
    pub const_per_site: bool,
    pub cf_mode: Mode,
    pub arith_depth: Option<u32>,
    pub proxy_mode: Option<ProxyMode>,
    pub ts_level: Option<Aggression>,
    pub tamper_action: Option<TamperAction>,
    pub vm_scope: Option<Vec<String>>,
    pub meta_tricks: Vec<String>,
    pub symbols: Option<PathBuf>,
    pub verbose: bool,
    #[cfg(feature = "signing")]
    pub signing_key: Option<hao::dotnet::SnkKey>,
}

/// Every protection's CLI name, in pipeline order, from the reflected
/// [`BuiltinProtection`] catalog — the single source of truth.
pub fn protection_names() -> Vec<String> {
    BuiltinProtection::all()
        .iter()
        .map(|p| p.name().to_owned())
        .collect()
}

/// The default protection set when no `--only` is given: the names of
/// [`BuiltinProtection::default_set`], the library's recommended default-on
/// subset. Derived from the catalog so the CLI and the library can never drift.
pub fn default_selection() -> Vec<String> {
    BuiltinProtection::default_set()
        .iter()
        .map(|p| p.name().to_owned())
        .collect()
}

pub fn help() -> String {
    let sign = if cfg!(feature = "signing") {
        "\n        --sign <snk>       Strong-name sign the output with a full SNK file"
    } else {
        ""
    };
    format!(
        "\
hao-obf — obfuscate a .NET assembly

USAGE:
    hao-obf [OPTIONS] <input>

OPTIONS:
    -o, --output <path>    Output assembly (default: <input> + \".obf\")
        --seed <n>         Run seed (decimal or 0x-hex)
        --only <list>      Comma-separated protections to run (default: recommended set)
        --without <list>   Protections to leave out of the --only list or default set
        --rename-public    Also rename externally-visible members
        --rename-mode <m>  Rename style: short (default), sequential or confusable
        --rename-reuse     Reuse token-equal member names across types
        --no-rename-params Keep original parameter names (default: rename them)
        --const-buffer     Pack encrypted literals into one FieldRVA byte[] buffer
        --const-per-site-key  Give each literal site its own decryption key
        --cf-mode <m>      Control-flow mode: keyed (default), switch or jump
        --arith-depth <n>  Max add/sub/xor steps per mutated integer literal
        --proxy-mode <m>   Reference-proxy mode: forwarder or delegate (default)
        --ts-level <l>     TypeScramble level: conservative, moderate (default), aggressive or max
        --tamper-action <a>  Tamper response: exit[:code] (default exit:0) or failfast[:msg]
        --vm-scope <list>  Method names to virtualize (required to run `vm`)
        --meta-tricks <list>  Write-time metadata tricks: {tricks}{sign}
        --symbols <path>   Write the rename symbol map to this file
    -v, --verbose          Print each protection as it runs
    -h, --help             Show this help

PROTECTIONS: {all}
DEFAULT (no --only): {default}",
        tricks = META_TRICKS.join(", "),
        sign = sign,
        all = protection_names().join(", "),
        default = default_selection().join(", "),
    )
}

/// Splits a comma-separated list, trimming and dropping empty entries.
fn split_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty())
        .collect()
}

/// Parses `exit[:code]` / `failfast[:msg]` into a [`TamperAction`].
fn parse_tamper_action(value: &str) -> Result<TamperAction, String> {
    let (kind, rest) = match value.split_once(':') {
        Some((kind, rest)) => (kind, Some(rest)),
        None => (value, None),
    };
    match kind {
        "exit" => {
            let code = match rest {
                Some(code) => code
                    .parse()
                    .map_err(|_| format!("invalid --tamper-action exit code: {code}"))?,
                None => 0,
            };
            Ok(TamperAction::Exit(code))
        }
        "failfast" => Ok(TamperAction::FailFast(rest.map(str::to_owned))),
        other => Err(format!("invalid --tamper-action: {other}")),
    }
}

pub fn parse(raw: Vec<String>) -> Result<Args, String> {
    let (mut input, mut output, mut seed) = (None, None, None);
    let (mut only, mut without) = (None, Vec::new());
    let (mut rename_public, mut cf_mode, mut symbols, mut verbose) =
        (false, Mode::KeyedSwitch, None, false);
    let (mut rename_mode, mut rename_reuse, mut rename_params) = (NameMode::Short, false, true);
    let mut const_buffer = false;
    let mut const_per_site = false;
    let mut arith_depth = None;
    let mut proxy_mode = None;
    let mut ts_level = None;
    let mut tamper_action = None;
    let mut vm_scope = None;
    let mut meta_tricks = Vec::new();
    #[cfg(feature = "signing")]
    let mut signing_key = None;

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
            "--arith-depth" => {
                let v = value("--arith-depth")?;
                arith_depth = Some(
                    v.parse()
                        .map_err(|_| format!("invalid --arith-depth: {v}"))?,
                );
            }
            "--proxy-mode" => {
                proxy_mode = Some(match value("--proxy-mode")?.as_str() {
                    "forwarder" => ProxyMode::Forwarder,
                    "delegate" => ProxyMode::Delegate,
                    other => return Err(format!("invalid --proxy-mode: {other}")),
                });
            }
            "--ts-level" => {
                ts_level = Some(match value("--ts-level")?.as_str() {
                    "conservative" => Aggression::Conservative,
                    "moderate" => Aggression::Moderate,
                    "aggressive" => Aggression::Aggressive,
                    "max" => Aggression::Max,
                    other => return Err(format!("invalid --ts-level: {other}")),
                });
            }
            "--tamper-action" => {
                tamper_action = Some(parse_tamper_action(&value("--tamper-action")?)?);
            }
            "--vm-scope" => vm_scope = Some(split_list(&value("--vm-scope")?)),
            "--meta-tricks" => {
                let names = split_list(&value("--meta-tricks")?);
                for name in &names {
                    if !META_TRICKS.contains(&name.as_str()) {
                        return Err(format!("unknown metadata trick: {name}"));
                    }
                }
                meta_tricks = names;
            }
            #[cfg(feature = "signing")]
            "--sign" => {
                let path = PathBuf::from(value("--sign")?);
                let snk = std::fs::read(&path)
                    .map_err(|e| format!("reading --sign key {}: {e}", path.display()))?;
                let key = hao::dotnet::SnkKey::from_snk(&snk)
                    .map_err(|e| format!("invalid --sign key {}: {e}", path.display()))?;
                signing_key = Some(key);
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
        arith_depth,
        proxy_mode,
        ts_level,
        tamper_action,
        vm_scope,
        meta_tricks,
        symbols,
        verbose,
        #[cfg(feature = "signing")]
        signing_key,
    })
}

/// The protection names to run: the `--only` list, else the default set, minus
/// anything in `--without`.
pub fn selected_protections(args: &Args) -> Vec<String> {
    let mut selected = args.only.clone().unwrap_or_else(default_selection);
    selected.retain(|name| !args.without.contains(name));
    selected
}

/// Refuses an unscoped `vm` selection. `vm` virtualizes every method in scope,
/// so without a `--vm-scope` it would virtualize the whole module, against the
/// crate's guidance.
pub fn ensure_vm_scoped(args: &Args, selected: &[String]) -> Result<(), String> {
    if selected.iter().any(|n| n == "vm") && args.vm_scope.is_none() {
        return Err("`vm` virtualizes every method in scope; restrict it with \
                    `--vm-scope <name,...>` (comma-separated method names)"
            .into());
    }
    Ok(())
}

/// Builds the obfuscator by walking the [`BuiltinProtection`] catalog in pipeline
/// order, keeping the `selected` names and applying the CLI's config flags.
///
/// The `vm` pass is registered against the `--vm-scope` methods (the caller
/// refuses `vm` without a scope); the write-time metadata tricks and strong-name
/// signing are configured on the obfuscator itself.
pub fn build(args: &Args, selected: &[String]) -> Obfuscator {
    let mut obfuscator = Obfuscator::new();
    if let Some(seed) = args.seed {
        obfuscator = obfuscator.with_seed(seed);
    }
    for proto in BuiltinProtection::all() {
        if !selected.iter().any(|n| n == proto.name()) {
            continue;
        }
        let is_vm = matches!(proto, BuiltinProtection::Vm(_));
        let proto = configure(proto, args);
        if is_vm {
            let names = args.vm_scope.clone().unwrap_or_default();
            let scope = Scope::matching(move |m| names.iter().any(|n| n == &m.get().name));
            obfuscator = obfuscator.add_protection_for(proto, scope);
        } else {
            obfuscator = obfuscator.add_protection(proto);
        }
    }

    for trick in &args.meta_tricks {
        obfuscator = match trick.as_str() {
            "unsorted-tables" => obfuscator.with_unsorted_tables(),
            "decoy-stream" => obfuscator.with_decoy_stream(),
            "shadow-heap" => obfuscator.with_shadow_heap(),
            "shrink-data-directories" => obfuscator.with_shrink_data_directories(),
            // `parse` rejects any other name.
            unknown => unreachable!("unvalidated metadata trick: {unknown}"),
        };
    }

    #[cfg(feature = "signing")]
    if let Some(key) = &args.signing_key {
        obfuscator = obfuscator.with_signing_key(key.clone());
    }

    obfuscator
}

/// Applies the CLI's per-pass config flags to one catalog entry, leaving entries
/// without a matching flag at their default configuration.
fn configure(proto: BuiltinProtection, args: &Args) -> BuiltinProtection {
    use BuiltinProtection as B;
    match proto {
        B::Rename(_) => B::Rename(Rename {
            mode: args.rename_mode,
            rename_public: args.rename_public,
            reuse: args.rename_reuse,
            rename_params: args.rename_params,
        }),
        B::ControlFlow(_) => B::ControlFlow(ControlFlow { mode: args.cf_mode }),
        B::Constants(c) if args.const_buffer || args.const_per_site => B::Constants(Constants {
            storage: if args.const_buffer {
                LiteralStorage::Buffer
            } else {
                c.storage
            },
            per_site_keys: args.const_per_site || c.per_site_keys,
            ..c
        }),
        B::Arithmetic(a) => match args.arith_depth {
            Some(depth) => B::Arithmetic(a.max_depth(depth)),
            None => B::Arithmetic(a),
        },
        B::ReferenceProxy(_) if args.proxy_mode.is_some() => B::ReferenceProxy(ReferenceProxy {
            mode: args.proxy_mode.unwrap(),
        }),
        B::TypeScramble(_) if args.ts_level.is_some() => {
            B::TypeScramble(TypeScramble::with_level(args.ts_level.unwrap()))
        }
        B::AntiTamper(_) if args.tamper_action.is_some() => {
            B::AntiTamper(AntiTamper::new().on_tamper(args.tamper_action.clone().unwrap()))
        }
        #[cfg(feature = "integrity")]
        B::Integrity(_) if args.tamper_action.is_some() => {
            B::Integrity(Integrity::new().on_tamper(args.tamper_action.clone().unwrap()))
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::{build, default_selection, ensure_vm_scoped, parse, selected_protections, Args};
    use hao::dotnet::il::Const;
    use hao::prelude::*;
    use hao_obf::protections::reference_proxy::ProxyMode;
    use hao_obf::protections::tamper::TamperAction;
    use hao_obf::protections::typescramble::Aggression;
    use hao_obf::BuiltinProtection;

    fn args(raw: &[&str]) -> Args {
        let mut v: Vec<String> = raw.iter().map(|s| s.to_string()).collect();
        v.push("in.dll".to_string());
        parse(v).expect("parse")
    }

    /// The CLI's default selection is exactly the library's `default_set`, so the
    /// two cannot drift (both derive from the one catalog).
    #[test]
    fn cli_default_equals_library_default() {
        let library: Vec<String> = BuiltinProtection::default_set()
            .iter()
            .map(|p| hao_obf::pipeline::Protection::name(p).to_owned())
            .collect();
        assert_eq!(default_selection(), library);
    }

    #[test]
    fn default_selection_drops_excluded() {
        let selected = selected_protections(&args(&["--without", "rename"]));
        assert!(!selected.iter().any(|n| n == "rename"));
        assert!(selected.iter().any(|n| n == "constants"));
    }

    #[test]
    fn only_overrides_the_default_set() {
        let selected = selected_protections(&args(&["--only", "rename"]));
        assert_eq!(selected, vec!["rename".to_owned()]);
    }

    #[test]
    fn without_also_narrows_an_only_list() {
        let selected = selected_protections(&args(&[
            "--only",
            "rename,constants",
            "--without",
            "constants",
        ]));
        assert_eq!(selected, vec!["rename".to_owned()]);
    }

    #[test]
    fn vm_without_a_scope_is_refused() {
        let a = args(&["--only", "vm"]);
        let selected = selected_protections(&a);
        assert!(ensure_vm_scoped(&a, &selected).is_err());

        let a = args(&["--only", "vm", "--vm-scope", "Compute,Helper"]);
        let selected = selected_protections(&a);
        assert!(ensure_vm_scoped(&a, &selected).is_ok());
    }

    #[test]
    fn new_flags_parse() {
        let a = args(&[
            "--arith-depth",
            "7",
            "--proxy-mode",
            "forwarder",
            "--ts-level",
            "max",
            "--tamper-action",
            "failfast:boom",
            "--meta-tricks",
            "shadow-heap,decoy-stream",
        ]);
        assert_eq!(a.arith_depth, Some(7));
        assert_eq!(a.proxy_mode, Some(ProxyMode::Forwarder));
        assert_eq!(a.ts_level, Some(Aggression::Max));
        assert!(
            matches!(a.tamper_action, Some(TamperAction::FailFast(Some(ref m))) if m == "boom")
        );
        assert_eq!(a.meta_tricks, vec!["shadow-heap", "decoy-stream"]);
    }

    #[test]
    fn tamper_action_exit_code() {
        let a = args(&["--tamper-action", "exit:3"]);
        assert!(matches!(a.tamper_action, Some(TamperAction::Exit(3))));
        let a = args(&["--tamper-action", "exit"]);
        assert!(matches!(a.tamper_action, Some(TamperAction::Exit(0))));
    }

    #[test]
    fn bad_values_are_rejected() {
        let one = |s: &str| {
            let mut v: Vec<String> = s.split(' ').map(str::to_string).collect();
            v.push("in.dll".to_string());
            v
        };
        assert!(parse(one("--ts-level nope")).is_err());
        assert!(parse(one("--proxy-mode nope")).is_err());
        assert!(parse(one("--tamper-action boom")).is_err());
        assert!(parse(one("--arith-depth xx")).is_err());
        assert!(parse(one("--meta-tricks not-a-trick")).is_err());
    }

    /// `--arith-depth` flows through `build` into the arithmetic pass: a depth of
    /// 1 produces single-step chains (`ldc base; ldc k; op`), three instructions.
    #[test]
    fn arith_depth_flag_reaches_the_pass() {
        let mut module = Module::new("Cli", ModuleKind::Dll, TargetRuntime::NetCore(9));
        let holder = module.add_static_class("Cli", "Holder").unwrap();
        holder.add_method(
            Method::public_static("Get", MethodSig::new_static(TypeSig::INT32, vec![])).with_body(
                Emitter::build(|e| {
                    e.ldc_i4(1234);
                    e.ret();
                }),
            ),
        );

        let a = args(&["--only", "arithmetic", "--arith-depth", "1"]);
        let selected = selected_protections(&a);
        build(&a, &selected).obfuscate(&mut module).unwrap();

        let get = module.find_method("Cli.Holder", "Get").unwrap();
        let body = get.get().body.clone().unwrap();
        // ldc base; ldc k; <op>; ret  →  four instructions, the literal gone.
        assert_eq!(body.instructions.len(), 4, "depth-1 chain plus ret");
        assert!(
            !body
                .instructions
                .iter()
                .any(|i| i.const_value() == Some(Const::I4(1234))),
            "the literal is mutated away"
        );
    }
}
