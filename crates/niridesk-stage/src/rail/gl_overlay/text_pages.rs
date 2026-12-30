//! Submit long rail, tooltip and OSD label lists through one fixed-size
//! texture. Submit old UVs before shelf reuse, including when several
//! monitor scales share storage. No extra contexts or texture allocations.

use super::RailUiOverlayPass;
use super::validate::{checked_atlas_alloc_bytes, is_valid_atlas_upload_rect, sanitize_uv_rect};
use crate::ffi::gles::*;
use crate::ffi::text_atlas::{ATLAS_HEIGHT, ATLAS_WIDTH, TextAtlas, TextAtlasEntry};
use crate::rail::{RailTextAlign, RailTextDraw};
use std::ffi::c_void;

type Sprite<'a> = (&'a RailTextDraw, TextAtlasEntry);

/// Flush in input order. An LRU eviction leaves the previous pixels in
/// place, while a full shelf resets both the pending uploads and the UVs.
/// An empty list requires no GPU access, even if an unused atlas is full.
fn for_each_page(
    atlas: &mut TextAtlas,
    labels: &[RailTextDraw],
    mut submit: impl FnMut(&mut TextAtlas, &[Sprite<'_>]),
) {
    let mut page = Vec::with_capacity(labels.len());
    for label in labels {
        let entry = atlas.resolve_label(
            &label.text,
            label.logical_px,
            label.bold,
            label.mono,
            label.color_rgba,
            |atlas| {
                if !page.is_empty() {
                    submit(atlas, &page);
                    page.clear();
                }
            },
        );
        if let Some(entry) = entry {
            page.push((label, entry));
        }
    }
    if !page.is_empty() {
        submit(atlas, &page);
    }
}

impl RailUiOverlayPass {
    /// # Safety
    /// The owning EGL context, sprite program, VAO and texture unit zero
    /// must remain current throughout the call, just as for icon drawing.
    pub(super) unsafe fn draw_text_pages(
        &self,
        text_atlas: &mut TextAtlas,
        labels: &[RailTextDraw],
        scale: f32,
    ) {
        if self.text_atlas_tex == 0 {
            return;
        }
        for_each_page(text_atlas, labels, |atlas, page| {
            // SAFETY: caller keeps the sprite pipeline current. Binding the
            // fixed texture before the first draw also covers cache hits.
            unsafe {
                glBindTexture(GL_TEXTURE_2D, self.text_atlas_tex);
                self.upload_page(atlas);
                for &(label, entry) in page {
                    let (slot_rect, align) = (label.rect, label.align);
                    let Some(uv) = sanitize_uv_rect(entry.u0, entry.v0, entry.u1, entry.v1) else {
                        continue;
                    };
                    let slot_w = slot_rect.width as f32;
                    let slot_h = slot_rect.height as f32;
                    let draw_w = (entry.width as f32 / scale).min(slot_w);
                    let draw_h = (entry.height as f32 / scale).min(slot_h);
                    if !draw_w.is_finite() || !draw_h.is_finite() || draw_w <= 0.0 || draw_h <= 0.0
                    {
                        continue;
                    }
                    let dx = match align {
                        RailTextAlign::Left => slot_rect.x as f32,
                        RailTextAlign::Center => slot_rect.x as f32 + (slot_w - draw_w) * 0.5,
                        RailTextAlign::Right => slot_rect.x as f32 + (slot_w - draw_w),
                    };
                    let dy = slot_rect.y as f32 + (slot_h - draw_h) * 0.5;
                    if !dx.is_finite() || !dy.is_finite() {
                        continue;
                    }
                    if self.sprite_locs.u_rect >= 0 {
                        glUniform4f(self.sprite_locs.u_rect, dx, dy, draw_w, draw_h);
                    }
                    if self.sprite_locs.u_uv_rect >= 0 {
                        glUniform4f(self.sprite_locs.u_uv_rect, uv[0], uv[1], uv[2], uv[3]);
                    }
                    glDrawArrays(GL_TRIANGLE_STRIP, 0, 4);
                }
            }
        });
    }

    /// # Safety
    /// The atlas texture must be bound on the current sprite texture unit.
    unsafe fn upload_page(&self, text_atlas: &mut TextAtlas) {
        let clear_atlas = text_atlas.take_full_clear_pending();
        let uploads = text_atlas.drain_uploads();
        if clear_atlas || !uploads.is_empty() {
            let clear_bytes = if clear_atlas {
                checked_atlas_alloc_bytes()
            } else {
                None
            };
            // SAFETY: Valid current GLES context and non-zero `text_atlas_tex`; each sub-rect
            // upload is bounds- and length-checked by `is_valid_atlas_upload_rect` before passing
            // `rect.rgba.as_ptr()`, and `ATLAS_WIDTH`/`ATLAS_HEIGHT` fit `GLsizei`.
            unsafe {
                glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
                if let Some(byte_len) = clear_bytes
                    && let Ok(atlas_w) = GLsizei::try_from(ATLAS_WIDTH)
                    && let Ok(atlas_h) = GLsizei::try_from(ATLAS_HEIGHT)
                {
                    let zeros = vec![0_u8; byte_len];
                    glTexSubImage2D(
                        GL_TEXTURE_2D,
                        0,
                        0,
                        0,
                        atlas_w,
                        atlas_h,
                        GL_RGBA,
                        GL_UNSIGNED_BYTE,
                        zeros.as_ptr().cast::<c_void>(),
                    );
                }
                for rect in &uploads {
                    if is_valid_atlas_upload_rect(
                        rect.x,
                        rect.y,
                        rect.width,
                        rect.height,
                        rect.rgba.len(),
                    ) {
                        glTexSubImage2D(
                            GL_TEXTURE_2D,
                            0,
                            rect.x as GLint,
                            rect.y as GLint,
                            rect.width as GLsizei,
                            rect.height as GLsizei,
                            GL_RGBA,
                            GL_UNSIGNED_BYTE,
                            rect.rgba.as_ptr().cast::<c_void>(),
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::IntRect;

    fn label(text: String, logical_px: f32) -> RailTextDraw {
        RailTextDraw {
            rect: IntRect::new(0, 0, 300, 60),
            text,
            logical_px,
            bold: false,
            mono: true,
            color_rgba: [255; 4],
            align: RailTextAlign::Left,
        }
    }

    #[test]
    fn alternating_outputs_reuse_both_rasters_after_warmup() {
        let mut atlas = TextAtlas::new_fallback_only(120, 32);
        let labels = [label("ABC".to_owned(), 12.0)];
        let mut widths = vec![];
        for pass in 0..32 {
            for dpi in [120, 180] {
                atlas.with_draw_scale(dpi, |atlas| {
                    for_each_page(atlas, &labels, |atlas, page| {
                        assert_eq!(page.len(), 1);
                        assert_eq!(atlas.take_full_clear_pending(), pass == 0 && dpi == 120);
                        assert_eq!(atlas.drain_uploads().len(), usize::from(pass == 0));
                        widths.push(page[0].1.width);
                    });
                });
                assert_eq!(atlas.scale_120(), 120);
            }
        }
        assert!(widths[0] < widths[1]);
        assert!(
            widths
                .iter()
                .enumerate()
                .all(|(i, &width)| width == widths[i % 2])
        );
        assert_eq!(
            (
                atlas.entry_count(),
                atlas.cache_hits,
                atlas.cache_misses,
                atlas.resets
            ),
            (2, 62, 2, 0)
        );
    }

    #[test]
    fn overflowing_one_frame_draws_each_sprite_from_its_own_page() {
        let mut atlas = TextAtlas::new_fallback_only(240, 32);
        let labels: Vec<_> = (0..180).map(|i| label(format!("AB{i:03}"), 42.0)).collect();
        let mut pages = 0;
        let mut index = 0;
        for_each_page(&mut atlas, &labels, |atlas, page| {
            pages += 1;
            assert!(atlas.take_full_clear_pending());
            let uploads = atlas.drain_uploads();
            assert_eq!(uploads.len(), page.len());
            assert!(!page.is_empty());
            for (&(label, entry), upload) in page.iter().zip(&uploads) {
                assert_eq!(label, &labels[index]);
                assert_eq!(
                    (entry.x, entry.y, entry.width, entry.height),
                    (upload.x, upload.y, upload.width, upload.height)
                );
                index += 1;
            }
        });
        assert_eq!(index, labels.len());
        assert!(pages > 1);
        assert_eq!(pages, atlas.resets + 1);
    }
}
