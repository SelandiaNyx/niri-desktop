//! `WallpaperSurface` Layer-Shell dual-slot crossfade controller and bounded image loader.
//!
//! # Responsibilities
//! - Owns the `niridesk-wallpaper` `Layer::Background` window and alternating `gtk4::Picture`
//!   crossfade slots.
//! - Suspends/unrealizes GTK4 wallpaper DMA-BUFs cleanly once an external renderer takes over.
//! - Loads image files off-thread via single-open bounded `fs_safe::read_bytes_bounded_strict`
//!   (`64 MiB` cap) + `gdk4::Texture::from_bytes`.
//!
//! # Safety & Invariants
//! - Async futures, idle callbacks, and crossfade cleanup timers capture `glib::WeakRef` handles
//!   so destroyed or suspended surfaces never leak.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::{ResolvedTheme, tr};
use niridesk_ipc::UiLocale;
use niridesk_sys::WallpaperDisplayPrefs;
use niridesk_sys::fs_safe::read_bytes_bounded_strict;

use super::paintable::{
    AdaptedWallpaperPaintable, build_procedural_backdrop_texture, resolve_crossfade_duration_ms,
    theme_fallback_rgb,
};
use crate::state::ShellModel;
use crate::surfaces::init_layer_window;
use crate::wayland_bridge::install_click_through_guard;

const MAX_WALLPAPER_CACHE: usize = 1;
pub(super) const MAX_WALLPAPER_FILE_BYTES: usize = 64 * 1024 * 1024;

/// Single-open zero-TOCTOU bounded wallpaper decoder (`64 MiB` cap).
/// Follows valid user wallpaper symlinks while rejecting directories, FIFOs, and oversized files.
pub(super) fn decode_wallpaper_texture_bounded(path: &Path) -> Option<gdk4::Texture> {
    let bytes = read_bytes_bounded_strict(path, MAX_WALLPAPER_FILE_BYTES, false).ok()?;
    gdk4::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok()
}

mod ownership;

use ownership::BackdropOwner;

pub struct WallpaperSurface {
    owner: BackdropOwner,
    request_id: u64,
    announce_request: Option<bool>,
    pub window: gtk4::ApplicationWindow,
    pub(super) stack: gtk4::Stack,
    pub(super) pic_a: gtk4::Picture,
    pub(super) pic_b: gtk4::Picture,
    pub(super) active_slot_is_a: Rc<Cell<bool>>,
    load_seq: Rc<Cell<u64>>,
    pub(super) texture_cache: Rc<RefCell<Vec<(String, gdk4::Texture)>>>,
    display_prefs: Rc<RefCell<WallpaperDisplayPrefs>>,
    last_path: Option<String>,
    using_procedural: Rc<Cell<bool>>,
}

impl WallpaperSurface {
    pub fn new(app: &gtk4::Application, model: &ShellModel) -> Self {
        let loc = model.locale();
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some(tr(
            loc,
            "NiriDesk 壁纸背景层",
            "NiriDesk Wallpaper Backdrop",
        )));
        init_layer_window(
            &window,
            "niridesk-wallpaper",
            Layer::Background,
            KeyboardMode::None,
        );
        install_click_through_guard(&window);

