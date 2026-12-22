//! Deobfuscates an assembly and says what was done.
//!
//! ```sh
//! cargo run -p hao-deob --example deobfuscate -- <input> <output>
//! ```

use std::process::ExitCode;

use hao::Module;
use hao_deob::{Pipeline, ProgressEvent};

fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1);
    let (Some(input), Some(output)) = (arguments.next(), arguments.next()) else {
        eprintln!("usage: deobfuscate <input> <output>");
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

fn run(input: &str, output: &str) -> Result<(), Box<dyn std::error::Error>> {
    // The deobfuscators work off the module's own metadata, so the assemblies
    // it references don't have to be found.
    let module = Module::from_path_no_resolve(input)?;

    let mut pipeline = Pipeline::with_builtins();
    for detection in pipeline.detect(&module) {
        println!("detected {} ({:?})", detection.name, detection.confidence);
    }

    // `run_reporting` hands the module back even when a deobfuscator fails.
    let outcome = pipeline.run_reporting(module, &mut |event: &ProgressEvent| match event {
        ProgressEvent::AssemblyUnpacked { layers } => println!("unpacked {layers} layer(s)"),
        ProgressEvent::StringsDecrypted { count } => println!("decrypted {count} constant(s)"),
        ProgressEvent::MethodsDevirtualized { count } => {
            println!("devirtualized {count} method(s)")
        }
        ProgressEvent::Custom { description, .. } => println!("{description}"),
        ProgressEvent::Begin { .. }
        | ProgressEvent::Detected { .. }
        | ProgressEvent::DeobfuscateBegin { .. }
        | ProgressEvent::DeobfuscateEnd { .. }
        | ProgressEvent::End => {}
    });
    println!(
        "{} round(s), ran: {}",
        outcome.report.rounds,
        outcome.report.ran.join(", ")
    );
    if let Some(error) = &outcome.error {
        println!("stopped early: {error}");
    }

    outcome.module.write_to_path(output)?;
    println!("wrote {output}");
    Ok(())
}
