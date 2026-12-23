//! Hooks on functions of this process, described to the crate as managed
//! methods by a stand-in for the runtime's metadata functions.

use std::{
    ffi::{c_char, c_void, CString},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    sync::Arc,
};

use native::Type;

use super::{
    element,
    generic::{place_parameters, ParamSlot},
    native_layout::struct_of,
    Original,
};
use crate::{api::Api, Error, Il2Cpp, Method, MethodInfo, Ptr};

/// What the stand-in metadata functions read behind a `MethodInfo*`; the
/// code pointer comes first, as in the runtime's own.
#[repr(C)]
struct FakeMethod {
    code: *const c_void,
    is_instance: bool,
    /// Element types; a parameter's `Il2CppType*` is the address of its entry.
    parameters: Vec<i32>,
    return_type: i32,
}

unsafe extern "C" fn method_get_name(_method: Ptr) -> *const c_char {
    c"Probe".as_ptr()
}
unsafe extern "C" fn method_is_instance(method: Ptr) -> bool {
    unsafe { &*(method as *const FakeMethod) }.is_instance
}
unsafe extern "C" fn method_get_param_count(method: Ptr) -> u32 {
    unsafe { &*(method as *const FakeMethod) }.parameters.len() as u32
}
unsafe extern "C" fn method_get_param(method: Ptr, index: u32) -> Ptr {
    let method = unsafe { &*(method as *const FakeMethod) };
    (&raw const method.parameters[index as usize])
        .cast_mut()
        .cast()
}
unsafe extern "C" fn method_get_param_name(_method: Ptr, _index: u32) -> *const c_char {
    c"arg".as_ptr()
}
unsafe extern "C" fn method_get_return_type(method: Ptr) -> Ptr {
    let method = unsafe { &*(method as *const FakeMethod) };
    (&raw const method.return_type).cast_mut().cast()
}
unsafe extern "C" fn type_get_type(il2cpp_type: Ptr) -> i32 {
    unsafe { *(il2cpp_type as *const i32) }
}
unsafe extern "C" fn type_is_byref(_il2cpp_type: Ptr) -> bool {
    false
}
unsafe extern "C" fn no_class(_il2cpp_type: Ptr) -> Ptr {
    std::ptr::null_mut()
}
unsafe extern "C" fn type_get_name(il2cpp_type: Ptr) -> *mut c_char {
    let name = match unsafe { *(il2cpp_type as *const i32) } {
        element::VOID => "System.Void".to_owned(),
        other => format!("element {other:#x}"),
    };
    CString::new(name).unwrap().into_raw()
}
unsafe extern "C" fn free(pointer: *mut c_void) {
    drop(unsafe { CString::from_raw(pointer.cast()) });
}

/// `code` as a managed method with the given shape.
fn fake_method(
    code: *const c_void,
    is_instance: bool,
    parameters: &[i32],
    return_type: i32,
) -> Method {
    let mut api = Api::aborting_for_tests();
    api.il2cpp_method_get_name = method_get_name;
    api.il2cpp_method_is_instance = method_is_instance;
    api.il2cpp_method_get_param_count = method_get_param_count;
    api.il2cpp_method_get_param = method_get_param;
    api.il2cpp_method_get_param_name = method_get_param_name;
    api.il2cpp_method_get_return_type = method_get_return_type;
    api.il2cpp_type_get_type = type_get_type;
    api.il2cpp_type_is_byref = type_is_byref;
    api.il2cpp_type_get_class_or_element_class = no_class;
    api.il2cpp_class_from_type = no_class;
    api.il2cpp_type_get_name = type_get_name;
    api.il2cpp_free = free;
    let il2cpp: &'static Il2Cpp = Box::leak(Box::new(Il2Cpp::new(
        api,
        native::Library::current().unwrap(),
    )));
    let method = Box::leak(Box::new(FakeMethod {
        code,
        is_instance,
        parameters: parameters.to_vec(),
        return_type,
    }));
    Method {
        il2cpp,
        ptr: (method as *mut FakeMethod).cast(),
    }
}

