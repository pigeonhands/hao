//! A read-equivalence oracle: cross-check hao's parse against Microsoft's
//! canonical reader, `System.Reflection.Metadata` (SRM).
//!
//! The companion `srmdump/` C# tool emits a [canonical JSON dump](OracleDump) of
//! a module's type/field/method graph using SRM. That JSON is committed as a
//! *golden* under `goldens/`. Two tests use it:
//!
//! * [`dump`] produces the **same** schema from hao's model; the fast default
//!   test asserts hao's dump equals the committed golden, so a plain `cargo test`
//!   needs no `dotnet`.
//! * an `#[ignore]`d test re-runs [`srmdump`] (needs the SDK) to prove the golden
//!   still matches SRM — regenerating it under `HAO_UPDATE_GOLDENS=1`.
//!
//! Fixtures are built in code with hao's own writer (never committed binaries,
//! per the crate docs), so each golden is reproducible: hao's writer is
//! deterministic, so SRM's reading of the fixture is stable.

use std::path::{Path, PathBuf};
use std::process::Command;

use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use serde::{Deserialize, Serialize};

/// A module's type graph, reduced to the fields two independent readers can
/// agree on exactly. Types are identified by [full name](TypeDef::full_name)
/// (so nested types, joined with `/`, stay distinct) and every collection is
/// sorted, so the comparison ignores row order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OracleDump {
    /// The module's name (`ModuleDef.Name`).
    pub module: String,
    /// Every `TypeDef` except the `<Module>` global pseudo-type, sorted by name.
    pub types: Vec<OracleType>,
}

/// One `TypeDef`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct OracleType {
    /// Namespace-qualified name; nested types are `Parent/Child`.
    pub full_name: String,
    /// `TypeAttributes` bits.
    pub attributes: u32,
    /// Full name of the base type, or `None` for `System.Object`/interfaces.
    pub base_type: Option<String>,
    /// Fields, sorted by name.
    pub fields: Vec<OracleField>,
    /// Methods, sorted by name then parameter count.
    pub methods: Vec<OracleMethod>,
}

/// One `Field` row.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct OracleField {
    /// Field name.
    pub name: String,
    /// `FieldAttributes` bits.
    pub attributes: u32,
}

/// One `MethodDef` row.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct OracleMethod {
    /// Method name.
    pub name: String,
    /// Number of signature parameters (not counting `this`).
    pub parameter_count: u32,
    /// `MethodAttributes` bits.
    pub attributes: u32,
    /// `MethodImplAttributes` bits.
    pub impl_attributes: u32,
}

impl OracleDump {
    /// Sorts every collection into one canonical order, so two dumps compare
    /// equal no matter what row order their reader emitted. Applied to [`dump`]'s
    /// output and to goldens/SRM output before comparison.
    pub fn canonicalize(&mut self) {
        for ty in &mut self.types {
            ty.fields.sort();
            ty.methods.sort();
        }
        self.types.sort();
    }
}

/// hao's canonical dump of `module`, in the same schema the SRM tool emits.
pub fn dump(module: &Module) -> OracleDump {
    let types: Vec<OracleType> = module
        .all_types()
        .iter()
        .filter_map(|ty| {
            let ty = ty.get();
            if ty.name == "<Module>" {
                return None;
            }
            let fields: Vec<OracleField> = ty
                .fields
                .iter()
                .map(|f| {
                    let f = f.get();
                    OracleField {
                        name: f.name.clone(),
                        attributes: u32::from(f.flags.bits()),
                    }
                })
                .collect();
            let methods: Vec<OracleMethod> = ty
                .methods
                .iter()
                .map(|m| {
                    let m = m.get();
                    OracleMethod {
                        name: m.name.clone(),
                        parameter_count: m.signature.params.len() as u32,
                        attributes: u32::from(m.flags.bits()),
                        impl_attributes: u32::from(m.impl_flags.bits()),
                    }
                })
                .collect();
            Some(OracleType {
                full_name: ty.full_name(),
                attributes: ty.flags.bits(),
                base_type: ty.extends.as_ref().map(|e| e.full_name()),
                fields,
                methods,
            })
        })
        .collect();
    let mut dump = OracleDump {
        module: module.name(),
        types,
    };
    dump.canonicalize();
    dump
}

/// The fixtures the oracle covers: `(name, image bytes)`, each built in code so
/// nothing binary is committed. The `name` keys the golden file.
pub fn fixtures() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("minimal", minimal_fixture().write().expect("write minimal")),
        ("rich", rich_fixture().write().expect("write rich")),
    ]
}

/// An almost-empty module: one public class deriving from `Object`, nothing else.
fn minimal_fixture() -> Module {
    let mut module = Module::new("Minimal", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Sample",
        "Empty",
        Some(object),
    ));
    module
}

