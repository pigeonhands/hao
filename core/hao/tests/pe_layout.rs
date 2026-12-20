//! The PE structures around the rebuilt .NET payload: sections pushed forward
//! by a growing code section, the import address table, and the COR20 entry
//! point.

use hao::io::PEImageDef;
use hao::prelude::well_known::SystemType;
use hao::prelude::*;
use pewter::pe::optional_header::data_directories::ImageDataDirectory;
use pewter::pe::sections::SectionFlags;

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn small_module() -> Module {
    let mut module = Module::new("Layout", ModuleKind::Dll, TargetRuntime::NetCore(9));
    let object = module.corlib_type(SystemType::Object).unwrap();
    module.add_type(TypeDef::new(
        TypeAttributes::Public,
        "NS",
        "C",
        Some(object),
    ));
    module
}

/// The payload of a one-leaf resource tree's data entry.
const RESOURCE_PAYLOAD: &[u8; 8] = b"RSRCDATA";

/// A resource tree (root → one subdirectory → one data entry) laid out at
/// `section_va`, whose data entry points at [`RESOURCE_PAYLOAD`] in the same
/// section.
fn resource_tree(section_va: u32) -> Vec<u8> {
    let mut tree = vec![0u8; 72];
    // Root directory: no named entries, one id entry.
    tree[14..16].copy_from_slice(&1u16.to_le_bytes());
    tree[16..20].copy_from_slice(&16u32.to_le_bytes()); // RT_VERSION
    tree[20..24].copy_from_slice(&(0x8000_0000u32 | 24).to_le_bytes());
    // Subdirectory at 24: one id entry pointing at the data entry at 48.
    tree[24 + 14..24 + 16].copy_from_slice(&1u16.to_le_bytes());
    tree[40..44].copy_from_slice(&1u32.to_le_bytes());
    tree[44..48].copy_from_slice(&48u32.to_le_bytes());
    // Data entry at 48: RVA and size of the payload at 64.
    tree[48..52].copy_from_slice(&(section_va + 64).to_le_bytes());
    tree[52..56].copy_from_slice(&(RESOURCE_PAYLOAD.len() as u32).to_le_bytes());
    tree[64..72].copy_from_slice(RESOURCE_PAYLOAD);
    tree
}

/// Follows the first entry of each directory level down to a data entry and
/// returns the bytes it points at.
fn read_first_resource(image: &PEImageDef) -> Vec<u8> {
    let root = image.optional_header.data_directories.resource_table;
    assert!(!root.is_null(), "resource directory is gone");
    let tree = image.data_at_rva(root.virtual_address).unwrap();
    let mut offset = 0usize;
    loop {
        let entry = offset + 16;
        let target = u32_at(tree, entry + 4);
        if target & 0x8000_0000 != 0 {
            offset = (target & 0x7FFF_FFFF) as usize;
            continue;
        }
        let data = target as usize;
        let rva = u32_at(tree, data);
        let size = u32_at(tree, data + 4) as usize;
        return image
            .read_at_rva(rva, size)
            .unwrap_or_else(|| panic!("resource data RVA {rva:#x} is unmapped"))
            .to_vec();
    }
}

#[test]
fn resource_data_entries_follow_a_moved_rsrc_section() {
    let mut image = PEImageDef::parse(&small_module().write().unwrap()).unwrap();
    let rsrc = image.new_section(
        ".rsrc",
        SectionFlags::CNT_INITIALIZED_DATA | SectionFlags::MEM_READ,
    );
    let rsrc_va = rsrc.virtual_address;
    let tree = resource_tree(rsrc_va);
    rsrc.data = tree.clone();
    image.optional_header.data_directories.resource_table = ImageDataDirectory {
        virtual_address: rsrc_va,
        size: tree.len() as u32,
    };
    let base = image.write_file().unwrap();
    assert_eq!(
        read_first_resource(&PEImageDef::parse(&base).unwrap()),
        RESOURCE_PAYLOAD
    );

    // Grow `.text` past `.rsrc`'s address with a large field initializer.
    let module = Module::from_bytes(&base).unwrap();
    let holder = module
        .all_types()
        .into_iter()
        .find(|t| t.get().name == "C")
        .unwrap();
    let mut field = Field::new(
        FieldFlags::Static | FieldFlags::Assembly | FieldFlags::HasFieldRVA,
        "blob",
        FieldSig::new(TypeSig::Primitive(PrimitiveType::I4)),
    );
    field.initial_value = Some(vec![0xAB; 0x3000]);
    holder.get_mut().fields.push(Entry::new(field));

    let rewritten = PEImageDef::parse(&module.write().unwrap()).unwrap();
    let moved = rewritten.sections.by_name(".rsrc").unwrap().virtual_address;
    assert_ne!(moved, rsrc_va, "the fixture must move .rsrc");
    assert_eq!(read_first_resource(&rewritten), RESOURCE_PAYLOAD);
}

