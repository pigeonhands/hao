//! A custom deobfuscator reports events outside the built-in set as
//! `ProgressEvent::Custom`, and a progress sink receives them in order.

use hao::prelude::{ModuleKind, TargetRuntime};
use hao_deob::prelude::*;

struct KeyFinder;

impl Deobfuscator for KeyFinder {
    fn name(&self) -> &str {
        "KeyFinder"
    }

    fn detect(&self, _module: &Module) -> Detection {
        Detection::Certain
    }

    fn deobfuscate(&mut self, _module: &mut Module, progress: &mut dyn Progress) -> Result<bool> {
        progress.event(&ProgressEvent::custom(
            "keys-recovered",
            "decryption keys recovered",
            3,
        ));
        progress.event(&ProgressEvent::custom("key", "first key", "0xC0FFEE"));
        progress.event(&ProgressEvent::custom(
            "checked",
            "integrity check removed",
            (),
        ));
        Ok(false)
    }
}

#[test]
fn custom_events_reach_the_sink() {
    let module = Module::new("P", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let mut seen = Vec::new();
    Pipeline::new()
        .with(KeyFinder)
        .run_with(module, &mut |e: &ProgressEvent| {
            if let ProgressEvent::Custom {
                kind,
                description,
                value,
            } = e
            {
                seen.push((kind.clone(), description.clone(), value.clone()));
            }
        })
        .unwrap();
    // The pipeline re-runs a deobfuscator while it reports change; this one
    // reports none, so it runs once.
    assert_eq!(
        seen,
        [
            (
                "keys-recovered".to_owned(),
                "decryption keys recovered".to_owned(),
                ProgressEventValue::Int(3)
            ),
            (
                "key".to_owned(),
                "first key".to_owned(),
                ProgressEventValue::String("0xC0FFEE".into())
            ),
            (
                "checked".to_owned(),
                "integrity check removed".to_owned(),
                ProgressEventValue::None
            ),
        ]
    );
    assert_eq!(ProgressEventValue::Int(3).to_string(), "3");
}