/// A richer module exercising fields (instance/static), methods with and without
/// parameters, and a nested type.
fn rich_fixture() -> Module {
    let mut module = Module::new("Oracle", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();

    let widget = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Oracle",
        "Widget",
        Some(object.clone()),
    ));
    widget.add_field(Field::new(
        FieldFlags::Private,
        "count",
        FieldSig::new(TypeSig::INT32),
    ));
    widget.add_field(Field::public_static(
        "Label",
        FieldSig::new(TypeSig::STRING),
    ));
    widget.add_method(
        Method::public_static("Reset", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.ret();
            }),
        ),
    );
    widget.add_method(
        Method::new(
            MethodFlags::Public | MethodFlags::HideBySig,
            "Configure",
            MethodSig::new_instance(TypeSig::VOID, vec![TypeSig::INT32]),
        )
        .with_body(Emitter::build(|e| {
            e.ret();
        })),
    );
    widget.add_nested_type(TypeDef::new(
        TypeAttributes::NestedPublic,
        "",
        "Inner",
        Some(object.clone()),
    ));

    let gadget = module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "Oracle",
        "Gadget",
        Some(object),
    ));
    gadget.add_method(
        Method::public_static("Spin", MethodSig::new_static(TypeSig::VOID, vec![])).with_body(
            Emitter::build(|e| {
                e.ret();
            }),
        ),
    );

    module
}

/// The directory holding the committed golden JSON files.
pub fn goldens_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("goldens")
}

/// The committed golden for `name`, parsed, or `None` if it isn't committed yet.
pub fn golden(name: &str) -> Option<OracleDump> {
    let path = goldens_dir().join(format!("{name}.json"));
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Runs the `srmdump` C# tool on `image`, returning SRM's dump, or `None` when
/// the SDK/tool is unavailable (so callers can skip rather than fail).
///
/// The tool writes JSON to a file argument (not stdout) so `dotnet run`'s build
/// chatter can't corrupt the payload.
pub fn srmdump(image: &[u8], scratch: &Path) -> Option<OracleDump> {
    std::fs::create_dir_all(scratch).ok()?;
    let input = scratch.join("input.dll");
    let output = scratch.join("srm.json");
    std::fs::write(&input, image).ok()?;

    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("srmdump");
    let status = Command::new("dotnet")
        .args(["run", "-c", "Release", "--verbosity", "quiet", "--project"])
        .arg(&project)
        .arg("--")
        .arg(&input)
        .arg(&output)
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    let text = std::fs::read_to_string(&output).ok()?;
    serde_json::from_str(&text).ok()
}

/// A standalone Portable PDB's documents and per-method sequence points, the
/// slice of debug metadata hao's writer emits and SRM reads back, for a
/// cross-check. See [`pdbdump`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PdbDump {
    /// Every Document row's name, sorted.
    pub documents: Vec<String>,
    /// Every method with sequence points, sorted by MethodDef RID.
    pub methods: Vec<PdbMethod>,
    /// StateMachineMethod rows (async/iterator methods), sorted.
    #[serde(default)]
    pub state_machine_methods: Vec<PdbStateMachineMethod>,
    /// CustomDebugInformation rows, sorted by kind then length.
    #[serde(default)]
    pub custom_debug_info: Vec<PdbCustomDebugInfo>,
}

/// One StateMachineMethod row: a MoveNext method tied to its kickoff, by RID.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PdbStateMachineMethod {
    /// MethodDef RID of the compiler-generated `MoveNext` method.
    pub move_next: u32,
    /// MethodDef RID of the user-written method that starts the state machine.
    pub kickoff: u32,
}

/// One CustomDebugInformation row: its kind GUID (hex of the on-disk bytes) and
/// the length of its payload blob.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PdbCustomDebugInfo {
    /// The kind GUID, as lowercase hex of its 16 on-disk (little-endian) bytes.
    pub kind: String,
    /// Length of the payload blob in bytes.
    pub value_length: u32,
}

/// One method's debug info in a [`PdbDump`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PdbMethod {
    /// The MethodDef RID this MethodDebugInformation row describes.
    pub rid: u32,
    /// The document the sequence points belong to.
    pub document: String,
    /// The method's sequence points, in IL order.
    pub sequence_points: Vec<PdbSequencePoint>,
    /// The method's local scopes, in table order.
    #[serde(default)]
    pub scopes: Vec<PdbScope>,
}

/// One local scope in a [`PdbMethod`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PdbScope {
    /// IL byte offset the scope starts at.
    pub start_offset: u32,
    /// Length of the scope in IL bytes.
    pub length: u32,
    /// The named locals in scope.
    pub variables: Vec<PdbLocal>,
}

/// One named local variable in a [`PdbScope`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PdbLocal {
    /// The local's slot index in the method body.
    pub index: u32,
    /// The name a debugger shows.
    pub name: String,
}

