#![cfg(any(all(feature = "coreclr", target_arch = "x86_64"), feature = "mono"))]

//! Strings made rooted, reference fields at offsets that may be wrong, and
//! objects held from their handles through several steps, on both runtimes.

mod common;

use common::objects::{
    collect, entry, load, text, text_of, Target, ASSEMBLY, PLAYER, THROWN, TYPE,
};
use hao_runtime::{Error, ObjectHandle, Runtime};

/// `Length(string)`.
fn length(runtime: &Runtime, string: &ObjectHandle) -> i32 {
    // SAFETY: `int Length(string)` is static.
    unsafe { runtime.call_on_handle(entry(runtime, "Length"), string, &[]) }.unwrap() as i32
}

fn strings_are_made_rooted(runtime: &Runtime) {
    let made = runtime.new_string_handle("made once ✓").unwrap();
    collect(runtime);
    assert_eq!(text_of(runtime, &made).as_deref(), Some("made once ✓"));
    // Counted in UTF-16 units, two for a character outside the BMP.
    let wide = runtime.new_string_handle("naïve 日本 🦀").unwrap();
    assert_eq!(length(runtime, &wide), 11);
    let empty = runtime.new_string_handle("").unwrap();
    assert!(!empty.is_null());
    assert_eq!(length(runtime, &empty), 0);
    // A NUL is a character, not the end.
    let with_nul = runtime.new_string_handle("a\0b").unwrap();
    assert_eq!(length(runtime, &with_nul), 3);
}

fn fields_are_checked_before_they_are_followed(runtime: &Runtime) {
    let held = runtime.field_offset(ASSEMBLY, PLAYER, "Held").unwrap();
    // SAFETY: `object NewPlayer(int)` is static.
    let player =
        unsafe { runtime.call_returning_handle(entry(runtime, "NewPlayer"), &[7]) }.unwrap();
    // SAFETY: `held` is the offset of a field of type `object`; the wrong
    // offset leads to memory no process has.
    unsafe {
        assert!(player.read_object_field_checked(held).unwrap().is_null());
        // An old object is given a young one, and keeps it alive.
        collect(runtime);
        player
            .write_object_field_checked(held, Some(&text(runtime)))
            .unwrap();
        collect(runtime);
        let read = player.read_object_field_checked(held).unwrap();
        assert_eq!(text_of(runtime, &read).as_deref(), Some("item-7"));
        player.write_object_field_checked(held, None).unwrap();
        assert!(player.read_object_field_checked(held).unwrap().is_null());

        for wrong in [1usize << 46, usize::MAX - 7] {
            assert!(matches!(
                player.read_object_field_checked(wrong),
                Err(Error::Memory(_))
            ));
            assert!(matches!(
                player.write_object_field_checked(wrong, None),
                Err(Error::Memory(_))
            ));
        }
        // Null has no fields, however far in.
        let null = ObjectHandle::from_raw(runtime, 0);
        assert!(matches!(
            null.read_object_field_checked(1 << 20),
            Err(Error::Memory(_))
        ));
        assert!(matches!(
            null.write_object_field_checked(1 << 20, None),
            Err(Error::Memory(_))
        ));
    }
}

#[cfg(all(feature = "coreclr", target_arch = "x86_64"))]
mod coreclr {
    use std::sync::{Mutex, OnceLock};

    use hao_runtime::gc_mode::CooperativeScope;

    use super::*;

