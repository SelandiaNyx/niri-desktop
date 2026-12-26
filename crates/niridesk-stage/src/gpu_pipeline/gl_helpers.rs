//! Low-level GLES 3.2 helper primitives for [`StageGpuPipeline`](super::StageGpuPipeline).
//!
//! # Responsibilities
//! - Owns [`OffscreenTarget`] allocation (`RGBA8` linear-clamped FBO + texture pair) and deletion.
//! - Provides [`cleanup_partial_init`] to release all partially created GL handles on error paths.
//! - Compiles/links GLSL ES shaders and resolves uniform locations safely.
//!
//! # Non-Responsibilities
//! - Does NOT own wallpaper upload, Dual-Kawase passes, PBO readbacks, or rail rendering.
//!
//! # Safety & Invariants
//! - Every `unsafe fn` here requires a valid owning GLES 3.0+ context current on the calling thread.

use std::ffi::{CStr, CString};

use crate::ffi::gles::{
    GL_CLAMP_TO_EDGE, GL_COLOR_ATTACHMENT0, GL_COMPILE_STATUS, GL_FRAGMENT_SHADER, GL_FRAMEBUFFER,
    GL_FRAMEBUFFER_COMPLETE, GL_INFO_LOG_LENGTH, GL_LINEAR, GL_LINK_STATUS, GL_RGBA, GL_RGBA8,
    GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_TEXTURE_MIN_FILTER, GL_TEXTURE_WRAP_S,
    GL_TEXTURE_WRAP_T, GL_TRUE, GL_UNSIGNED_BYTE, GL_VERTEX_SHADER, GLenum, GLint, GLuint,
    glAttachShader, glBindFramebuffer, glBindTexture, glCheckFramebufferStatus, glCompileShader,
    glCreateProgram, glCreateShader, glDeleteBuffers, glDeleteFramebuffers, glDeleteProgram,
    glDeleteShader, glDeleteTextures, glDeleteVertexArrays, glFramebufferTexture2D, glGenFramebuffers,
    glGenTextures, glGetProgramInfoLog, glGetProgramiv, glGetShaderInfoLog, glGetShaderiv,
    glGetUniformLocation, glLinkProgram, glShaderSource, glTexImage2D, glTexParameteri,
};

use super::PBO_SLOTS;

pub(super) struct OffscreenTarget {
    pub(super) fbo: GLuint,
    pub(super) tex: GLuint,
    pub(super) width: i32,
    pub(super) height: i32,
}

impl OffscreenTarget {
    /// Allocate an `RGBA8` linear-clamped FBO texture pair.
    ///
    /// # Safety
    /// Requires a current GLES 3.0+ context on this thread.
    pub(super) unsafe fn new(width: i32, height: i32) -> Result<Self, String> {
        let w = width.max(1);
        let h = height.max(1);
        let mut tex: GLuint = 0;
        let mut fbo: GLuint = 0;
        // SAFETY: Valid current GLES context; single texture + FBO handle allocated.
        unsafe {
            glGenTextures(1, &mut tex);
            glBindTexture(GL_TEXTURE_2D, tex);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
            glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            glTexImage2D(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8 as GLint,
                w,
                h,
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                std::ptr::null(),
            );
            glGenFramebuffers(1, &mut fbo);
            glBindFramebuffer(GL_FRAMEBUFFER, fbo);
            glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, tex, 0);
            let status = glCheckFramebufferStatus(GL_FRAMEBUFFER);
            glBindFramebuffer(GL_FRAMEBUFFER, 0);
            if status != GL_FRAMEBUFFER_COMPLETE {
                glDeleteFramebuffers(1, &fbo);
                glDeleteTextures(1, &tex);
                return Err(format!(
                    "offscreen FBO {w}x{h} incomplete: status=0x{status:x}"
                ));
            }
        }
        Ok(Self {
            fbo,
            tex,
            width: w,
            height: h,
        })
    }

    /// Delete the FBO and its backing texture.
    ///
    /// # Safety
    /// Requires the owning GLES context to be current on this thread.
    pub(super) unsafe fn destroy(&mut self) {
        // SAFETY: Caller guarantees the owning GLES context is current on this thread.
        unsafe {
            if self.fbo != 0 {
                glDeleteFramebuffers(1, &self.fbo);
                self.fbo = 0;
            }
            if self.tex != 0 {
                glDeleteTextures(1, &self.tex);
                self.tex = 0;
            }
        }
    }
}

