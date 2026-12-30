//! Direct C FFI bindings to `libmpv` (2.6), `libEGL` (1.5), `libGLESv2` (3.2),
//! `libwayland-egl`, and `libgdk_pixbuf-2.0`, plus headless runtime symbol verification.

pub mod egl;
pub mod gles;
pub mod mpv;
pub mod pixbuf;

use std::ffi::{CStr, CString, c_char, c_void};

/// Summary of runtime shared-library & symbol probes (headless-safe).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSymbolReport {
    pub mpv_api_major: u32,
    pub mpv_api_minor: u32,
    pub mpv_symbols_verified: usize,
    pub egl_symbols_verified: usize,
    pub gles_symbols_verified: usize,
    pub wayland_egl_symbols_verified: usize,
    pub pixbuf_symbols_verified: usize,
}

const REQUIRED_MPV_SYMBOLS: &[&str] = &[
    "mpv_client_api_version",
    "mpv_error_string",
    "mpv_free",
    "mpv_create",
    "mpv_initialize",
    "mpv_destroy",
    "mpv_terminate_destroy",
    "mpv_set_option_string",
    "mpv_command",
    "mpv_command_async",
    "mpv_set_property",
    "mpv_set_property_string",
    "mpv_set_property_async",
    "mpv_get_property",
    "mpv_get_property_string",
    "mpv_observe_property",
    "mpv_wait_event",
    "mpv_wakeup",
    "mpv_set_wakeup_callback",
    "mpv_render_context_create",
    "mpv_render_context_set_parameter",
    "mpv_render_context_get_info",
    "mpv_render_context_set_update_callback",
    "mpv_render_context_update",
    "mpv_render_context_render",
    "mpv_render_context_report_swap",
    "mpv_render_context_free",
];

const REQUIRED_EGL_SYMBOLS: &[&str] = &[
    "eglGetPlatformDisplay",
    "eglGetDisplay",
    "eglInitialize",
    "eglTerminate",
    "eglBindAPI",
    "eglChooseConfig",
    "eglCreateContext",
    "eglDestroyContext",
    "eglCreatePlatformWindowSurface",
    "eglCreateWindowSurface",
    "eglDestroySurface",
    "eglMakeCurrent",
    "eglSwapBuffers",
    "eglSwapInterval",
    "eglGetProcAddress",
    "eglGetError",
    "eglQueryString",
];

const REQUIRED_GLES_SYMBOLS: &[&str] = &[
    "glViewport",
    "glClearColor",
    "glClear",
    "glEnable",
    "glDisable",
    "glGenTextures",
    "glDeleteTextures",
    "glBindTexture",
    "glTexImage2D",
    "glTexParameteri",
    "glPixelStorei",
    "glActiveTexture",
    "glGenFramebuffers",
    "glDeleteFramebuffers",
    "glBindFramebuffer",
    "glFramebufferTexture2D",
    "glCheckFramebufferStatus",
    "glBlitFramebuffer",
    "glCreateShader",
    "glDeleteShader",
    "glShaderSource",
    "glCompileShader",
    "glGetShaderiv",
    "glGetShaderInfoLog",
    "glCreateProgram",
    "glDeleteProgram",
    "glAttachShader",
    "glLinkProgram",
    "glGetProgramiv",
    "glGetProgramInfoLog",
    "glUseProgram",
    "glGetUniformLocation",
    "glUniform1i",
    "glUniform1f",
    "glUniform3f",
    "glUniform4f",
    "glGenVertexArrays",
    "glDeleteVertexArrays",
    "glBindVertexArray",
    "glDrawArrays",
    "glGetError",
    "glGetString",
];

const REQUIRED_WAYLAND_EGL_SYMBOLS: &[&str] = &[
    "wl_egl_window_create",
    "wl_egl_window_destroy",
    "wl_egl_window_resize",
    "wl_egl_window_get_attached_size",
];

const REQUIRED_PIXBUF_SYMBOLS: &[&str] = &[
    "gdk_pixbuf_new_from_file",
    "gdk_pixbuf_loader_new",
    "gdk_pixbuf_loader_set_size",
    "gdk_pixbuf_loader_write",
    "gdk_pixbuf_loader_close",
    "gdk_pixbuf_loader_get_pixbuf",
    "g_signal_connect_data",
    "gdk_pixbuf_get_width",
    "gdk_pixbuf_get_height",
    "gdk_pixbuf_get_rowstride",
    "gdk_pixbuf_get_n_channels",
    "gdk_pixbuf_get_has_alpha",
    "gdk_pixbuf_get_pixels",
];