type AddCode = extern "C" fn(i64, f64, MethodInfo) -> i64;

/// Calls `code` the way compiled code calls a method, never inlined.
fn call_add(code: AddCode, a: i64, b: f64) -> i64 {
    std::hint::black_box(code)(a, b, std::ptr::null_mut())
}

macro_rules! add_target {
    ($name:ident, $bias:literal) => {
        #[inline(never)]
        extern "C" fn $name(a: i64, b: f64, _method: MethodInfo) -> i64 {
            std::hint::black_box(a) + std::hint::black_box(b) as i64 + $bias
        }
    };
}

add_target!(add_first, 0);
add_target!(add_second, 1000);
add_target!(add_generic, 0);
add_target!(add_panicking, 0);
add_target!(add_unhookable, 0);

/// One closure type hooks two methods; each call reaches its own closure.
#[test]
fn hooks_sharing_a_closure_type_keep_their_own_state() {
    let hook_adding = |extra: i64, target: AddCode| {
        let method = fake_method(
            target as *const c_void,
            false,
            &[element::I8, element::R8],
            element::I8,
        );
        method
            .hook(move |a: i64, b: f64, original: Original<_, i64>| original.call((a, b)) + extra)
            .unwrap()
    };
    let first = hook_adding(1, add_first);
    let second = hook_adding(2, add_second);
    assert_eq!(call_add(add_first, 10, 5.0), 16);
    assert_eq!(call_add(add_second, 10, 5.0), 1017);
    first.remove().unwrap();
    second.remove().unwrap();
    assert_eq!(call_add(add_first, 10, 5.0), 15);
}

/// The stand-in `il2cpp_runtime_invoke` aborts, as every function not
/// replaced does: a call with the wrong number of arguments must not reach it.
#[test]
fn runtime_invoke_counts_its_arguments() {
    let method = fake_method(
        add_first as *const c_void,
        false,
        &[element::I8, element::R8],
        element::I8,
    );
    let mut one_argument = [std::ptr::null_mut()];
    let invoked = unsafe { method.runtime_invoke(crate::Object::NULL, &mut one_argument) };
    assert!(matches!(invoked, Err(Error::Signature(_))), "{invoked:?}");
}

struct CountsDrops(Arc<AtomicUsize>);