    fn runtime() -> Option<&'static Runtime> {
        static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
        RUNTIME
            .get_or_init(|| {
                hao_runtime::find_dotnet_root()?;
                let runtime = Runtime::coreclr().unwrap();
                load(&runtime, Target::CoreClr);
                Some(runtime)
            })
            .as_ref()
    }

    #[test]
    fn strings_and_checked_fields() {
        let Some(runtime) = runtime() else {
            eprintln!("skipping: .NET is not installed");
            return;
        };
        strings_are_made_rooted(runtime);
        fields_are_checked_before_they_are_followed(runtime);
    }

    /// What the detour saw: its object's text with a string of its own.
    static SEEN: Mutex<Option<Result<ObjectHandle, String>>> = Mutex::new(None);
    static JOINED: OnceLock<usize> = OnceLock::new();

    extern "C" fn detour(object: usize, x: i32) -> i32 {
        // SAFETY: managed code jumps here with no transition.
        let _mode = unsafe { CooperativeScope::enter() };
        let runtime = runtime().unwrap();
        let joined = || -> hao_runtime::Result<ObjectHandle> {
            // SAFETY: the address is the caller's argument, and nothing has
            // called managed code since.
            let object = runtime.with_objects_held(|| unsafe {
                ObjectHandle::from_object_address(runtime, object)
            })??;
            let more = runtime.new_string_handle(" in a detour")?;
            let arguments = [
                hao_runtime::HandleCallArgument::Handle(&object),
                hao_runtime::HandleCallArgument::Handle(&more),
                hao_runtime::HandleCallArgument::Integer(x as u64),
            ];
            // SAFETY: `string Joined(object, string, int)` is static.
            let result = unsafe {
                runtime.call_with_handles(
                    *JOINED.get().unwrap(),
                    &arguments,
                    hao_runtime::HandleCallResultKind::Handle,
                )
            }?;
            match result {
                hao_runtime::HandleCallResult::Handle(handle) => Ok(handle),
                other => panic!("asked for a handle: {other:?}"),
            }
        };
        *SEEN.lock().unwrap() = Some(joined().map_err(|error| error.to_string()));
        x + 1
    }

    #[test]
    fn objects_are_held_in_a_raw_detour_and_nowhere_else() {
        let Some(runtime) = runtime() else {
            eprintln!("skipping: .NET is not installed");
            return;
        };
        let mut ran = false;
        assert!(runtime.with_objects_held(|| ran = true).is_err());
        assert!(!ran, "refused before anything ran");

        runtime.warm_try_call().unwrap();
        use hao_runtime::HandleCallArgumentKind::{Handle, Integer};
        runtime
            .warm_handle_call(
                &[Handle, Handle, Integer],
                hao_runtime::HandleCallResultKind::Handle,
            )
            .unwrap();
        JOINED.set(entry(runtime, "Joined")).unwrap();
        let call_detoured = entry(runtime, "CallDetoured");
        // SAFETY: `detour` has `Detoured`'s signature and stays alive.
        let _hook = unsafe {
            runtime.hook_method_raw(ASSEMBLY, TYPE, "Detoured", detour as *const () as *mut u8)
        }
        .unwrap();
        // SAFETY: `int CallDetoured(int)` is static.
        let returned = unsafe { runtime.invoke(call_detoured, &[41]) }.unwrap();
        assert_eq!(returned as i32, 42);
        let seen = SEEN.lock().unwrap().take().unwrap().unwrap();
        collect(runtime);
        assert_eq!(
            text_of(runtime, &seen).as_deref(),
            Some("seen-9 in a detour41")
        );
    }
}

#[cfg(feature = "mono")]
mod mono {
    use std::{
        sync::{mpsc, OnceLock},
        time::Duration,
    };

    use hao_runtime::{InvokeArg, MonoOptions};

    use super::*;

    fn runtime() -> Option<&'static Runtime> {
        static RUNTIME: OnceLock<Option<Runtime>> = OnceLock::new();
        RUNTIME
            .get_or_init(|| match Runtime::mono(&MonoOptions::default()) {
                Ok(runtime) => {
                    load(&runtime, Target::Mono);
                    Some(runtime)
                }
                Err(error) => {
                    eprintln!("skipping: {error}");
                    None
                }
            })
            .as_ref()
    }

    #[test]
    fn strings_and_checked_fields() {
        let Some(runtime) = runtime() else { return };
        strings_are_made_rooted(runtime);
        fields_are_checked_before_they_are_followed(runtime);
    }

    #[test]
    fn a_collection_waits_for_the_thread_that_holds_objects() {
        let Some(runtime) = runtime() else { return };
        let same_after_collecting = runtime
            .method_handle(ASSEMBLY, TYPE, "SameAfterCollecting", 1, &[])
            .unwrap();
        let object = text(runtime);
        let (collected, has_collected) = mpsc::channel();
        let result = std::thread::scope(|scope| {
            let result = runtime.with_objects_held(|| {
                let address = object.target_address().unwrap();
                scope.spawn(move || {
                    collect(runtime);
                    let _ = collected.send(());
                });
                // Long enough for the other thread to be in its collection.
                std::thread::sleep(Duration::from_millis(200));
                assert!(
                    has_collected.try_recv().is_err(),
                    "it waits for this thread"
                );
                // A collection this thread makes itself moves nothing whose
                // address it has.
                // SAFETY: the method is static and takes one object, which
                // is at `address`; its result is rooted before this ends.
                unsafe {
                    let same = runtime
                        .invoke_method(same_after_collecting, 0, &[InvokeArg::Object(address)])
                        .unwrap();
                    assert_eq!(same, address);
                    ObjectHandle::from_object_address(runtime, same)
                }
            });
            has_collected
                .recv_timeout(Duration::from_secs(30))
                .expect("the collection goes on once the objects are let go");
            result
        });
        let result = result.unwrap().unwrap();
        assert!(result.is_same_object(&object).unwrap());
        assert_eq!(text_of(runtime, &result).as_deref(), Some("item-7"));
    }

    #[test]
    fn a_panic_or_an_exception_ends_the_hold() {
        let Some(runtime) = runtime() else { return };
        let throws = runtime
            .method_handle(ASSEMBLY, TYPE, "ThrowsNothingTaken", 0, &[])
            .unwrap();
        // SAFETY: `ThrowsNothingTaken` is static and takes nothing.
        let thrown = runtime.with_objects_held(|| unsafe { runtime.invoke_method(throws, 0, &[]) });
        assert!(matches!(
            thrown,
            Ok(Err(Error::Managed { type_name, .. })) if type_name == THROWN
        ));
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = runtime.with_objects_held(|| -> () { panic!("inside the hold") });
        }));
        assert!(panicked.is_err());
        // A thread still holding would keep this from ever finishing.
        std::thread::spawn(|| collect(runtime)).join().unwrap();
    }
}