/// Release any non-zero GL resources allocated during a partially failed [`StageGpuPipeline::new_for_role`](super::StageGpuPipeline::new_for_role).
///
/// # Safety
/// The owning GLES context must be current on the calling thread, and every non-zero handle must
/// belong to that context and not be deleted again elsewhere.
pub(super) unsafe fn cleanup_partial_init(
    progs: &[GLuint],
    vao: GLuint,
    theme_ubo: GLuint,
    wallpaper_tex: GLuint,
    pbos: &[GLuint; PBO_SLOTS],
    color_field_fbo: Option<&mut OffscreenTarget>,
) {
    // SAFETY: Caller guarantees current GLES context and unique ownership of each non-zero handle.
    unsafe {
        if let Some(fbo) = color_field_fbo {
            fbo.destroy();
        }
        for &pbo in pbos {
            if pbo != 0 {
                glDeleteBuffers(1, &pbo);
            }
        }
        if theme_ubo != 0 {
            glDeleteBuffers(1, &theme_ubo);
        }
        if wallpaper_tex != 0 {
            glDeleteTextures(1, &wallpaper_tex);
        }
        if vao != 0 {
            glDeleteVertexArrays(1, &vao);
        }
        for &prog in progs {
            if prog != 0 {
                glDeleteProgram(prog);
            }
        }
    }
}

/// Look up a uniform location inside a linked GLES program.
///
/// # Safety
/// `program` must be a valid program handle in the current GLES context.
pub(super) unsafe fn uniform_loc(program: GLuint, name: &CStr) -> GLint {
    // SAFETY: Valid program in current GLES context; `name` is NUL-terminated.
    unsafe { glGetUniformLocation(program, name.as_ptr()) }
}

/// Compile a single GLSL ES shader stage, returning its handle or the driver error log.
///
/// # Safety
/// A valid GLES 3.0+ context must be current on the calling thread.
unsafe fn compile_shader(stage: GLenum, src: &str, label: &str) -> Result<GLuint, String> {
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
        if ok != GLint::from(GL_TRUE) {
            let mut log_len: GLint = 0;
            glGetShaderiv(shader, GL_INFO_LOG_LENGTH, &mut log_len);
            let alloc_len = usize::try_from(log_len.max(1)).unwrap_or(1).min(16 * 1024);
            let mut buf = vec![0u8; alloc_len];
            let mut out_len: GLint = 0;
            glGetShaderInfoLog(
                shader,
                buf.len() as i32,
                &mut out_len,
                buf.as_mut_ptr().cast(),
            );
            glDeleteShader(shader);
            let slice_len = usize::try_from(out_len.max(0)).unwrap_or(0).min(buf.len());
            let msg = String::from_utf8_lossy(&buf[..slice_len]);
            return Err(format!("shader '{label}' compile failed: {msg}"));
        }
        Ok(shader)
    }
}

/// Compile and link a vertex+fragment GLES program, cleaning up intermediate shader objects.
///
/// # Safety
/// A valid GLES 3.0+ context must be current on the calling thread.
pub(super) unsafe fn link_program(
    vs_src: &str,
    fs_src: &str,
    label: &str,
) -> Result<GLuint, String> {
    // SAFETY: Caller guarantees current GLES context; intermediate shaders are deleted on every path.
    unsafe {
        let vs = compile_shader(GL_VERTEX_SHADER, vs_src, &format!("{label}.vs"))?;
        let fs = match compile_shader(GL_FRAGMENT_SHADER, fs_src, &format!("{label}.fs")) {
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
        if ok != GLint::from(GL_TRUE) {
            let mut log_len: GLint = 0;
            glGetProgramiv(prog, GL_INFO_LOG_LENGTH, &mut log_len);
            let alloc_len = usize::try_from(log_len.max(1)).unwrap_or(1).min(16 * 1024);
            let mut buf = vec![0u8; alloc_len];
            let mut out_len: GLint = 0;
            glGetProgramInfoLog(
                prog,
                buf.len() as i32,
                &mut out_len,
                buf.as_mut_ptr().cast(),
            );
            glDeleteProgram(prog);
            let slice_len = usize::try_from(out_len.max(0)).unwrap_or(0).min(buf.len());
            let msg = String::from_utf8_lossy(&buf[..slice_len]);
            return Err(format!("program '{label}' link failed: {msg}"));
        }
        Ok(prog)
    }
}