impl Drop for CountsDrops {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn a_hook_that_cannot_be_made_drops_its_callback() {
    let drops = Arc::new(AtomicUsize::new(0));
    let state = CountsDrops(drops.clone());
    let code = super::code_address(add_unhookable as *const c_void).unwrap();
    let failed = unsafe {
        super::install_with_state(code, state, |_hook| {
            Err(hooking::HookingError::InvalidTarget(0))
        })
    };
    assert!(matches!(failed, Err(Error::Hook(_))));
    assert_eq!(drops.load(Ordering::SeqCst), 1);
    assert_eq!(call_add(add_unhookable, 1, 1.0), 2);
}

#[inline(never)]
extern "C" fn set_flag(flag: &AtomicBool, _method: MethodInfo) {
    std::hint::black_box(flag).store(true, Ordering::SeqCst);
}

#[test]
fn a_blocked_void_method_does_not_run() {
    let method = fake_method(
        set_flag as *const c_void,
        false,
        &[element::PTR],
        element::VOID,
    );
    let hook = method.hook_void_block().unwrap();
    let call = || {
        let flag = AtomicBool::new(false);
        let code: extern "C" fn(&AtomicBool, MethodInfo) = std::hint::black_box(set_flag);
        code(&flag, std::ptr::null_mut());
        flag.load(Ordering::SeqCst)
    };
    assert!(call(), "the method runs until it is blocked");
    hook.set_blocked(true);
    assert!(!call());
    hook.set_blocked(false);
    assert!(call());

    let returns_a_value = fake_method(set_flag as *const c_void, false, &[], element::I4);
    assert!(matches!(
        returns_a_value.hook_void_block(),
        Err(Error::Signature(_))
    ));
}

#[inline(never)]
extern "C" fn in_a_file(flag: &AtomicBool, _method: MethodInfo) {
    std::hint::black_box(flag).store(true, Ordering::Relaxed);
}

/// The file the page of `address` is mapped from, as the system names it.
#[cfg(target_os = "linux")]
fn mapped_from(address: usize) -> String {
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    maps.lines()
        .find_map(|line| {
            let mut columns = line.split_whitespace();
            let (start, end) = columns.next()?.split_once('-')?;
            let bounds = [start, end].map(|bound| usize::from_str_radix(bound, 16).unwrap());
            (bounds[0]..bounds[1])
                .contains(&address)
                .then(|| columns.nth(4).unwrap_or_default().to_owned())
        })
        .expect("the address is mapped")
}

#[cfg(target_os = "linux")]
#[test]
fn a_hooked_methods_page_stays_mapped_from_its_file() {
    let address = in_a_file as *const () as usize;
    let file = mapped_from(address);
    assert!(file.starts_with('/'), "{file}");
    let method = fake_method(
        in_a_file as *const c_void,
        false,
        &[element::PTR],
        element::VOID,
    );
    let hook = method.hook_void_block().unwrap();
    hook.set_blocked(true);
    let flag = AtomicBool::new(false);
    let code: extern "C" fn(&AtomicBool, MethodInfo) = std::hint::black_box(in_a_file);
    code(&flag, std::ptr::null_mut());
    assert!(!flag.load(Ordering::Relaxed), "the hook is in place");
    assert_eq!(mapped_from(address), file);
}

#[test]
fn a_generic_hook_reads_and_writes_arguments_by_their_slots() {
    let method = fake_method(
        add_generic as *const c_void,
        false,
        &[element::I8, element::R8],
        element::I8,
    );
    let hook = method
        .hook_generic(|_original, meta, regs| {
            let (ParamSlot::IntReg(a), ParamSlot::FloatReg(b)) =
                (meta.params[0].slot, meta.params[1].slot)
            else {
                panic!("{:?}", meta.params);
            };
            assert!(!meta.return_through_pointer);
            regs.write_int(a, regs.read_int(a) * 2);
            regs.write_f64(b, regs.read_f64(b) + 1.0);
            hooking::DispatchResult::Passthrough
        })
        .unwrap();
    assert_eq!(call_add(add_generic, 10, 5.0), 26);
    hook.remove().unwrap();
}

fn vector3(convention: hooking::RegisterConvention) -> Type {
    Type::Struct(struct_of(
        &[(0, Type::F32), (4, Type::F32), (8, Type::F32)],
        12,
        convention,
    ))
}

#[test]
fn system_v_parameters_are_placed_by_class() {
    use hooking::RegisterConvention::SysV64;
    // this, float, Vector3, int, then five more ints.
    let mut parameters = vec![
        Some(Type::Pointer),
        Some(Type::F32),
        Some(vector3(SysV64)),
        Some(Type::I32),
    ];
    parameters.extend(std::iter::repeat_n(Some(Type::I64), 5));
    let (slots, through_pointer) = place_parameters(SysV64, &parameters, Some(Type::I32));
    assert!(!through_pointer);
    assert_eq!(
        slots,
        [
            ParamSlot::IntReg(0),
            ParamSlot::FloatReg(0),
            // Two SSE registers hold the struct.
            ParamSlot::Unmapped,
            ParamSlot::IntReg(1),
            ParamSlot::IntReg(2),
            ParamSlot::IntReg(3),
            ParamSlot::IntReg(4),
            ParamSlot::IntReg(5),
            // The registers are used up; the trailing `MethodInfo*` follows.
            ParamSlot::Stack { offset: 0 },
        ]
    );
}

#[test]
fn a_struct_returned_in_memory_shifts_the_integer_registers() {
    use hooking::RegisterConvention::SysV64;
    let matrix = Type::Struct(struct_of(
        &[(0, Type::F64), (8, Type::F64), (16, Type::F64)],
        24,
        SysV64,
    ));
    let (slots, through_pointer) = place_parameters(
        SysV64,
        &[Some(Type::Pointer), Some(matrix.clone())],
        Some(matrix),
    );
    assert!(through_pointer);
    assert_eq!(
        slots,
        [ParamSlot::IntReg(1), ParamSlot::Stack { offset: 0 }]
    );
}

#[test]
fn windows_parameters_take_one_slot_each() {
    use hooking::RegisterConvention::Win64;
    let (slots, through_pointer) = place_parameters(
        Win64,
        &[
            Some(Type::Pointer),
            Some(Type::F32),
            Some(vector3(Win64)),
            Some(Type::I32),
            Some(Type::I64),
        ],
        Some(Type::Void),
    );
    assert!(!through_pointer);
    assert_eq!(
        slots,
        [
            ParamSlot::IntReg(0),
            ParamSlot::FloatReg(1),
            // Twelve bytes: the caller passes the address of a copy.
            ParamSlot::Unmapped,
            ParamSlot::IntReg(3),
            ParamSlot::Stack { offset: 0 },
        ]
    );
}

#[test]
fn parameters_after_an_unknown_type_are_unmapped() {
    use hooking::RegisterConvention::SysV64;
    let (slots, _) = place_parameters(
        SysV64,
        &[Some(Type::Pointer), None, Some(Type::I32)],
        Some(Type::Void),
    );
    assert_eq!(
        slots,
        [
            ParamSlot::IntReg(0),
            ParamSlot::Unmapped,
            ParamSlot::Unmapped
        ]
    );
    let (slots, _) = place_parameters(SysV64, &[Some(Type::Pointer)], None);
    assert_eq!(slots, [ParamSlot::Unmapped]);
}

#[test]
fn a_struct_larger_than_its_fields_is_classified_by_its_padding() {
    use hooking::RegisterConvention::SysV64;
    // `[StructLayout(Size = 8)] struct { float value; }` is a union with
    // eight bytes, so it travels in an integer register.
    let padded = Type::Struct(struct_of(&[(0, Type::F32)], 8, SysV64));
    let (slots, _) = place_parameters(SysV64, &[Some(padded)], Some(Type::Void));
    assert_eq!(slots, [ParamSlot::IntReg(0)]);
    let exact = Type::Struct(struct_of(&[(0, Type::F32)], 4, SysV64));
    let (slots, _) = place_parameters(SysV64, &[Some(exact)], Some(Type::Void));
    assert_eq!(slots, [ParamSlot::FloatReg(0)]);
}

/// Run as a child process by [`a_panic_in_a_hook_callback_ends_the_process`].
#[test]
fn panicking_hook_callback_child() {
    if std::env::var_os("HAO_IL2CPP_PANICKING_HOOK_CHILD").is_none() {
        return;
    }
    let method = fake_method(
        add_panicking as *const c_void,
        false,
        &[element::I8, element::R8],
        element::I8,
    );
    method
        .hook(|_a: i64, _b: f64, _original: Original<_, i64>| -> i64 { panic!("in the callback") })
        .unwrap();
    // A caller that would swallow the panic, were it to unwind this far.
    let caught = std::panic::catch_unwind(|| call_add(add_panicking, 1, 1.0));
    println!("unwound past the hook: {}", caught.is_err());
}

#[test]
#[cfg(unix)]
fn a_panic_in_a_hook_callback_ends_the_process() {
    use std::os::unix::process::ExitStatusExt;
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "typed::tests::panicking_hook_callback_child"])
        .args(["--nocapture", "--test-threads=1"])
        .env("HAO_IL2CPP_PANICKING_HOOK_CHILD", "1")
        .output()
        .unwrap();
    let output = String::from_utf8_lossy(&child.stdout);
    assert!(!output.contains("unwound past the hook"), "{output}");
    assert_eq!(child.status.signal(), Some(libc::SIGABRT), "{child:?}");
}
