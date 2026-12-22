//! A deobfuscator for a made-up protector, run next to the built-in ones.
//!
//! "Acme" marks its output with an `AcmeProtectedAttribute` type and hides
//! every integer constant as `(constant ^ key) ^ key`. The deobfuscator
//! detects the marker, lets the engine's cleanup fold the constants back, and
//! removes the marker.
//!
//! ```sh
//! cargo run -p hao-deob --example custom_deobfuscator -- <input> <output>
//! ```

use std::process::ExitCode;

use hao_deob::prelude::*;

/// The Acme deobfuscator. It does module-scoped work (dropping the marker)
/// and block-scoped work (the cleanup), so it implements both hooks.
struct Acme;

const MARKER: &str = "AcmeProtectedAttribute";

impl Deobfuscator for Acme {
    fn name(&self) -> &str {
        "Acme"
    }

    fn detect(&self, module: &Module) -> Detection {
        if hao_deob::detect::has_type_named(module, MARKER) {
            Detection::Certain
        } else {
            Detection::NotDetected
        }
    }

    /// Runs once per round, over the whole module.
    fn deobfuscate(&mut self, module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
        // A `Group` runs the block hooks of its members over every method, to
        // a fixpoint. This deobfuscator is one itself, so it can be a member.
        let mut cleanup = Group::new("acme-cleanup")
            .with(AcmeConstants)
            .max_rounds(DEFAULT_MAX_ROUNDS);
        let mut changed = cleanup.deobfuscate(module, progress)?;

        let before = module.types.len();
        module.retain_types(|ty| ty.get().name != MARKER);
        let removed = before - module.types.len();
        if removed > 0 {
            progress.event(&ProgressEvent::custom(
                "acme-marker-removed",
                "removed the Acme marker type",
                removed,
            ));
            changed = true;
        }
        // `true` asks the pipeline for another round.
        Ok(changed)
    }
}

/// Folds `(constant ^ key) ^ key` back, one method at a time.
struct AcmeConstants;

impl Deobfuscator for AcmeConstants {
    fn name(&self) -> &str {
        "acme-constants"
    }

    /// The engine owns the block graph: a block hook only rewrites it and
    /// says whether it changed anything.
    fn deobfuscate_block(&self, blocks: &mut Blocks) -> bool {
        cleanup::cleanup(blocks)
    }

    /// The hook reads nothing but the blocks it is given, so a method it left
    /// alone is skipped in later rounds.
    fn block_inputs(&self) -> BlockInputs {
        BlockInputs::Blocks
    }
}

fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1);
    let (Some(input), Some(output)) = (arguments.next(), arguments.next()) else {
        eprintln!("usage: custom_deobfuscator <input> <output>");
        return ExitCode::FAILURE;
    };
    match run(&input, &output) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(input: &str, output: &str) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let module = Module::from_path_no_resolve(input)?;
    let clean =
        Pipeline::with_builtins()
            .with(Acme)
            .run_with(module, &mut |event: &ProgressEvent| {
                if let ProgressEvent::Detected { name, confidence } = event {
                    println!("detected {name} ({confidence:?})");
                }
            })?;
    clean.write_to_path(output)?;
    println!("wrote {output}");
    Ok(())
}
