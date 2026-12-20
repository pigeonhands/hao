# hao fuzz targets

Coverage-guided fuzzing of the `hao` reader/writer with
[`cargo-fuzz`](https://github.com/rust-fuzz/cargo-fuzz) (nightly + libFuzzer).
This crate is detached from the main workspace, so a plain `cargo build`/`test`
never touches it.

## Targets

- **`parse_module`** — `Module::from_bytes`: the metadata reader must reject
  malformed input with an error, never panic.
- **`roundtrip_module`** — parse → `write` → parse: the read/write path stays
  closed on anything the reader accepts.
- **`parse_pe`** — `io::PEFile::parse`: the low-level PE parser must not panic on
  bad offsets, sizes, or section math.
- **`metadata`** — the fuzzer's bytes become the metadata region of an otherwise
  well-formed assembly (`hao_roundtrip::fuzz::metadata`), so mutations reach the
  table, heap, signature and method-body readers instead of being rejected at the
  PE layer. The reader must return an error, never panic.

## Running

```sh
# Always disable leak detection (see below).
ASAN_OPTIONS=detect_leaks=0 \
  cargo +nightly fuzz run parse_module -- -detect_leaks=0 -rss_limit_mb=4096
```

Seed a corpus from real assemblies for faster coverage, e.g. copy a few framework
DLLs into `corpus/parse_module/` first.

### Leak detection must be off

hao's object model is a graph of `Rc<RefCell<…>>` entries, and .NET metadata is
inherently cyclic, so a loaded `Module` is reported as "leaked" by
LeakSanitizer at exit. That is a property of the data model, not a bug — these
targets look for **panics**, not leaks. `ASAN_OPTIONS=detect_leaks=0` is required
or every successful parse is flagged.

## In-tree regression guard

`../tests/reader_robustness.rs` replays the same reader entry points over crafted
malformed inputs (truncations, bit-flips, absurd headers) on **stable** Rust with
no fixtures, so the no-panic invariant is checked by the normal test suite even
without a fuzzing run.