        if crate::wayland_bridge::layer_shell_supported() {
            window.set_exclusive_zone(-1);
            for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
                window.set_anchor(edge, true);
                window.set_margin(edge, 0);
            }
        }

        let stack = gtk4::Stack::new();
        stack.set_transition_type(gtk4::StackTransitionType::Crossfade);
        stack.set_transition_duration(420);
        stack.set_hexpand(true);
        stack.set_vexpand(true);

        let pic_a = gtk4::Picture::new();
        pic_a.set_content_fit(gtk4::ContentFit::Fill);
        pic_a.set_can_shrink(true);
        pic_a.set_hexpand(true);
        pic_a.set_vexpand(true);

        let pic_b = gtk4::Picture::new();
        pic_b.set_content_fit(gtk4::ContentFit::Fill);
        pic_b.set_can_shrink(true);
        pic_b.set_hexpand(true);
        pic_b.set_vexpand(true);

        stack.add_named(&pic_a, Some("slot_a"));
        stack.add_named(&pic_b, Some("slot_b"));
        stack.set_visible_child_name("slot_a");

        window.set_child(Some(&stack));

        let initial_display = model.wallpaper_display.clone();
        let mut surface = Self {
            owner: BackdropOwner::Gtk,
            request_id: 0,
            announce_request: None,
            window,
            stack,
            pic_a,
            pic_b,
            active_slot_is_a: Rc::new(Cell::new(true)),
            load_seq: Rc::new(Cell::new(0)),
            texture_cache: Rc::new(RefCell::new(Vec::with_capacity(MAX_WALLPAPER_CACHE))),
            display_prefs: Rc::new(RefCell::new(initial_display)),
            last_path: None,
            using_procedural: Rc::new(Cell::new(true)),
        };
        surface.apply_wallpaper(
            model.snapshot.wallpaper_path.as_deref(),
            &model.theme,
            false,
        );
        surface
    }

    pub fn set_locale(&self, loc: UiLocale) {
        self.window.set_title(Some(tr(
            loc,
            "NiriDesk 壁纸背景层",
            "NiriDesk Wallpaper Backdrop",
        )));
    }

    pub fn has_active_paintable(&self) -> bool {
        let active_pic = if self.active_slot_is_a.get() {
            &self.pic_a
        } else {
            &self.pic_b
        };
        active_pic.paintable().is_some()
    }

    #[cfg(test)]
    pub(crate) fn texture_cache_len(&self) -> usize {
        self.texture_cache.borrow().len()
    }

    /// Release retained static wallpaper textures, cancel in-flight decodes, and safely unrealize
    /// GTK4's `64 MiB` (`2 × 32 MiB` @ 4K) wallpaper DMA-BUF surface once an external
    /// `Layer::Background` renderer (`niridesk-stage` / `niridesk-wallpaperd`) owns the screen.
    pub fn suspend_for_external(&mut self) {
        let seq = self.load_seq.get().wrapping_add(1);
        self.load_seq.set(seq);
        self.pic_a.set_paintable(gdk4::Paintable::NONE);
        self.pic_b.set_paintable(gdk4::Paintable::NONE);
        self.texture_cache.borrow_mut().clear();
        self.last_path = None;
        self.using_procedural.set(true);
        let seq_for_unmap = Rc::clone(&self.load_seq);
        let seq_for_reclaim = Rc::clone(&self.load_seq);
        let win_w = self.window.downgrade();
        // Route hiding through `unmap_window_when_frame_idle` with `load_seq` generation guarding
        // so rapid resume (`apply_wallpaper`) cancels a stale suspend and `set_visible(false)` is
        // never invoked while a frame is incomplete or `GDK_FRAME_PREPARING`.
        crate::surfaces::unmap_window_when_frame_idle(
            self.window.clone(),
            move || seq_for_unmap.get() == seq,
            move || {
                let Some(win) = win_w.upgrade() else {
                    return;
                };
                win.set_opacity(1.0);
                schedule_safe_wallpaper_unrealize(win.downgrade(), seq_for_reclaim, seq, 0);
            },
        );
    }

    /// Update fit mode, alignment, zoom, blur backdrop, or background color immediately
    /// in `< 1ms` without re-decoding the active image texture.
    pub fn apply_display_prefs(&self, prefs: WallpaperDisplayPrefs) {
        *self.display_prefs.borrow_mut() = prefs.clone();
        for pic in [&self.pic_a, &self.pic_b] {
            if let Some(paintable) = pic.paintable()
                && let Ok(adapted) = paintable.downcast::<AdaptedWallpaperPaintable>()
            {
                adapted.set_display(prefs.clone());
            }
            pic.queue_draw();
        }
    }

    /// Load `path` off-thread into the inactive `GtkPicture` slot and GPU-crossfade over `420ms`
    /// without stalling the GTK4 main loop or leaking Vulkan DMA-BUF file descriptors.
    pub fn apply_wallpaper(&mut self, path: Option<&str>, theme: &ResolvedTheme, animate: bool) {
        if path.is_some()
            && self.last_path.as_deref() == path
            && !self.using_procedural.get()
            && self.has_active_paintable()
        {
            return;
        }
        self.last_path = path.map(str::to_string);

        let seq = self.load_seq.get().wrapping_add(1);
        self.load_seq.set(seq);

        let duration_ms = {
            let prefs = self.display_prefs.borrow();
            resolve_crossfade_duration_ms(&prefs, animate, theme.reduced_motion)
        };
        let fallback_bg = theme_fallback_rgb(theme);

        if let Some(p_str) = path
            && !p_str.is_empty()
        {
            if let Some(cached_tex) = self
                .texture_cache
                .borrow()
                .iter()
                .find(|(k, _)| k == p_str)
                .map(|(_, t)| t.clone())
            {
                self.using_procedural.set(false);
                let wrapped = AdaptedWallpaperPaintable::new(
                    cached_tex,
                    self.display_prefs.borrow().clone(),
                    fallback_bg,
                    false,
                );
                commit_paintable_swap(
                    &self.stack,
                    &self.pic_a,
                    &self.pic_b,
                    &self.active_slot_is_a,
                    &self.load_seq,
                    seq,
                    &wrapped,
                    duration_ms,
                );
                return;
            }

            // Seed the currently visible stack slot immediately so neither cold startup nor
            // resuming from `suspend_for_external()` ever maps a blank/black surface before
            // async image decoding completes (even when `slot_b` is active).
            if !self.has_active_paintable() {
                let fallback = build_procedural_backdrop_texture(theme).upcast::<gdk4::Texture>();
                let wrapped = AdaptedWallpaperPaintable::new(
                    fallback,
                    self.display_prefs.borrow().clone(),
                    fallback_bg,
                    true,
                );
                let active_pic = if self.active_slot_is_a.get() {
                    &self.pic_a
                } else {
                    &self.pic_b
                };
                active_pic.set_paintable(Some(&wrapped));
            }
            let path_owned = p_str.to_string();
            let stack_w = self.stack.downgrade();
            let pic_a_w = self.pic_a.downgrade();
            let pic_b_w = self.pic_b.downgrade();
            let active_slot = Rc::clone(&self.active_slot_is_a);
            let load_seq_ref = Rc::clone(&self.load_seq);
            let proc_ref = Rc::clone(&self.using_procedural);
            let cache_ref = Rc::clone(&self.texture_cache);
            let prefs_ref = Rc::clone(&self.display_prefs);
            let fallback_theme = theme.clone();

            glib::MainContext::default().spawn_local(async move {
                let path_for_decode = path_owned.clone();
                let decoded = gio::spawn_blocking(move || {
                    decode_wallpaper_texture_bounded(Path::new(&path_for_decode))
                })
                .await
                .ok()
                .flatten();

                if load_seq_ref.get() != seq {
                    return;
                }
                let (Some(stack), Some(pic_a), Some(pic_b)) =
                    (stack_w.upgrade(), pic_a_w.upgrade(), pic_b_w.upgrade())
                else {
                    return;
                };

                let cur_prefs = prefs_ref.borrow().clone();
                if let Some(tex) = decoded {
                    {
                        let mut cache = cache_ref.borrow_mut();
                        cache.retain(|(k, _)| k != &path_owned);
                        if cache.len() >= MAX_WALLPAPER_CACHE {
                            cache.remove(0);
                        }
                        cache.push((path_owned, tex.clone()));
                    }
                    proc_ref.set(false);
                    let wrapped =
                        AdaptedWallpaperPaintable::new(tex, cur_prefs, fallback_bg, false);
                    commit_paintable_swap(
                        &stack,
                        &pic_a,
                        &pic_b,
                        &active_slot,
                        &load_seq_ref,
                        seq,
                        &wrapped,
                        duration_ms,
                    );
                } else {
                    proc_ref.set(true);
                    let fallback = build_procedural_backdrop_texture(&fallback_theme)
                        .upcast::<gdk4::Texture>();
                    let wrapped =
                        AdaptedWallpaperPaintable::new(fallback, cur_prefs, fallback_bg, true);
                    commit_paintable_swap(
                        &stack,
                        &pic_a,
                        &pic_b,
                        &active_slot,
                        &load_seq_ref,
                        seq,
                        &wrapped,
                        duration_ms,
                    );
                }
            });
            return;
        }

        self.using_procedural.set(true);
        let fallback = build_procedural_backdrop_texture(theme).upcast::<gdk4::Texture>();
        let wrapped = AdaptedWallpaperPaintable::new(
            fallback,
            self.display_prefs.borrow().clone(),
            fallback_bg,
            true,
        );
        commit_paintable_swap(
            &self.stack,
            &self.pic_a,
            &self.pic_b,
            &self.active_slot_is_a,
            &self.load_seq,
            seq,
            &wrapped,
            duration_ms,
        );
    }
}

