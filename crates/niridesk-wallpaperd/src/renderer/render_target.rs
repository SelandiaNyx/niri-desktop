//! Offscreen RGBA FBO `RenderTarget` allocation/resize/teardown and `StaticTexture` handle.

use std::ptr;

use super::gl_programs::RenderError;
use crate::ffi::gles::{self, GLint, GLuint};

/// Offscreen GLES RGBA8 FBO + texture slot used for ping-pong GPU crossfade snapshots.
pub(super) struct RenderTarget {
    pub(super) fbo: GLuint,
    pub(super) tex: GLuint,
    pub(super) width: i32,
    pub(super) height: i32,
}

impl RenderTarget {
    /// Create an offscreen RGBA8 framebuffer and backing texture.
    ///
    /// # Safety
    /// Caller must have a valid `EglContext` current on the calling thread.
    pub(super) unsafe fn create(width: i32, height: i32) -> Result<Self, RenderError> {
        let w = width.max(1);
        let h = height.max(1);
        // SAFETY: Caller guarantees active GLES context.
        unsafe {
            let mut tex = 0_u32;
            gles::glGenTextures(1, &mut tex);
            if tex == 0 {
                return Err(RenderError::FramebufferIncomplete { status: 0 });
            }
            gles::glBindTexture(gles::GL_TEXTURE_2D, tex);
            gles::glTexParameteri(gles::GL_TEXTURE_2D, gles::GL_TEXTURE_MIN_FILTER, gles::GL_LINEAR);
            gles::glTexParameteri(gles::GL_TEXTURE_2D, gles::GL_TEXTURE_MAG_FILTER, gles::GL_LINEAR);
            gles::glTexParameteri(
                gles::GL_TEXTURE_2D,
                gles::GL_TEXTURE_WRAP_S,
                gles::GL_CLAMP_TO_EDGE,
            );
            gles::glTexParameteri(
                gles::GL_TEXTURE_2D,
                gles::GL_TEXTURE_WRAP_T,
                gles::GL_CLAMP_TO_EDGE,
            );
            gles::glTexImage2D(
                gles::GL_TEXTURE_2D,
                0,
                gles::GL_RGBA8 as GLint,
                w,
                h,
                0,
                gles::GL_RGBA,
                gles::GL_UNSIGNED_BYTE,
                ptr::null(),
            );
            gles::glBindTexture(gles::GL_TEXTURE_2D, 0);

            let mut fbo = 0_u32;
            gles::glGenFramebuffers(1, &mut fbo);
            if fbo == 0 {
                gles::glDeleteTextures(1, &tex);
                return Err(RenderError::FramebufferIncomplete { status: 0 });
            }
            gles::glBindFramebuffer(gles::GL_FRAMEBUFFER, fbo);
            gles::glFramebufferTexture2D(
                gles::GL_FRAMEBUFFER,
                gles::GL_COLOR_ATTACHMENT0,
                gles::GL_TEXTURE_2D,
                tex,
                0,
            );
            let status = gles::glCheckFramebufferStatus(gles::GL_FRAMEBUFFER);
            gles::glBindFramebuffer(gles::GL_FRAMEBUFFER, 0);
            if status != gles::GL_FRAMEBUFFER_COMPLETE {
                gles::glDeleteFramebuffers(1, &fbo);
                gles::glDeleteTextures(1, &tex);
                return Err(RenderError::FramebufferIncomplete { status });
            }

            Ok(Self {
                fbo,
                tex,
                width: w,
                height: h,
            })
        }
    }

    /// Reallocate the backing texture if `(width, height)` changed.
    ///
    /// # Safety
    /// Caller must have the owning `EglContext` current on the calling thread.
    pub(super) unsafe fn ensure_size(&mut self, width: i32, height: i32) -> Result<(), RenderError> {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h {
            return Ok(());
        }
        // SAFETY: Caller guarantees active GLES context.
        unsafe {
            gles::glBindTexture(gles::GL_TEXTURE_2D, self.tex);
            gles::glTexImage2D(
                gles::GL_TEXTURE_2D,
                0,
                gles::GL_RGBA8 as GLint,
                w,
                h,
                0,
                gles::GL_RGBA,
                gles::GL_UNSIGNED_BYTE,
                ptr::null(),
            );
            gles::glBindTexture(gles::GL_TEXTURE_2D, 0);
        }
        self.width = w;
        self.height = h;
        Ok(())
    }

    /// Delete the offscreen FBO and backing texture owned by `self`.
    ///
    /// # Safety
    /// Caller must have the owning `EglContext` current on the calling thread.
    pub(super) unsafe fn destroy(&mut self) {
        // SAFETY: Caller guarantees active GLES context.
        unsafe {
            if self.fbo != 0 {
                gles::glDeleteFramebuffers(1, &self.fbo);
                self.fbo = 0;
            }
            if self.tex != 0 {
                gles::glDeleteTextures(1, &self.tex);
                self.tex = 0;
            }
        }
    }
}

pub(super) struct StaticTexture {
    pub(super) tex: GLuint,
    pub(super) width: u32,
    pub(super) height: u32,
}


