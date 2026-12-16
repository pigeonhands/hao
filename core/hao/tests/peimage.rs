//! `PEImage::rva_to_file_offset` maps a relative virtual address to the byte
//! offset of the same data in the file.

use hao::io::PEImage;
use hao::prelude::*;

fn minimal_module() -> Module {
    let mut module = Module::new("P", ModuleKind::Dll, TargetRuntime::NetCore(9));
    module.add_static_class("P", "C").unwrap();
    module
}

#[test]
fn rva_to_file_offset_points_at_metadata_magic() {
    let bytes = minimal_module().write().expect("write module");
    let pe = PEImage::load_bytes(&bytes).expect("load pe");

    // The CLI header's metadata directory RVA must map to the file offset where the
    // metadata root lives — which always begins with the "BSJB" signature.
    let rva = pe
        .read_clr_rt_header()
        .expect("cor20 header")
        .metadata
        .virtual_address;
    let offset = pe
        .rva_to_file_offset(rva)
        .expect("metadata rva should map to a file offset");
    assert_eq!(&bytes[offset..offset + 4], b"BSJB");
}

#[test]
fn rva_to_file_offset_rejects_unmapped_rva() {
    let bytes = minimal_module().write().expect("write module");
    let pe = PEImage::load_bytes(&bytes).expect("load pe");
    // No section maps an address this high.
    assert!(pe.rva_to_file_offset(0xFFFF_FFFF).is_err());
}
