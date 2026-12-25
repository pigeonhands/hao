# hao

[![crates.io](https://img.shields.io/crates/v/hao.svg)](https://crates.io/crates/hao) [![docs.rs](https://img.shields.io/docsrs/hao)](https://docs.rs/hao) [![license](https://img.shields.io/crates/l/hao.svg)](https://github.com/pigeonhands/hao)

A library for reading, editing and writing .NET assemblies in Rust.

- Loads every metadata table into a graph of shared [`Entry`] handles. Types own their
  fields, methods, properties, events, nested types and generic parameters.
- Decodes signatures and CIL method bodies. Branch targets are instruction indices and
  operands are resolved to their entries, so edits don't need manual offset fixups.
- Writes modules back out by rebuilding the metadata from scratch.
  ReadyToRun images are converted back to IL only images.
- Writes C#-like declarations (optionally with IL listings) through `CSharpWriter`.
- Supports compressed (`#~`) and uncompressed (`#-`) metadata; an Edit and Continue delta (a `#JTD`
  stream) is rejected.

## Example

Create an assembly with the [`dotnet_class!`] macro, write it to bytes, then read it back and
print the method it defines. The `managed { body { .. } }` block is the
[`managed_body!`](https://docs.rs/hao/latest/hao/macro.managed_body.html) IL language;
`bind class` finds a type and checks the members it names.

```rust
use hao::dotnet::csharp::WriteCSharp;
use hao::prelude::*;

fn main() -> hao::error::Result<()> {
    let mut module = Module::new("Demo", ModuleKind::Dll, TargetRuntime::NetCore(9));
    hao::dotnet_class! { &mut module =>
        static class "Demo".MathUtil {
            fn Sum(n: i32) -> i32 = managed {
                body {
                    let acc: i32 = 0;
                    while n > 0 { acc += n; n -= 1; }
                    return acc;
                },
            };
        }
    }?;
    let bytes = module.write()?; // or module.write_to_path("Demo.dll")

    let mut module = Module::from_bytes(&bytes)?;
    let math = hao::dotnet_class! { &mut module =>
        bind class "Demo".MathUtil { fn Sum(n: i32) -> i32; }
    }?;
    for method in &math.get().methods {
        println!("{}", method.csharp());
    }
    Ok(())
}
```

## Loading

```rust,no_run
use hao::Module;

fn main() -> hao::error::Result<()> {
    let module = Module::from_path("Example.dll")?;

    for ty in module.all_types() {
        let ty = ty.get();
        println!("{}", ty.full_name());
        for method in &ty.methods {
            println!("    {}", method.get().name);
        }
    }
    Ok(())
}
```

`Module::from_path` also resolves referenced assemblies from the module's directory and the
installed .NET shared framework. Use `Module::from_path_no_resolve` to skip that. Dependencies
are loaded without method bodies (see `PathAssemblyResolver::load_options`); call
`load_all_bodies` on one to read its code.

A module can also be loaded from bytes with `Module::from_bytes` (or `Module::from_vec`, which
keeps the buffer instead of copying it), or from a PE already parsed
with pewter via `Module::from_pe` (or `Module::from_pe_image` for a `hao::io::PEImage`), which
avoids re-parsing the PE.

## Load options

`Module::from_bytes_with_options` (and `from_path_*_with_options`) take a `ModuleLoadOptions`.
Each flag defaults to the strict, spec-faithful behaviour; the lenient ones opt into recoveries a
malformed or deliberately obfuscated assembly may need. `ModuleLoadOptions` embeds a
`MetadataLoadOptions` (`.metadata`) for the parse layer, which is also usable on its own via
`Metadata::parse_with_options` when reading raw metadata without building a `Module`.

| Option | Struct | Default | What it does and when to set it |
| --- | --- | --- | --- |
| `skip_method_bodies` | `ModuleLoadOptions` | `false` | Skip decoding IL bodies, loading only metadata — faster when you don't need code. Fill them in later with `load_all_bodies` / `load_body`. |
| `max_table_rows` | `ModuleLoadOptions` | `Some(16M)` | Reject a metadata table that declares more rows than this *before* allocating, so a corrupt or hostile row count can't force an out-of-memory abort. Lower it for small untrusted input; raise or set `None` for unusually large assemblies. |
| `strict_field_rva` | `ModuleLoadOptions` | `false` | Error when a field initializer can't be read (its size can't be determined, it lies outside the image, or the initializers would total more than 16 MiB and four times the file's size), instead of skipping that initializer and loading the rest. |
| `strict_resources` | `ModuleLoadOptions` | `false` | Error when an embedded resource's data can't be read (a bad offset or length), instead of loading that resource empty and the rest of the module as usual. |
| `strict_missing_heaps` | `MetadataLoadOptions` | `false` | Require every `#Strings`/`#Blob`/`#GUID` heap to be physically present. By default an absent heap becomes an empty one (as the runtime does), so an assembly that uses none of a heap still loads. |
| `recover_clr_header` | `MetadataLoadOptions` | `false` | When the PE's data-directory array is too short to include the CLI header (directory #14 shrunk away — a header-hiding trick), scan the image for the metadata root instead of rejecting it as non-.NET. Opt-in, since it trusts a located signature. |
| `strict_stream_bounds` | `MetadataLoadOptions` | `false` | Require every metadata stream to fit within its section's raw data. By default a stream whose declared size overruns into the section's zero-filled virtual tail (the oversized-stream / virtual-segment trick) is clamped to the bytes present (as the runtime maps it), so the image still loads. |

```rust
use hao::prelude::*;

fn load_conservatively(bytes: &[u8]) -> hao::error::Result<()> {
    // Load untrusted bytes conservatively, then read a single method's body on demand.
    let options = ModuleLoadOptions::default()
        .with_skip_method_bodies(true)
        .with_max_table_rows(Some(100_000));
    let module = Module::from_bytes_with_options(bytes, options)?;

    let method = module.find_method("Sample.Calc", "Add").unwrap();
    module.load_body(&method)?; // decode just this body, from the retained image
    Ok(())
}
```

## Patching IL

```rust,no_run
use hao::prelude::*;
use hao::prelude::well_known::{ConsoleMethod, SystemType};

fn main() -> hao::error::Result<()> {
    let mut module = Module::from_path_no_resolve("Sample.dll")?;

    let add = module.find_method("Sample.Calc", "Add").unwrap();
    add.edit_body(|body| {
        // a + b  ->  a * b: a single opcode swapped in place.
        let index = body.position(|i| i.opcode == OpCode::Add).unwrap();
        body.instructions[index] = Instruction::simple(OpCode::Mul);

        // Console.WriteLine("Add called") at the start, written as IL with the
        // macro rather than hand-assembled instructions: `il_emit!` resolves the
        // call against the module, and `insert_with` splices it in (keeping its
        // locals, labels and exception ranges).
        body.insert_with(0, |e| hao::il_emit! {
            emitter: e,
            module: &mut module,
            import { class SystemType::Console { ConsoleMethod::WriteLineStr } }
            body { Console.WriteLineStr("Add called"); },
        })
    })
    .expect("Calc.Add has a body")?;

    module.write_to_path("Sample.patched.dll")?;
    Ok(())
}
```

`import_type`/`import_method`/`import_field` reuse existing references or definitions and add new
ones when needed. `insert` and `remove` keep branch targets and exception ranges pointing at the
same instructions; `insert_with` adds the locals, labels and handlers an emitted fragment declares,
so [`il_emit!`](https://docs.rs/hao/latest/hao/macro.il_emit.html) — the
[`managed_body!`](https://docs.rs/hao/latest/hao/macro.managed_body.html) statement language aimed
at an existing body — can inject structured code. See
[`examples/patch_method.rs`](examples/patch_method.rs).

## Creating assemblies

```rust,no_run
use hao::prelude::*;
use hao::prelude::well_known::MathMethod;

fn main() -> hao::error::Result<()> {
    let mut module = Module::new("Generated", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let answer = module.add_static_class("Generated", "Answer")?;
    // Math.Max(int, int) is a well-known method — import it by identity.
    let max = module.import_well_known_method(MathMethod::MaxI32)?;

    // public static int Get(int a) => a > 0 ? Math.Max(a, 42) : 0;
    let body = Emitter::build(|e| {
        e.ldarg(0).ldc_i4(0).op(OpCode::Cgt).if_else(
            |e| {
                e.ldarg(0).ldc_i4(42).call(&max);
            },
            |e| {
                e.ldc_i4(0);
            },
        );
        e.ret();
    });
    let signature = MethodSig::new_static(TypeSig::INT32, vec![TypeSig::INT32]);
    answer.add_method(Method::public_static("Get", signature).with_body(body));
    module.write_to_path("Generated.dll")?;
    Ok(())
}
```

`TargetRuntime::NetFramework` references `mscorlib` instead, for Mono and Unity.

`il::Emitter` has a method per common instruction, including the token-bearing opcodes
(`call`, `newobj`, `ldfld`, `box_`, `unbox_any`, `isinst`, `castclass`, `ldelem`/`stelem`,
`initobj`, `ldobj`/`stobj`, `ldtoken`, `ldftn`/`ldvirtftn`, ...), constants (`ldc_i4`,
`ldc_i8`, `ldc_r4`, `ldc_r8`, `ldstr`, `ldnull`), array-literal helpers (`new_array`,
`int_array`), structured control flow (`if_else`, `if_then`, `while_loop`) and `call_native`
for calling a native function pointer. Arguments and locals take their shortest encoding.
`load_indirect` and `store_indirect` pick the `ldind.*`/`stind.*` (or `ldobj`/`stobj`) for a type.
`finish` panics on a label that was never marked; `try_finish` returns the error instead.

Exception handling is structured too. `try_catch`, `try_finally`, `try_fault` and `try_filter`
each take the protected block and its handler as closures and record the region; `throw` and
`leave` emit the instructions on their own, and `exception_handler`, `exception_finally`,
`exception_fault` and `exception_filter` record a region between labels you marked yourself:

```rust
use hao::prelude::*;

// try { risky(); } finally { cleanup(); }
fn guarded(risky: &MemberToken, cleanup: &MemberToken) -> MethodBody {
    Emitter::build(|e| {
        e.try_finally(
            |e| {
                e.call(risky);
            },
            |e| {
                e.call(cleanup);
            },
        );
        e.ret();
    })
}
```

To patch an existing method, `MethodBody::prefix` runs code at its start and `postfix` before
every return; `MethodBody::edit` batches many `insert_before`/`insert_at`/`insert_after`/
`replace`/`remove` edits against the original instruction indices and rebuilds the body once,
remapping every label. Code from `insert_before` is skipped by branches to that instruction;
code from `insert_at` is where they land.

For control-flow rewrites, `il::cfg::BlockGraph::from_body` splits a body into basic blocks
with explicit edges and exception regions; redirect edges, drop unreachable blocks, reorder
them, or remove and add exception regions (`remove_region`, `push_region`), and `to_body` lays
it back out with every branch and handler boundary recomputed. `try_to_body` also checks the
edited graph and `into_body` flattens without cloning the instructions. See
[`examples/rewrite_control_flow.rs`](examples/rewrite_control_flow.rs).

`MethodBody::disassemble` renders a body as ILAsm-style text with offsets, locals and exception
regions, and an `Instruction` displays as one line of it. `MethodBody::format_instruction` and
`format_operand` give one instruction (or just its operand) of a body as that text, with branch
targets written as `IL_xxxx` offsets or `@index` (`InstructionFormat`), and
`instruction_formatter` does so for a whole body in one pass. `MethodBody::il_offsets` gives the
byte offset each instruction is written at and `written_il_offsets` adds the size of the written
code (the offset of a label at the end of the body), `OpCode::from_name` looks an opcode up by its
mnemonic (`"ldarg.0"`), and `MethodBody::calls_with_arguments` recovers the constant arguments
of every call site.

A type is filled out with `add_field`/`add_method`/`add_property`/`add_event`/`add_nested_type`
and emptied again with `remove_field`/`remove_method`/`remove_type`. `GenericParam::new` and
`add_generic_param` author generic types and methods, and `Module::add_embedded_resource` with
`Module::embedded_resource` write and read embedded resources (`remove_resource` takes one out
by name, `remove_resource_entry` by entry). `set_accessibility` on a method, field or type
changes its declared accessibility (`MemberAccessibility`), picking the nested or top-level
visibility value for a type. `Method::with_attribute` with
`Module::corlib_attribute` adds attributes such as `[UnmanagedCallersOnly]`.
`Property::new` and `Event::new` start a property or event to wire accessors onto.
`Constant::new` encodes a `bool`, integer, float or string (and `Constant::null` a null
reference) as the value of a `const` field, an enum member, a parameter default or a property,
set with `Field::set_constant`/`Param::set_constant`/`Property::set_constant`;
`Constant::decode` reads one back as a typed `ConstantValue`.

`Module::add_type` and `add_nested_type` make the added type the declaring type of the members
it lists. To add a copy of an existing type, pass `TypeDef::deep_clone()`, which copies every
member into new entries; a plain `clone()` shares them with the original and can't be written
beside it. A type entry built by hand (member lists filled directly, then `Entry::new`) gets the
same back references from `Entry<TypeDef>::adopt_members`.

Alongside `add_static_class`, `Module::add_delegate` authors a `MulticastDelegate` subclass
(a runtime-implemented `.ctor` plus `Invoke`), and `TypeDef::new_delegate` builds the same type
standalone. `Field::public_static`/`private_static` and `Method::with_runtime_impl` round out the
builders. `Module::find_type` accepts any `TypeName` — a well-known value, a dotted `"Ns.Name"`
string or a `(namespace, name)` pair — so querying mirrors `import_type`.

Common BCL static fields have a well-known identity too. `Module::import_well_known_field`
imports one, such as `StringField::Empty` or `IntPtrField::Zero`, and
`MemberToken::well_known_field` recognizes one in IL.

Members of other loaded modules are referenced with `import_foreign_method`,
`import_foreign_type` and `import_foreign_signature`, which copy the needed type and assembly
references across. `import_foreign_custom_attribute` (and the `copy_attributes_from` convenience)
deep-imports an attribute the same way, rewriting only its constructor and copying the encoded
value blob verbatim.

## Custom attributes

```rust
use hao::prelude::*;

fn read(module: &Module, attribute: &CustomAttribute) -> hao::error::Result<()> {
    let value = attribute.decode(module)?; // fixed and named arguments
    let tag = value.fixed[0].as_str();
    let weight = value.named("Weight").and_then(|v| v.as_i64());
    println!("{tag:?} {weight:?}");
    Ok(())
}

// Build `[Foo(1, "x", Bar = 2)]` fluently and attach it while constructing a
// field (or type, property, method, ...) via the HasCustomAttributes trait.
fn tagged_field(foo_ctor: CustomAttributeCtor) -> hao::error::Result<Field> {
    let args = CustomAttributeValue::default().arg(1).arg("x").property("Bar", 2);
    Field::new(FieldFlags::Public, "value", FieldSig { ty: TypeSig::INT32 })
        .with_attribute_args(foo_ctor, &args)
    // `.with_attribute(ctor)` is the parameterless form, e.g. `[Serializable]`.
}
```

`Module::corlib_attribute` gets the constructor of a core-library attribute such as
`[UnmanagedCallersOnly]`. Enum arguments need the enum's type, so load the module with its
dependencies when an attribute uses enums from another assembly.

## Querying

`iter_types`, `iter_methods` and `iter_fields` walk a module (nested types included) lazily,
while `all_types`/`all_methods`/`all_fields` collect them. `types_with_attribute` and
`methods_with_attribute` (and the `HasCustomAttributes::has_attribute` predicate) find entries by
the attributes they carry. `find_type_by_full_name` takes a dotted name, nested types included,
and `find_nested_type`/`find_nested_type_path` look inside one type.

`Entry<TypeDef>::base_types` walks a type's loaded base types, nearest first, with the type
arguments each generic base is instantiated with (and stops if malformed metadata makes the
chain loop). `MemberRef::parent_type_args` gives the arguments of the generic instance a member
is referenced on.

## Unity and Mono

`PathAssemblyResolver::for_game(game_dir)` resolves from a Unity game's `*_Data/Managed` folder
(or a Godot .NET export's `data_*` folder) and its bundled Mono. Assemblies referencing
`mscorlib` are written the same way, and the tests run a patched .NET Framework build with Mono
when it is installed.

`PathAssemblyResolver::find_method` loads an assembly by name and finds one method in it, such as
the one a mod is about to hook. A method with overloads needs its parameter count, and the error
says which of the names was wrong:

```rust
use hao::dotnet::module::resolver::{MethodLookupError, PathAssemblyResolver};
use hao::prelude::*;

fn hit_with_damage(game: &std::path::Path) -> Result<Entry<Method>, MethodLookupError> {
    let mut resolver = PathAssemblyResolver::for_game(game);
    // `Hit(int damage)` of the class `State` nested in `Game.Player`.
    resolver.find_method("Assembly-CSharp", "Game.Player+State", "Hit", Some(1))
}
```

## C# output

```rust
use hao::dotnet::csharp::{CSharpOptions, WriteCSharp};
use hao::prelude::*;

fn print(module: &Module, method: &Entry<Method>) {
    println!("{}", module.to_csharp());
    println!("{}", method.csharp());
    println!("{}", method.get().body.as_ref().unwrap().csharp()); // IL listing

    let with_il = module.to_csharp_with(CSharpOptions { il_bodies: true, ..Default::default() });
    println!("{with_il}");
}
```

```sh
tests/fixtures/build.sh
cargo run --example dump_csharp -- tests/fixtures/out/Sample.dll --il
```

## Thread safety

Entries use `Rc<RefCell<T>>` by default. Enable the `sync` feature to use `Arc<RwLock<T>>`
instead, which makes `Module` `Send + Sync`.

## Reflection

The `reflect` feature derives [`facet::Facet`] across the modeled metadata graph, so a consumer
such as a scripting runtime can register hao's types by walking the shapes in `hao::reflect::roots`
rather than listing them. It implies `sync`, since facet can reflect `Arc`/`RwLock` but not
`Rc`/`RefCell`. bitflags sets are reflected opaquely; read their names through
[`bitflags::Flags::FLAGS`](https://docs.rs/bitflags/latest/bitflags/trait.Flags.html#associatedconstant.FLAGS). The roots also list the parameter and result types that the graph
does not reach, such as `ModuleKind`, `TargetRuntime`, `MemberAccessibility` and
`il::ManagedMethod` (with its `CallKind`).

[`facet::Facet`]: https://docs.rs/facet

## Write hooks and metadata edits

`write_with_options` takes a `WriterOptions` carrying `WriterHook`s. A hook's `on_metadata` runs
after hao assembles the metadata tables and heaps but before they are serialized, with a
`MetadataEdit` seam for edits the `Module` model can't express. Every table has a `<table>_rows()`
reader and a `<table>_rows_mut()` accessor over the raw rows, plus primitives for heap data
(`add_string_no_dedup`, `add_blob_no_dedup`, `strings_bytes`), row order (`reverse_table`,
`sort_table`) and the heavier tricks (`duplicate_last_row`, `set_advertised_row_count`,
`append_stream`, `set_sorted`). The row and column types are re-exported at `hao::dotnet`.

```rust,no_run
use hao::dotnet::{MetadataEdit, StringsStreamOffset, WriterHook, WriterOptions};
use hao::prelude::*;

fn main() -> hao::error::Result<()> {
    struct Rename;
    impl WriterHook for Rename {
        fn on_metadata(&mut self, md: &mut MetadataEdit) -> hao::error::Result<()> {
            // Point a TypeDef's name column at a freshly interned string.
            let offset = md.add_string_no_dedup("Renamed")?;
            md.type_def_rows_mut().last_mut().unwrap().name = StringsStreamOffset(offset);
            Ok(())
        }
    }

    let module = Module::from_path_no_resolve("Sample.dll")?;
    let mut hook = Rename;
    let bytes = module.write_with_options(WriterOptions::default().with_hook(&mut hook))?;
    Ok(())
}
```

When any hook is registered, the writer runs `MetadataEdit::validate` after the hooks. It catches
*accidental* corruption — heap offsets outside their heap, table indexes or coded tokens with no
such row, member run-lists (`field_list`/`method_list`/`property_list`/`event_list`) that are not
monotonic — and returns an error before writing. It deliberately permits the intentional tricks
(mismatched row counts, an unsorted `SORTED` mask, duplicate rows, decoy streams). Call
`WriterOptions::allow_malformed_metadata()` to skip it, or `with_validation(true)` to force it on a
plain write.

Two built-in hooks ship for the cheap anti-parser tricks, both runtime-legal (the CLR tolerates or
ignores them) but enough to trip naive tools:

```rust,no_run
use hao::dotnet::WriterOptions;
use hao::prelude::*;

fn main() -> hao::error::Result<()> {
    let module = Module::from_path_no_resolve("Sample.dll")?;
    let bytes = module.write_with_options(
        // Leave the runtime-sorted tables unsorted (advertising SORTED = 0), and
        // append a decoy `#Str` stream the loader ignores.
        WriterOptions::default().with_unsorted_tables().with_decoy_stream(),
    )?;
    Ok(())
}
```

See [`examples/metadata_edit.rs`](examples/metadata_edit.rs) and
[`examples/write_customization.rs`](examples/write_customization.rs).

## Preserving tokens and streams

By default a write rebuilds the metadata and reassigns every RID, so tokens can shift between input
and output. `WriterOptions::preserve()` keeps the module as close to the original as possible:

```rust,no_run
use hao::dotnet::WriterOptions;
use hao::prelude::*;

fn main() -> hao::error::Result<()> {
    let module = Module::from_path_no_resolve("Sample.dll")?;
    let bytes = module.write_with_options(WriterOptions::default().preserve())?;
    Ok(())
}
```

It does two things. It emits the primary tables in their original RID order, so a round-trip keeps
every type/method/field **token** — useful for patching tools and PDB-referenced tokens. If an edit
has made the model non-preservable (a row added or removed, members moved between types) it falls
back transparently to the normal rebuild. It also carries through any metadata **stream** hao
doesn't model — an embedded `#Pdb`, an obfuscator's private stream — which a plain write would drop.
(Note: in practice hao's plain rebuild already preserves tokens for most well-formed assemblies,
since it walks types depth-first; `preserve()` matters for assemblies whose on-disk table order
differs, and for the stream passthrough. The stream copy is byte-faithful, so a stream that encodes
heap/table offsets keeps its bytes but not its referents if the rebuild moved them.)

## Writing debug info (Portable PDB)

Attach source-line and local-name debug info to a method body as you emit it, then write a standalone
Portable PDB alongside the PE. A debugger can then step hao-built or hao-patched code:

```rust
use hao::dotnet::il::{Document, Emitter, LocalVariable, SourceSpan};
use hao::dotnet::WriterOptions;
use hao::prelude::*;

fn body_with_debug_info() -> MethodBody {
    Emitter::build(|e| {
        e.set_document(Document::new("Program.cs"));
        let start = e.label();
        let end = e.label();
        e.mark(start);
        e.sequence_point(SourceSpan { start_line: 10, start_column: 9, end_line: 10, end_column: 25 })
            .ldc_i4(42)
            .stloc(0);
        e.mark(end);
        e.sequence_point(SourceSpan { start_line: 11, start_column: 9, end_line: 11, end_column: 16 })
            .ret();
        e.local_scope(start, end, vec![LocalVariable { index: 0, name: "answer".into() }]);
    })
}

// With the body attached to one of `module`'s methods:
fn write(module: &Module) -> Result<(), Box<dyn std::error::Error>> {
    let out = module.write_with_debug(WriterOptions::default().emit_pdb("Sample.pdb"))?;
    std::fs::write("Sample.dll", &out.pe)?;
    if let Some(pdb) = out.pdb {
        std::fs::write("Sample.pdb", pdb)?;
    }
    Ok(())
}
```

`write_with_debug` returns the PE plus the PDB bytes (`None` when no method carries debug info). The
PE gains a CodeView debug-directory entry naming the `.pdb` and carrying its id, so a debugger pairs
the two. Sequence points are keyed by instruction, so editing a body keeps them attached; the writer
resolves them to IL offsets. The plain `write*` paths are unchanged and emit no PDB.

## Reading debug info (Portable PDB)

The inverse is `Module::from_bytes_with_pdb` (or `attach_pdb` on a loaded module), which reads a
standalone `.pdb` and fills each method body's `debug`, mapping sequence points and scope bounds back
from IL offsets to instruction indices:

```rust
use hao::prelude::*;

fn list_sequence_points(pe_bytes: &[u8], pdb_bytes: &[u8]) -> hao::error::Result<()> {
    let module = Module::from_bytes_with_pdb(pe_bytes, pdb_bytes, ModuleLoadOptions::default())?;
    for method in module.all_methods() {
        if let Some(debug) = method.get().body.as_ref().and_then(|b| b.debug.as_ref()) {
            // Also debug.document and debug.scopes (named locals).
            println!("{}: {} sequence points", method.get().name, debug.sequence_points.len());
        }
    }
    Ok(())
}
```

For the raw tables and heaps without a module, `PortablePdb::from_bytes` parses the `.pdb` directly.
Beyond documents, sequence points and local scopes, it surfaces every debug table a real compiler
emits — `local_constants()`, `import_scopes()`, `state_machine_methods()` (async/iterator methods),
and `custom_debug_information()`. `custom_debug_info(row)` decodes a CustomDebugInformation record's
well-known `kind` (source link, async stepping info, compilation options, …) and its raw payload.

## Strong-name signing

The `signing` feature adds strong-name signing to the write path. Parse a CAPI key blob (the raw
`sn -k` output) with `SnkKey::from_snk` and pass it through `WriterOptions`:

```rust,ignore
let key = SnkKey::from_snk(&std::fs::read("key.snk")?)?;
let signed = module.write_with_options(WriterOptions::default().with_signing_key(key))?;
```

A full key pair signs for real (the headers and section data are hashed with the algorithm the
assembly's public key names, SHA-1 by default, and the signature is stored byte-reversed in a
reserved slot; set `Assembly.public_key` to the key's `sn -p` blob); a public-only blob
delay-signs. Image-bytes hooks that edit signed content get the image re-signed. It pulls
in the `rsa`/`sha1`/`sha2` crates, so the default write path stays dependency-free.

## Native signatures

The `native` feature describes a method's compiled code as a native function:
`Method::native_signature` gives the [`native::Signature`](https://docs.rs/native) it is called
with on this platform (`this` first, as a pointer), so native code can call or hook a JIT-compiled
method with no hand-written type list. Primitives map to their native types, references (classes,
strings, arrays, `ref T`) to pointers, enums to their underlying integer, and structs to a
`native::Struct` of their instance fields, generic arguments included:

```rust,ignore
let teleport = player.get().find_method("Teleport").unwrap(); // void Teleport(Vector3, int)
let signature = teleport.get().native_signature()?; // (Pointer, {F32, F32, F32}, I32) -> Void
```

A struct is described with its managed layout, the one compiled managed code takes and returns
(not the layout a P/Invoke marshals it to). `[StructLayout]` and `[FieldOffset]` carry over:

| Declaration | Native struct |
|---|---|
| `LayoutKind.Sequential`, no object reference | the fields in order, as C lays them out |
| `LayoutKind.Sequential` holding an object reference | each field where the runtime puts it: references first, then the other fields from the largest to the smallest, then struct fields |
| `Pack = 1` to `Pack = 128` | `StructBuilder::pack`: no field aligned beyond it |
| `LayoutKind.Explicit` | each field at its `FieldOffset` (`StructBuilder::field_at`): unions, bytes no field describes, fields out of order |
| `LayoutKind.Explicit` holding an object reference | its offsets, pointer-aligned whatever its `Pack` (`StructBuilder::align`) |
| a `Size` the fields have anyway | the fields alone |
| `Int128`, `UInt128` | two `U64`, aligned to 16 bytes |

An instance method's signature carries `this_before_hidden_return`: `this` is the first argument,
and a struct returned through a hidden pointer has that pointer second (C passes it first). An
unmanaged `thiscall` function pointer is a C++ member function: on Windows it takes `this` the
same way and returns every struct through the pointer; elsewhere it is the C function with `this`
as its first argument.

What can't be described fails with `HaoError::NotNative`, which says why, instead of describing
the method wrongly: an auto-layout struct, a `Size` that makes a struct larger than its fields or
ends it short of its alignment, the hardware vectors (`Vector64<T>` to `Vector512<T>` and
`System.Numerics.Vector<T>`), a managed method on 32-bit x86, a 16-byte-aligned argument that
lands on the stack after another one, a Windows member function returning a struct small enough
for a register, vararg methods, and shared generic code. The signatures are CoreCLR's; the
[module docs](https://docs.rs/hao/latest/hao/dotnet/native_signature/index.html) say where Mono
differs.

## Documentation

The API docs are on [docs.rs](https://docs.rs/hao/latest/hao/); every item is documented, and the main
modules start with a short example. Where to start:

| | |
| --- | --- |
| [`Module`](https://docs.rs/hao/latest/hao/dotnet/module/struct.Module.html) | load, create, import into and write a module |
| [`dotnet::entries`](https://docs.rs/hao/latest/hao/dotnet/entries/index.html) | types, methods, fields and the other entries, as [`Entry`] handles; well-known types and methods |
| [`dotnet::signature`](https://docs.rs/hao/latest/hao/dotnet/signature/index.html) | type and method signatures |
| [`dotnet::il`](https://docs.rs/hao/latest/hao/dotnet/il/index.html) | method bodies, instructions, the `Emitter` and control-flow graphs (`il::cfg`) |
| [`dotnet::csharp`](https://docs.rs/hao/latest/hao/dotnet/csharp/index.html) | C#-like output |
| [`prelude`](https://docs.rs/hao/latest/hao/prelude/index.html) | the common imports |
| [`dotnet::md`](https://docs.rs/hao/latest/hao/dotnet/md/index.html) | the raw metadata tables and heaps, if you need them |

Features: `sync` (see [Thread safety](#thread-safety)), `reflect` (see [Reflection](#reflection)),
`signing` (see [Strong-name signing](#strong-name-signing)), `native` (see
[Native signatures](#native-signatures)) and `testing`, which adds
`hao::testing` for tests that run written assemblies under the installed `dotnet`
(`run_under_dotnet`, `runtimeconfig_json`, `dotnet_available`); enable it in dev-dependencies.

## Tests

The tests build `tests/fixtures/Sample` with the dotnet SDK and run the rewritten assemblies with
it. Tests that need the sample are skipped when the SDK is not installed. The ignored tests
load and rewrite every assembly in the installed shared framework:

```sh
cargo test --release -- --include-ignored
```

[`Entry`]: https://docs.rs/hao/latest/hao/dotnet/entries/struct.Entry.html
