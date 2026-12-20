//! Zero-`bindgen` C FFI boundary and runtime `dlopen` loader for `niridesk-stage`.
//!
//! # Responsibilities
//! - Centralizes all `unsafe` foreign-function interfaces inside `src/ffi/`:
//!   - [`egl`]: `libEGL` (1.5), `libwayland-egl`, and optional runtime `libgbm.so.1` loader.
//!   - [`gles`]: `libGLESv2` (OpenGL ES 3.2) including UBOs, async PBOs, fences, and VAOs.
//!   - [`pipewire`]: optional runtime `libpipewire-0.3.so.0` passive FFT monitor engine.
//!   - [`image_io`]: optional runtime `libpng16.so.16` / `libwebp.so.7` decoder plus procedural
//!     zero-I/O fallback wallpaper synthesis.
//! - Exposes [`DynLib`], a minimal RAII `dlopen`/`dlsym`/`dlclose` wrapper shared by optional
//!   runtime loaders so missing libraries degrade gracefully without failing startup.
//!
//! # Non-Responsibilities
//! - Does NOT bind GTK4, GDK4, `libadwaita`, `libmpv`, `gdk-pixbuf`, `libglycin`, `libddcutil`,
//!   or `tiny-skia`.
//!
//! # Safety & Invariants
//! - Every `unsafe` block carries a `// SAFETY:` justification.
//! - [`DynLib`] uses `RTLD_LAZY | RTLD_LOCAL` so dynamically loaded symbols never pollute the
//!   process global symbol table.

pub mod egl;
pub mod gles;
pub mod image_io;
pub mod pipewire;
pub mod text_atlas;

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::NonNull;

/// RAII handle for an optionally loaded runtime shared library (`dlopen` / `dlclose`).
#[derive(Debug)]
pub struct DynLib {
    handle: NonNull<c_void>,
    soname: &'static str,
}

// SAFETY: POSIX `dlopen` handles are process-global opaque pointers safe to share and drop on
// any thread (`dlsym` is thread-safe in glibc).
unsafe impl Send for DynLib {}
// SAFETY: Read-only symbol lookup through a live `dlopen` handle is thread-safe.
unsafe impl Sync for DynLib {}

impl DynLib {
    /// Open `soname` with `RTLD_LAZY | RTLD_LOCAL`, returning a descriptive error on failure.
    pub fn open(soname: &'static str) -> Result<Self, String> {
        let c_name = CString::new(soname).map_err(|_| format!("invalid soname '{soname}'"))?;
        // SAFETY: `c_name` is a valid NUL-terminated string; `RTLD_LAZY | RTLD_LOCAL` is safe
        // and avoids polluting global symbol resolution.
        let raw = unsafe { libc::dlopen(c_name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
        match NonNull::new(raw) {
            Some(handle) => Ok(Self { handle, soname }),
            None => {
                let err = last_dlerror().unwrap_or_else(|| "unknown dlopen failure".to_string());
                Err(format!("failed to load {soname}: {err}"))
            }
        }
    }

    pub fn soname(&self) -> &'static str {
        self.soname
    }

    /// Resolve a raw symbol pointer by NUL-terminated name.
    pub fn symbol_raw(&self, name: &str) -> Result<*mut c_void, String> {
        let c_name = CString::new(name).map_err(|_| format!("invalid symbol name '{name}'"))?;
        // SAFETY: `self.handle` is a valid open `dlopen` handle and `c_name` is NUL-terminated.
        let ptr = unsafe { libc::dlsym(self.handle.as_ptr(), c_name.as_ptr()) };
        if ptr.is_null() {
            let err = last_dlerror().unwrap_or_else(|| "symbol not found".to_string());
            Err(format!("missing symbol '{name}' in {}: {err}", self.soname))
        } else {
            Ok(ptr)
        }
    }

    /// Resolve a typed function pointer symbol from this library.
    ///
    /// # Safety
    /// Caller must ensure `T` matches the exact C ABI signature of `name` (typically a
    /// `unsafe extern "C" fn(...)` type) and must not invoke the returned pointer after `self`
    /// is dropped.
    pub unsafe fn symbol_fn<T: Copy>(&self, name: &str) -> Result<T, String> {
        let raw = self.symbol_raw(name)?;
        // SAFETY: Function pointer size matches `*mut c_void` on x86_64 POSIX platforms; caller
        // guarantees ABI signature equality and handle lifetime.
        let ptr = unsafe { std::mem::transmute_copy::<*mut c_void, T>(&raw) };
        Ok(ptr)
    }
}

impl Drop for DynLib {
    fn drop(&mut self) {
        // SAFETY: `self.handle` was returned by a successful `dlopen` call and is closed once.
        unsafe {
            libc::dlclose(self.handle.as_ptr());
        }
    }
}

fn last_dlerror() -> Option<String> {
    // SAFETY: `dlerror()` returns either NULL or a thread-local NUL-terminated diagnostic string.
    let ptr: *const c_char = unsafe { libc::dlerror() };
    if ptr.is_null() {
        None
    } else {
        // SAFETY: `ptr` is non-null and NUL-terminated until the next `dl*` call on this thread.
        Some(unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned())
    }
}

/// Convert a possibly-null C string pointer to an owned UTF-8 `String` (lossy).
///
/// # Safety
/// If `ptr` is non-null, it must point to a valid NUL-terminated byte string for the duration
/// of this call.
pub unsafe fn cstr_to_string_opt(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        None
    } else {
        // SAFETY: Caller guarantees `ptr` is valid and NUL-terminated.
        Some(unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned())
    }
}

/// Verify that all required EGL/GLES/wayland-egl libraries load cleanly at runtime.
pub fn probe_core_graphics_libs() -> Result<Vec<&'static str>, String> {
    let mut loaded = Vec::with_capacity(3);
    for soname in ["libEGL.so.1", "libGLESv2.so.2", "libwayland-egl.so.1"] {
        let lib = DynLib::open(soname)?;
        loaded.push(lib.soname());
    }
    Ok(loaded)
}
