//! An FBO alone can restore one displayed frame but cannot rescale an old
//! static image on a later configure. Keep its original texture separately
//! until the transaction is committed, without re-reading any source file.

use super::{EglState, OutputSurfaceRenderer, egl, gles};

impl OutputSurfaceRenderer {
    pub(crate) fn hold_texture(&mut self, require_original: bool) -> bool {
        if self.held_texture.is_some()
            || (require_original && self.static_texture.as_ref().is_none_or(|t| t.tex == 0))
        {
            return false;
        }
        self.held_texture = self.static_texture.take();
        true
    }

    pub(crate) fn finish_texture(&mut self, egl: &mut EglState, commit: bool) {
        if !commit {
            std::mem::swap(&mut self.static_texture, &mut self.held_texture);
        }
        if self.held_texture.is_some() {
            // Reuse the existing context checks. In case of context loss
            // preserve the handle for teardown and refuse another transaction.
            std::mem::swap(&mut self.static_texture, &mut self.held_texture);
            self.clear_static_texture(egl);
            std::mem::swap(&mut self.static_texture, &mut self.held_texture);
        }
    }

    pub(crate) fn can_present_image(&self, egl: &EglState, width: u32, height: u32) -> bool {
        self.static_texture.as_ref().is_some_and(|texture| {
            texture.tex != 0 && texture.width == width && texture.height == height
        }) && egl.programs.as_ref().is_some_and(|p| p.image_prog != 0)
            && self.can_present_frame(egl)
    }

    /// Texture allocation can fail even when glGenTextures returned a name.
    /// Fail closed on any GL error during candidate upload or presentation.
    pub(crate) fn pass_succeeded(&self, egl: &mut EglState) -> bool {
        if self.egl_surface == egl::EGL_NO_SURFACE {
            return false;
        }
        // SAFETY: The EGL surface belongs to this renderer. Query GL only
        // after its live context was successfully made current.
        unsafe {
            egl.make_current(self.egl_surface).is_ok() && gles::glGetError() == gles::GL_NO_ERROR
        }
    }

    pub(crate) fn discard_uninstalled_frame(&mut self) {
        self.has_curr_frame = false;
        self.has_prev_frame = false;
    }
}
