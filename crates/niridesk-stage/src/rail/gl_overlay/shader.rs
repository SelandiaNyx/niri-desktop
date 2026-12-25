//! GLSL ES 3.2 shader compilation, program linking, and uniform lookup for the rail UI overlay.
//!
//! # Responsibilities
//! - Compiles vertex/fragment shader pairs and cleans up intermediate shaders on every exit path.
//! - Resolves uniform locations against linked program handles.
//!
//! # Non-Responsibilities
//! - Does NOT own EGL contexts, textures, or render state.

use std::ffi::{CStr, CString};

use crate::ffi::gles::*;

/// Look up a uniform location inside a linked UI overlay GLES program.
///
/// # Safety
/// `program` must be a valid program handle in the current GLES context.
pub(super) unsafe fn loc(program: GLuint, name: &CStr) -> GLint {
    if program == 0 {
        return -1;
    }
    // SAFETY: Valid non-zero program handle in current GLES context; `name` is NUL-terminated.
    unsafe { glGetUniformLocation(program, name.as_ptr()) }
}

/// Compile a single GLSL ES shader stage for the UI overlay pass.
///
/// # Safety
/// A valid GLES 3.0+ context must be current on the calling thread.
unsafe fn compile_ui_shader(stage: GLenum, src: &str, label: &str) -> Result<GLuint, String> {
    let c_src = CString::new(src).map_err(|_| format!("NUL byte in shader '{label}'"))?;
    // SAFETY: Current GLES context; `c_src` is NUL-terminated and stays live across compile.
    unsafe {
        let shader = glCreateShader(stage);
        if shader == 0 {
            return Err(format!("glCreateShader failed for '{label}'"));
        }
        let ptr = c_src.as_ptr();
        glShaderSource(shader, 1, &ptr, std::ptr::null());
        glCompileShader(shader);
        let mut ok: GLint = 0;
        glGetShaderiv(shader, GL_COMPILE_STATUS, &mut ok);
        if ok == 0 {
            let mut len: GLint = 0;
            glGetShaderiv(shader, GL_INFO_LOG_LENGTH, &mut len);
            let alloc_len = usize::try_from(len.max(1)).unwrap_or(1).min(16 * 1024);
            let mut buf = vec![0u8; alloc_len];
            let mut written: GLsizei = 0;
            glGetShaderInfoLog(
                shader,
                buf.len() as GLsizei,
                &mut written,
                buf.as_mut_ptr().cast(),
            );
            glDeleteShader(shader);
            let msg = String::from_utf8_lossy(
                &buf[..usize::try_from(written.max(0))
                    .unwrap_or(0)
                    .min(buf.len())],
            )
            .into_owned();
            return Err(format!("UI shader '{label}' compile failed: {msg}"));
        }
        Ok(shader)
    }
}

/// Compile and link a UI overlay vertex+fragment GLES program, cleaning up intermediate shaders.
///
/// # Safety
/// A valid GLES 3.0+ context must be current on the calling thread.
pub(super) unsafe fn link_ui_program(
    vs_src: &str,
    fs_src: &str,
    label: &str,
) -> Result<GLuint, String> {
    // SAFETY: Caller guarantees current GLES context; intermediate shaders are deleted on every path.
    unsafe {
        let vs = compile_ui_shader(GL_VERTEX_SHADER, vs_src, &format!("{label}_vs"))?;
        let fs = match compile_ui_shader(GL_FRAGMENT_SHADER, fs_src, &format!("{label}_fs")) {
            Ok(s) => s,
            Err(err) => {
                glDeleteShader(vs);
                return Err(err);
            }
        };
        let prog = glCreateProgram();
        if prog == 0 {
            glDeleteShader(vs);
            glDeleteShader(fs);
            return Err(format!("glCreateProgram failed for '{label}'"));
        }
        glAttachShader(prog, vs);
        glAttachShader(prog, fs);
        glLinkProgram(prog);
        glDeleteShader(vs);
        glDeleteShader(fs);
        let mut ok: GLint = 0;
        glGetProgramiv(prog, GL_LINK_STATUS, &mut ok);
        if ok == 0 {
            let mut len: GLint = 0;
            glGetProgramiv(prog, GL_INFO_LOG_LENGTH, &mut len);
            let alloc_len = usize::try_from(len.max(1)).unwrap_or(1).min(16 * 1024);
            let mut buf = vec![0u8; alloc_len];
            let mut written: GLsizei = 0;
            glGetProgramInfoLog(
                prog,
                buf.len() as GLsizei,
                &mut written,
                buf.as_mut_ptr().cast(),
            );
            glDeleteProgram(prog);
            let msg = String::from_utf8_lossy(
                &buf[..usize::try_from(written.max(0))
                    .unwrap_or(0)
                    .min(buf.len())],
            )
            .into_owned();
            return Err(format!("UI program '{label}' link failed: {msg}"));
        }
        Ok(prog)
    }
}