impl Drop for WallpaperSurface {
    fn drop(&mut self) {
        // Cancel any in-flight async decode or pending crossfade slot cleanup so a dropped
        // surface never mutates an orphaned ApplicationWindow still registered on the app.
        self.load_seq.set(self.load_seq.get().wrapping_add(1));
    }
}

const WALLPAPER_UNREALIZE_RETRY_MS: u64 = 24;
const MAX_WALLPAPER_INCOMPLETE_RETRIES: u8 = 44;
const MAX_WALLPAPER_PREPARING_RETRIES: u8 = 125;

/// Disarm tooltips and unrealize a hidden/unmapped wallpaper window only after `GdkFrameClock`
/// reports zero incomplete/`GDK_FRAME_PREPARING` frames, guarded by `load_seq`.
fn schedule_safe_wallpaper_unrealize(
    win_w: glib::WeakRef<gtk4::ApplicationWindow>,
    load_seq: Rc<Cell<u64>>,
    expected_seq: u64,
    retries: u8,
) {
    let Some(win) = win_w.upgrade() else {
        return;
    };
    if load_seq.get() != expected_seq || win.is_visible() || !win.is_realized() {
        return;
    }
    let preparing = crate::surfaces::surface_is_frame_preparing(&win);
    let busy = win.is_mapped() || preparing || crate::surfaces::surface_has_incomplete_frame(&win);
    if busy {
        let cap = if preparing {
            MAX_WALLPAPER_PREPARING_RETRIES
        } else {
            MAX_WALLPAPER_INCOMPLETE_RETRIES
        };
        if retries < cap {
            if retries == 0 && win.is_mapped() {
                glib::idle_add_local_once(move || {
                    schedule_safe_wallpaper_unrealize(
                        win_w,
                        load_seq,
                        expected_seq,
                        retries.saturating_add(1),
                    );
                });
            } else {
                glib::timeout_add_local_once(
                    Duration::from_millis(WALLPAPER_UNREALIZE_RETRY_MS),
                    move || {
                        schedule_safe_wallpaper_unrealize(
                            win_w,
                            load_seq,
                            expected_seq,
                            retries.saturating_add(1),
                        );
                    },
                );
            }
        } else {
            tracing::warn!(
                retries,
                preparing,
                "skipping wallpaper unrealize after frame-clock ceiling"
            );
        }
        return;
    }
    crate::surfaces::disarm_window_tooltip_query(&win);
    let was_gl = crate::wayland_bridge::window_uses_gl_renderer(&win);
    WidgetExt::unrealize(&win);
    if was_gl {
        crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
    }
    crate::daemon::trim_allocator_memory();
}

