//! Ordered OpenGL ES resource teardown and blur-pyramid target release for [`StageGpuPipeline`].
//!
//! # Responsibilities
//! - Provides `release_pyramid_targets` for both resize reallocation (`blur_and_pbo.rs`) and drop.
//! - Implements `Drop` for [`StageGpuPipeline`] freeing pyramid FBOs, color-field FBO, sync fences,
//!   PBO ring, UBO, wallpaper texture, VAO, and shader programs in deterministic order.
//!
//! # Non-Responsibilities
//! - Does NOT handle partial-init cleanup (`gl_helpers::cleanup_partial_init`).
//!
//! # Safety & Invariants
//! - Parent `StageEglContext` must outlive `StageGpuPipeline` and remain current during teardown.

use crate::ffi::gles::{
    glDeleteBuffers, glDeleteProgram, glDeleteSync, glDeleteTextures, glDeleteVertexArrays,
};

use super::super::{PBO_SLOTS, StageGpuPipeline};

impl StageGpuPipeline {
    pub(in crate::gpu_pipeline) fn release_pyramid_targets(&mut self) {
        for slot in [
            &mut self.quarter_src,
            &mut self.lvl8,
            &mut self.lvl16,
            &mut self.blur_out,
        ] {
            if let Some(mut tgt) = slot.take() {
                // SAFETY: Owning GLES context is current during resize and pipeline drop.
                unsafe { tgt.destroy() };
            }
        }
    }
}

impl Drop for StageGpuPipeline {
    fn drop(&mut self) {
        self.release_pyramid_targets();
        // SAFETY: Parent `StageEglContext` outlives `self` and remains valid during teardown.
        unsafe {
            self.color_field_fbo.destroy();
            for fence in &mut self.fences {
                if !fence.is_null() {
                    glDeleteSync(*fence);
                    *fence = std::ptr::null_mut();
                }
            }
            glDeleteBuffers(PBO_SLOTS as i32, self.pbos.as_ptr());
            if self.theme_ubo != 0 {
                glDeleteBuffers(1, &self.theme_ubo);
            }
            if self.wallpaper_tex != 0 {
                glDeleteTextures(1, &self.wallpaper_tex);
            }
            if self.vao != 0 {
                glDeleteVertexArrays(1, &self.vao);
            }
            for prog in [
                self.wallpaper_prog,
                self.blur_down_prog,
                self.blur_up_prog,
                self.rail_prog,
            ] {
                if prog != 0 {
                    glDeleteProgram(prog);
                }
            }
        }
    }
}
