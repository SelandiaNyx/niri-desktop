//! Bounded LRU HiDPI tray icon GPU texture management for [`RailUiOverlayPass`].
//!
//! # Responsibilities
//! - Allocates, updates, and LRU-evicts RGBA8 GLES icon textures capped strictly at
//!   [`MAX_ICON_CACHE_SLOTS`].
//! - Rejects zero/oversized/truncated pixel buffers and `glGenTextures` returning `0`.
//!
//! # Non-Responsibilities
//! - Does NOT decode icon files or premultiply pixels (callers premultiply after validation).

use std::ffi::c_void;

use crate::ffi::gles::*;
use crate::rail::MAX_ICON_CACHE_SLOTS;

use super::validate::{is_valid_icon_rgba_buffer, select_lru_eviction_hash};
use super::{IconGpuSlot, RailUiOverlayPass};

impl RailUiOverlayPass {
    /// Create or update a cached HiDPI tray icon RGBA8 texture, evicting the LRU slot when full.
    ///
    /// # Safety
    /// The owning GLES context must be current on the calling thread.
    pub(super) unsafe fn upload_icon_texture(
        &mut self,
        icon_hash: u64,
        w: u16,
        h: u16,
        premul_rgba: &[u8],
    ) {
        if !is_valid_icon_rgba_buffer(w, h, premul_rgba.len()) {
            return;
        }
        self.icon_clock = self.icon_clock.saturating_add(1);
        let tex = if let Some(slot) = self.icon_textures.get_mut(&icon_hash)
            && slot.tex != 0
        {
            slot.last_used = self.icon_clock;
            slot.tex
        } else {
            self.icon_textures.remove(&icon_hash);
            let mut new_tex: GLuint = 0;
            // SAFETY: Valid current GLES context; check `new_tex != 0` before caching or evicting.
            unsafe {
                glGenTextures(1, &mut new_tex);
            }
            if new_tex == 0 {
                return;
            }
            while let Some(oldest_hash) =
                select_lru_eviction_hash(&self.icon_textures, MAX_ICON_CACHE_SLOTS)
            {
                if let Some(evicted) = self.icon_textures.remove(&oldest_hash)
                    && evicted.tex != 0
                {
                    // SAFETY: Evicted texture handle belongs to the current GLES context and is unreferenced.
                    unsafe { glDeleteTextures(1, &evicted.tex) };
                }
            }
            // SAFETY: `new_tex` is a freshly generated non-zero texture handle in this context.
            unsafe {
                glBindTexture(GL_TEXTURE_2D, new_tex);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            }
            self.icon_textures.insert(
                icon_hash,
                IconGpuSlot {
                    tex: new_tex,
                    last_used: self.icon_clock,
                },
            );
            new_tex
        };

        // SAFETY: `premul_rgba` length and bounds were verified by `is_valid_icon_rgba_buffer`,
        // and `tex` is guaranteed non-zero above.
        unsafe {
            glBindTexture(GL_TEXTURE_2D, tex);
            glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
            glTexImage2D(
                GL_TEXTURE_2D,
                0,
                GL_RGBA8 as GLint,
                GLsizei::from(w),
                GLsizei::from(h),
                0,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                premul_rgba.as_ptr().cast::<c_void>(),
            );
            glBindTexture(GL_TEXTURE_2D, 0);
        }
    }
}