// Flat GTK stack/picture refs + sequence guard (8 args) avoid a single-use swap struct.
#[allow(clippy::too_many_arguments)]
fn commit_paintable_swap(
    stack: &gtk4::Stack,
    pic_a: &gtk4::Picture,
    pic_b: &gtk4::Picture,
    active_slot_is_a: &Rc<Cell<bool>>,
    load_seq: &Rc<Cell<u64>>,
    expected_seq: u64,
    paintable: &impl IsA<gdk4::Paintable>,
    duration_ms: u32,
) {
    let animate = duration_ms > 0;
    let target_slot_a = if animate {
        !active_slot_is_a.get()
    } else {
        active_slot_is_a.get()
    };
    let (target_pic, inactive_pic) = if target_slot_a {
        (pic_a, pic_b)
    } else {
        (pic_b, pic_a)
    };

    target_pic.set_paintable(Some(paintable));
    stack.set_transition_duration(duration_ms);
    stack.set_visible_child_name(if target_slot_a { "slot_a" } else { "slot_b" });
    active_slot_is_a.set(target_slot_a);

    // Release the inactive slot's Vulkan/GL texture reference once crossfade finishes!
    if duration_ms == 0 {
        inactive_pic.set_paintable(gdk4::Paintable::NONE);
    } else {
        let old_pic_w = inactive_pic.downgrade();
        let seq_check = Rc::clone(load_seq);
        glib::timeout_add_local_once(
            Duration::from_millis(u64::from(duration_ms) + 40),
            move || {
                if seq_check.get() == expected_seq
                    && let Some(old_pic) = old_pic_w.upgrade()
                {
                    old_pic.set_paintable(gdk4::Paintable::NONE);
                }
            },
        );
    }
}