/// An image whose COR20 header sits at the very start of its section while the
/// image also imports: the rebuilt import address table must not share bytes
/// with the COR20 header.
#[test]
fn import_address_table_does_not_overlap_the_cor20_header() {
    let mut image = PEImageDef::parse(&small_module().write().unwrap()).unwrap();
    let cor20_rva = image
        .optional_header
        .data_directories
        .clr_runtime_header
        .virtual_address;
    let text_va = image
        .sections
        .find_rva(cor20_rva as usize)
        .unwrap()
        .virtual_address;
    assert_eq!(cor20_rva, text_va, "fixture: COR20 starts the section");
    image
        .add_import_table(&[("mscoree.dll", &["_CorDllMain"])])
        .unwrap();
    let base = image.write_file().unwrap();

    let bytes = Module::from_bytes(&base).unwrap().write().unwrap();
    let rewritten = PEImageDef::parse(&bytes).unwrap();

    // The COR20 header is intact: the module reloads.
    Module::from_bytes(&bytes).expect("rewritten image reloads");
    let dirs = &rewritten.optional_header.data_directories;
    let iat = dirs.ita;
    let cor20 = dirs.clr_runtime_header;
    assert!(
        iat.virtual_address + iat.size <= cor20.virtual_address
            || cor20.virtual_address + cor20.size <= iat.virtual_address,
        "IAT {iat:?} overlaps the COR20 header {cor20:?}"
    );
    // The import descriptor's IAT holds the hint/name RVA its lookup table
    // names.
    let descriptor = rewritten
        .data_at_rva(dirs.import_table.virtual_address)
        .unwrap();
    let lookup = u32_at(descriptor, 0);
    let first_thunk = u32_at(descriptor, 16);
    let hint_name = u32_at(rewritten.data_at_rva(lookup).unwrap(), 0);
    assert_eq!(
        u32_at(rewritten.data_at_rva(first_thunk).unwrap(), 0),
        hint_name
    );
    assert_eq!(first_thunk, iat.virtual_address);
}

/// A COR20 header flagged `NATIVE_ENTRYPOINT` names a native entry-point RVA
/// the rewrite can't carry over; writing must refuse instead of leaving it
/// pointing into rebuilt data.
#[test]
fn native_entry_point_is_rejected() {
    let mut bytes = small_module().write().unwrap();
    let image = PEImageDef::parse(&bytes).unwrap();
    let cor20_rva = image
        .optional_header
        .data_directories
        .clr_runtime_header
        .virtual_address;
    let file = hao::io::PEFile::parse(&bytes).unwrap();
    let cor20_offset = file.rva_to_offset(cor20_rva).unwrap();
    // Flags sit at +16, the entry point token/RVA at +20.
    let flags_at = cor20_offset + 16;
    let flags = u32_at(&bytes, flags_at) | 0x10;
    bytes[flags_at..flags_at + 4].copy_from_slice(&flags.to_le_bytes());
    bytes[flags_at + 4..flags_at + 8].copy_from_slice(&0x2000u32.to_le_bytes());

    let module = Module::from_bytes(&bytes).unwrap();
    let error = module
        .write()
        .expect_err("a native entry point must be refused");
    assert!(
        error.to_string().contains("native entry point"),
        "unexpected error: {error}"
    );
}
