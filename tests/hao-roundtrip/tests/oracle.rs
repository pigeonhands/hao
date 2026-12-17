//! Read-equivalence oracle: hao's parse vs Microsoft's `System.Reflection.Metadata`.
//!
//! [`hao_matches_oracle_golden`] runs on a plain offline `cargo test`, diffing
//! hao's dump of each in-code fixture against the committed golden. The golden
//! was produced by the SRM tool; [`oracle_golden_matches_srm`] (needs the dotnet
//! SDK) re-derives it to prove it hasn't drifted, and regenerates it under
//! `HAO_UPDATE_GOLDENS=1`.

use std::path::PathBuf;

use hao_roundtrip::oracle;

/// hao's parse of each fixture matches the committed (SRM-derived) golden.
#[test]
fn hao_matches_oracle_golden() {
    let mut missing = Vec::new();
    for (name, bytes) in oracle::fixtures() {
        let Some(mut golden) = oracle::golden(name) else {
            missing.push(name);
            continue;
        };
        golden.canonicalize();
        let module = hao::Module::from_bytes(&bytes).expect("load fixture");
        let got = oracle::dump(&module);
        assert_eq!(
            got, golden,
            "hao's dump of `{name}` differs from the golden"
        );
    }
    assert!(
        missing.is_empty(),
        "missing goldens for {missing:?}; regenerate with \
         `HAO_UPDATE_GOLDENS=1 cargo test -p hao-roundtrip --test oracle \
         -- --ignored oracle_golden_matches_srm`",
    );
}

/// Each committed golden still equals Microsoft's SRM reading of the fixture.
/// With `HAO_UPDATE_GOLDENS=1`, (re)writes the goldens instead of asserting.
#[test]
#[ignore = "needs the dotnet SDK; run explicitly with --ignored"]
fn oracle_golden_matches_srm() {
    let scratch = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("srmdump");
    let update = std::env::var_os("HAO_UPDATE_GOLDENS").is_some();

    let mut checked = 0;
    for (name, bytes) in oracle::fixtures() {
        let Some(mut srm) = oracle::srmdump(&bytes, &scratch) else {
            eprintln!("dotnet/srmdump unavailable; skipping");
            return;
        };
        srm.canonicalize();

        if update {
            std::fs::create_dir_all(oracle::goldens_dir()).unwrap();
            let path = oracle::goldens_dir().join(format!("{name}.json"));
            let json = serde_json::to_string_pretty(&srm).unwrap();
            std::fs::write(&path, json + "\n").unwrap();
            eprintln!("wrote golden {}", path.display());
        } else {
            let mut golden =
                oracle::golden(name).unwrap_or_else(|| panic!("no golden for `{name}`"));
            golden.canonicalize();
            assert_eq!(
                srm, golden,
                "the committed golden for `{name}` is stale vs SRM"
            );
        }
        checked += 1;
    }
    eprintln!("oracle: {checked} fixtures cross-checked against SRM");
}