fn verify_library_symbols(sonames: &[&str], symbols: &[&str]) -> Result<usize, String> {
    let mut handle: *mut c_void = std::ptr::null_mut();
    let mut opened_name = "";
    for &soname in sonames {
        let Ok(c_name) = CString::new(soname) else {
            continue;
        };
        // SAFETY: `c_name` is a valid NUL-terminated library soname; `RTLD_LAZY | RTLD_LOCAL`
        // resolves symbols without polluting global symbol tables.
        let h = unsafe { libc::dlopen(c_name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
        if !h.is_null() {
            handle = h;
            opened_name = soname;
            break;
        }
    }
    if handle.is_null() {
        return Err(format!(
            "failed to dlopen any of {:?}: {}",
            sonames,
            last_dlerror()
        ));
    }

    let mut verified = 0_usize;
    let mut missing = Vec::new();
    for &sym in symbols {
        let Ok(c_sym) = CString::new(sym) else {
            missing.push(sym);
            continue;
        };
        // SAFETY: `handle` is non-null from `dlopen`, `c_sym` is valid NUL-terminated.
        let ptr = unsafe { libc::dlsym(handle, c_sym.as_ptr()) };
        if ptr.is_null() {
            missing.push(sym);
        } else {
            verified += 1;
        }
    }

    // SAFETY: Closing our owned `dlopen` handle.
    unsafe {
        let _ = libc::dlclose(handle);
    }

    if !missing.is_empty() {
        return Err(format!(
            "library '{opened_name}' missing required symbols: {missing:?}"
        ));
    }
    Ok(verified)
}

fn last_dlerror() -> String {
    // SAFETY: `dlerror` returns NULL or a static thread-local C string.
    let ptr = unsafe { libc::dlerror() };
    if ptr.is_null() {
        "unknown dlerror".to_string()
    } else {
        // SAFETY: Non-null NUL-terminated string from libc.
        unsafe { CStr::from_ptr(ptr as *const c_char) }
            .to_string_lossy()
            .into_owned()
    }
}

/// Probe `libmpv.so`, `libEGL.so.1`, `libGLESv2.so.2`, `libwayland-egl.so.1`, and
/// `libgdk_pixbuf-2.0.so.0` to verify every required FFI symbol is present at runtime.
///
/// Safe to call headless (requires no Wayland compositor or active display).
pub fn probe_runtime_symbols() -> Result<RuntimeSymbolReport, String> {
    let mpv_symbols_verified =
        verify_library_symbols(&["libmpv.so.2", "libmpv.so"], REQUIRED_MPV_SYMBOLS)?;
    let egl_symbols_verified =
        verify_library_symbols(&["libEGL.so.1", "libEGL.so"], REQUIRED_EGL_SYMBOLS)?;
    let gles_symbols_verified =
        verify_library_symbols(&["libGLESv2.so.2", "libGLESv2.so"], REQUIRED_GLES_SYMBOLS)?;
    let wayland_egl_symbols_verified = verify_library_symbols(
        &["libwayland-egl.so.1", "libwayland-egl.so"],
        REQUIRED_WAYLAND_EGL_SYMBOLS,
    )?;
    let pixbuf_symbols_verified = verify_library_symbols(
        &["libgdk_pixbuf-2.0.so.0", "libgdk_pixbuf-2.0.so"],
        REQUIRED_PIXBUF_SYMBOLS,
    )?;

    // Also confirm direct linked `mpv_client_api_version` and `eglGetProcAddress` resolve cleanly.
    // SAFETY: Pure version query with no preconditions.
    let ver = unsafe { mpv::mpv_client_api_version() };
    let mpv_api_major = ((ver >> 16) & 0xffff) as u32;
    let mpv_api_minor = (ver & 0xffff) as u32;
    if mpv_api_major < 2 {
        return Err(format!(
            "unsupported libmpv API version {mpv_api_major}.{mpv_api_minor} (expected >= 2.0)"
        ));
    }

    // SAFETY: `eglGetProcAddress` is safe to invoke without an active EGL display.
    let gl_draw = unsafe { egl::eglGetProcAddress(c"glDrawArrays".as_ptr()) };
    if gl_draw.is_none() {
        // Mesa/libglvnd returns non-null for core functions; check eglGetPlatformDisplayKHR too.
        let egl_plat = unsafe { egl::eglGetProcAddress(c"eglGetPlatformDisplayEXT".as_ptr()) };
        if egl_plat.is_none() {
            return Err("eglGetProcAddress returned NULL for both glDrawArrays and eglGetPlatformDisplayEXT".to_string());
        }
    }

    Ok(RuntimeSymbolReport {
        mpv_api_major,
        mpv_api_minor,
        mpv_symbols_verified,
        egl_symbols_verified,
        gles_symbols_verified,
        wayland_egl_symbols_verified,
        pixbuf_symbols_verified,
    })
}

/// Resolve an OpenGL ES symbol via `eglGetProcAddress`, falling back to `dlsym` on
/// `libGLESv2.so.2` for core entrypoints that some EGL drivers omit from `eglGetProcAddress`.
///
/// # Safety
/// `name` must be a valid NUL-terminated C string pointer.
pub unsafe fn resolve_gl_proc_address(
    gles_dl_handle: *mut c_void,
    name: *const c_char,
) -> *mut c_void {
    if name.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: Caller guarantees `name` is a valid NUL-terminated C string.
    if let Some(proc_fn) = unsafe { egl::eglGetProcAddress(name) } {
        return proc_fn as *mut c_void;
    }
    if !gles_dl_handle.is_null() {
        // SAFETY: `gles_dl_handle` is a valid `dlopen` handle and `name` is NUL-terminated.
        return unsafe { libc::dlsym(gles_dl_handle, name) };
    }
    std::ptr::null_mut()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_symbol_probe_verifies_mpv_egl_gles_wayland_egl_and_pixbuf() {
        let report = probe_runtime_symbols().expect("all host runtime symbols should resolve");
        assert!(report.mpv_api_major >= 2);
        assert_eq!(report.mpv_symbols_verified, REQUIRED_MPV_SYMBOLS.len());
        assert_eq!(report.egl_symbols_verified, REQUIRED_EGL_SYMBOLS.len());
        assert_eq!(report.gles_symbols_verified, REQUIRED_GLES_SYMBOLS.len());
        assert_eq!(
            report.wayland_egl_symbols_verified,
            REQUIRED_WAYLAND_EGL_SYMBOLS.len()
        );
        assert_eq!(report.pixbuf_symbols_verified, REQUIRED_PIXBUF_SYMBOLS.len());
    }
}
