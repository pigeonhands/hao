//! Calls through `mono_runtime_invoke`, what they throw, and walking an
//! `IEnumerable` with them.

use super::{cstr, EnumMethods, Mono, Ptr};
use crate::caught_exception::RawCaughtException;
use crate::error::{cstring, Error, Result};
use crate::invoke::{pack_args, InvokeArg};

impl Mono {
    /// Calls `method` (a `MonoMethod*`) on `this` (0 for a static method)
    /// through `mono_runtime_invoke`. Returns the returned object's address:
    /// a reference as is, a value type boxed (read it through
    /// [`unbox`](Self::unbox)), 0 for `void` or `null`. A managed exception
    /// becomes [`Error::Managed`].
    pub fn invoke(&self, method: usize, this: usize, args: &[InvokeArg<'_>]) -> Result<usize> {
        self.attach_thread();
        if method == 0 {
            return Err(Error::Memory("invoke of a null method".into()));
        }
        let mut slots = Vec::new();
        let mut argv = pack_args(args, &mut slots);
        let argv_ptr = if argv.is_empty() {
            std::ptr::null_mut()
        } else {
            argv.as_mut_ptr()
        };
        let mut exc: Ptr = std::ptr::null_mut();
        let result =
            unsafe { (self.api.runtime_invoke)(method as Ptr, this as Ptr, argv_ptr, &mut exc) };
        if !exc.is_null() {
            return Err(self.thrown(exc));
        }
        Ok(result as usize)
    }

    /// As [`invoke`](Self::invoke), with a managed exception kept in a new
    /// GC handle. The thread is GC-unsafe from the call until the handle
    /// roots the exception, so the collector finds the exception's address
    /// on this thread's stack in between.
    pub(super) fn invoke_keeping_exception(
        &self,
        method: usize,
        this: usize,
        args: &[InvokeArg<'_>],
    ) -> Result<std::result::Result<usize, RawCaughtException>> {
        if method == 0 {
            return Err(Error::Memory("invoke of a null method".into()));
        }
        let mut slots = Vec::new();
        let mut argv = pack_args(args, &mut slots);
        let argv_ptr = if argv.is_empty() {
            std::ptr::null_mut()
        } else {
            argv.as_mut_ptr()
        };
        self.in_managed_code(|| {
            let mut thrown: Ptr = std::ptr::null_mut();
            // SAFETY: the caller of `Runtime::invoke_method_keeping_exception`
            // guarantees the method, the receiver and the arguments.
            let result = unsafe {
                (self.api.runtime_invoke)(method as Ptr, this as Ptr, argv_ptr, &mut thrown)
            };
            if thrown.is_null() {
                return Ok(Ok(result as usize));
            }
            let exception = self.object_handle(thrown as u64);
            let Error::Managed { type_name, message } = self.thrown(thrown) else {
                unreachable!("a thrown exception is described as a managed error");
            };
            Ok(Err(RawCaughtException {
                exception,
                type_name,
                message,
            }))
        })
    }

    /// A thrown exception as an [`Error::Managed`]: its class's full name and
    /// its `Message`, each left empty where it can't be read.
    pub(super) fn thrown(&self, exception: Ptr) -> Error {
        let class = unsafe { (self.api.object_get_class)(exception) };
        let type_name = if class.is_null() {
            String::new()
        } else {
            let namespace = cstr(unsafe { (self.api.class_get_namespace)(class) });
            let name = cstr(unsafe { (self.api.class_get_name)(class) });
            if namespace.is_empty() {
                name
            } else {
                format!("{namespace}.{name}")
            }
        };
        let message = self
            .object_method(exception as usize, "get_Message", 0)
            .ok()
            .and_then(|getter| {
                let mut inner: Ptr = std::ptr::null_mut();
                let text = unsafe {
                    (self.api.runtime_invoke)(
                        getter as Ptr,
                        exception,
                        std::ptr::null_mut(),
                        &mut inner,
                    )
                };
                if text.is_null() || !inner.is_null() {
                    return None;
                }
                // `get_Message` returned a live `System.String`.
                unsafe { crate::memory::read_managed_string(text as usize, crate::Backend::Mono) }
                    .ok()
            })
            .unwrap_or_default();
        Error::Managed { type_name, message }
    }

    /// The address of a boxed value's data (`mono_object_unbox`).
    pub fn unbox(&self, boxed: usize) -> Result<usize> {
        if boxed == 0 {
            return Err(Error::Memory("unbox of null".into()));
        }
        Ok(unsafe { (self.api.object_unbox)(boxed as Ptr) } as usize)
    }

    /// Allocates a zeroed instance of `type_name` (`mono_object_new`) without
    /// running a constructor; invoke a `.ctor` on it next.
    pub fn new_object(&self, assembly: &str, type_name: &str) -> Result<usize> {
        let class = self.class(assembly, type_name)?;
        let obj = unsafe { (self.api.object_new)(self.domain, class) };
        if obj.is_null() {
            return Err(Error::Other(format!("could not allocate {}", type_name)));
        }
        Ok(obj as usize)
    }

    /// Resolves and caches the three `System.Collections` enumerator methods
    /// (`IEnumerable::GetEnumerator`, `IEnumerator::MoveNext`,
    /// `IEnumerator::get_Current`) from Mono's corlib, so `enumerate` does no
    /// per-call lookups. Idempotent.
    pub(super) fn enum_methods(&self) -> Result<&EnumMethods> {
        if let Some(methods) = self.enum_methods.get() {
            return Ok(methods);
        }
        self.attach_thread();
        let corlib = unsafe { (self.api.get_corlib)() };
        if corlib.is_null() {
            return Err(Error::Other("mono_get_corlib returned null".into()));
        }
        let resolve = |ns: &str, ty: &str, m: &str| -> Result<usize> {
            let (ns_c, ty_c, m_c) = (cstring(ns)?, cstring(ty)?, cstring(m)?);
            unsafe {
                let class = (self.api.class_from_name)(corlib, ns_c.as_ptr(), ty_c.as_ptr());
                if class.is_null() {
                    return Err(Error::NotFound(format!("corlib type {}.{}", ns, ty)));
                }
                let method = (self.api.class_get_method_from_name)(class, m_c.as_ptr(), 0);
                if method.is_null() {
                    return Err(Error::NotFound(format!(
                        "corlib method {}.{}::{}",
                        ns, ty, m
                    )));
                }
                Ok(method as usize)
            }
        };
        let methods = EnumMethods {
            get_enumerator: resolve("System.Collections", "IEnumerable", "GetEnumerator")?,
            move_next: resolve("System.Collections", "IEnumerator", "MoveNext")?,
            get_current: resolve("System.Collections", "IEnumerator", "get_Current")?,
        };
        Ok(self.enum_methods.get_or_init(|| methods))
    }

    /// Invokes `method` virtually on `target`: resolves the concrete override
    /// with `mono_object_get_virtual_method`, then `mono_runtime_invoke` with no
    /// arguments. Returns `None` if the method can't be resolved or the call
    /// threw a managed exception; otherwise the (possibly null) returned object.
    ///
    /// # Safety
    /// `target` must be a live `MonoObject*` and `method` a `MonoMethod*`
    /// applicable to it. Each call is a GC safepoint.
    pub(super) unsafe fn invoke_virtual(&self, target: Ptr, method: Ptr) -> Option<Ptr> {
        let concrete = (self.api.object_get_virtual_method)(target, method);
        if concrete.is_null() {
            return None;
        }
        let mut exc: Ptr = std::ptr::null_mut();
        let result = (self.api.runtime_invoke)(concrete, target, std::ptr::null_mut(), &mut exc);
        if exc.is_null() {
            Some(result)
        } else {
            None
        }
    }

    /// Resolves and caches the enumerator methods so [`enumerate`](Self::enumerate)
    /// does no corlib lookups per call. `enumerate` resolves them lazily too, so
    /// this is only an optimisation and is always safe to skip.
    pub fn warm_enumerate(&self) -> Result<()> {
        self.enum_methods()?;
        Ok(())
    }

    /// Materializes any managed `IEnumerable` into the addresses of its
    /// elements, by driving the enumerator through the embedding API:
    /// `GetEnumerator`, then `MoveNext`/`get_Current` until `MoveNext` is false.
    ///
    /// Each element address is a live `MonoObject*`. Unlike CoreCLR's one-shot
    /// `object[]` read, Mono's SGen is a moving collector and every
    /// `mono_runtime_invoke` here is a GC safepoint, so a returned address is
    /// only valid until the next GC — the same raw-pointer contract as the rest
    /// of this Mono backend. Read or pin what you need before iterating further.
    pub fn enumerate(&self, obj: usize) -> Result<Vec<usize>> {
        self.attach_thread();
        if obj == 0 {
            return Ok(Vec::new());
        }
        let methods = self.enum_methods()?;
        let target = obj as Ptr;
        // GetEnumerator -> the enumerator object (boxed when it is a struct).
        let enumerator = match unsafe { self.invoke_virtual(target, methods.get_enumerator as Ptr) }
        {
            Some(e) if !e.is_null() => e,
            _ => return Ok(Vec::new()),
        };
        let mut out = Vec::new();
        loop {
            // MoveNext -> a boxed bool; unbox and read the byte.
            let moved = match unsafe { self.invoke_virtual(enumerator, methods.move_next as Ptr) } {
                Some(m) if !m.is_null() => m,
                _ => break,
            };
            let unboxed = unsafe { (self.api.object_unbox)(moved) };
            if unboxed.is_null() || unsafe { std::ptr::read(unboxed as *const u8) } == 0 {
                break;
            }
            // get_Current -> the element (a reference type, returned directly).
            match unsafe { self.invoke_virtual(enumerator, methods.get_current as Ptr) } {
                Some(current) => out.push(current as usize),
                None => break,
            }
        }
        Ok(out)
    }
}