/// One sequence point in a [`PdbMethod`]. A hidden point has `hidden = true` and
/// zeroed line/column fields.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PdbSequencePoint {
    /// IL byte offset the point maps to.
    pub offset: u32,
    /// Whether this is a hidden (non-source) point.
    pub hidden: bool,
    /// Start line (1-based), or 0 when hidden.
    pub start_line: u32,
    /// Start column (1-based), or 0 when hidden.
    pub start_column: u32,
    /// End line (1-based), or 0 when hidden.
    pub end_line: u32,
    /// End column (1-based), or 0 when hidden.
    pub end_column: u32,
}

/// Runs the `srmdump` tool's `pdb` mode on a standalone Portable PDB, returning
/// SRM's reading of its documents + sequence points, or `None` when the SDK/tool
/// is unavailable (so callers can skip rather than fail).
pub fn pdbdump(pdb: &[u8], scratch: &Path) -> Option<PdbDump> {
    std::fs::create_dir_all(scratch).ok()?;
    let input = scratch.join("input.pdb");
    let output = scratch.join("pdb.json");
    std::fs::write(&input, pdb).ok()?;

    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("srmdump");
    let status = Command::new("dotnet")
        .args(["run", "-c", "Release", "--verbosity", "quiet", "--project"])
        .arg(&project)
        .arg("--")
        .arg("pdb")
        .arg(&input)
        .arg(&output)
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    let text = std::fs::read_to_string(&output).ok()?;
    serde_json::from_str(&text).ok()
}

/// The project file [`compile_csharp`] writes: a net9.0 class library with a
/// portable PDB, built Debug so Roslyn emits the full set of debug tables.
const SAMPLE_CSPROJ: &str = r#"<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <TargetFramework>net9.0</TargetFramework>
    <AssemblyName>Sample</AssemblyName>
    <DebugType>portable</DebugType>
    <Deterministic>true</Deterministic>
    <Nullable>disable</Nullable>
    <ImplicitUsings>disable</ImplicitUsings>
    <GenerateAssemblyInfo>false</GenerateAssemblyInfo>
  </PropertyGroup>
</Project>
"#;

/// Compiles a C# source into a real `.dll` + portable `.pdb` with the dotnet
/// SDK, returning `(pe, pdb)` — or `None` when the SDK is unavailable (so
/// callers can skip rather than fail). The source becomes a class library, so
/// its debug info is exactly what a C# compiler emits (sequence points, scopes,
/// and — for async/iterator methods — StateMachineMethod + CustomDebugInformation).
pub fn compile_csharp(source: &str, scratch: &Path) -> Option<(Vec<u8>, Vec<u8>)> {
    let project = scratch.join("sample");
    std::fs::create_dir_all(&project).ok()?;
    std::fs::write(project.join("Sample.csproj"), SAMPLE_CSPROJ).ok()?;
    std::fs::write(project.join("Program.cs"), source).ok()?;

    let status = Command::new("dotnet")
        .args(["build", "-c", "Debug", "--verbosity", "quiet"])
        .arg(&project)
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }

    let out = project.join("bin/Debug/net9.0");
    let pe = std::fs::read(out.join("Sample.dll")).ok()?;
    let pdb = std::fs::read(out.join("Sample.pdb")).ok()?;
    Some((pe, pdb))
}

/// How SRM pairs a PE's CodeView debug entry to a standalone PDB. See [`pelink`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PeLink {
    /// The `.pdb` path named in the CodeView entry.
    pub path: String,
    /// The CodeView age.
    pub age: u32,
    /// The PE's 20-byte debug id (CodeView GUID + entry stamp), hex.
    pub pe_id: String,
    /// The standalone PDB's own 20-byte id, hex.
    pub pdb_id: String,
    /// Whether the PE and PDB ids match — the pairing a debugger loads them by.
    pub matches: bool,
    /// Whether SRM sees the CodeView entry as naming a Portable PDB (minor
    /// version `0x504D`) rather than a Windows PDB.
    pub portable_code_view: bool,
}

/// Runs the `srmdump` tool's `pelink` mode, returning how SRM pairs the PE's
/// CodeView debug entry to the standalone PDB, or `None` when the SDK/tool is
/// unavailable (so callers can skip rather than fail).
pub fn pelink(pe: &[u8], pdb: &[u8], scratch: &Path) -> Option<PeLink> {
    std::fs::create_dir_all(scratch).ok()?;
    let pe_path = scratch.join("input.dll");
    let pdb_path = scratch.join("input.pdb");
    let output = scratch.join("pelink.json");
    std::fs::write(&pe_path, pe).ok()?;
    std::fs::write(&pdb_path, pdb).ok()?;

    let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("srmdump");
    let status = Command::new("dotnet")
        .args(["run", "-c", "Release", "--verbosity", "quiet", "--project"])
        .arg(&project)
        .arg("--")
        .arg("pelink")
        .arg(&pe_path)
        .arg(&pdb_path)
        .arg(&output)
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    let text = std::fs::read_to_string(&output).ok()?;
    serde_json::from_str(&text).ok()
}
