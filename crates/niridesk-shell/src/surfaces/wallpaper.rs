//! Surface 6: Native GPU Crossfade & Multi-Resolution `Wallpaper Layer`
//! (`namespace = "niridesk-wallpaper"`, `Layer::Background`).
//!
//! Full-bleed `gtk4::Stack` with `StackTransitionType::Crossfade` (`420ms`) alternating between
//! two `gtk4::Picture` slots (`ContentFit::Fill`) backed by a Vulkan/NGL GSK `gdk4::Paintable`
//! (`AdaptedWallpaperPaintable`) that computes live aspect-ratio adaptation (`auto`, `cover`,
//! `contain`, `stretch`, `center`), focal alignment (`align_x`, `align_y`), linear `zoom`,
//! solid background color fill, and optional GPU-blurred ambient backdrop for letterboxed/pillarboxed
//! wallpapers across arbitrary display resolutions and rotations.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gdk4::subclass::prelude::*;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::{ResolvedTheme, tr};
use niridesk_ipc::UiLocale;
use niridesk_sys::{WallpaperDisplayPrefs, WallpaperFitMode, compute_wallpaper_draw_rect};

use crate::state::ShellModel;
use crate::surfaces::init_layer_window;
use crate::wayland_bridge::install_click_through_guard;

const MAX_WALLPAPER_CACHE: usize = 1;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct AdaptedWallpaperPaintable {
        pub texture: RefCell<Option<gdk4::Texture>>,
        pub display: RefCell<WallpaperDisplayPrefs>,
        pub fallback_bg: RefCell<(f32, f32, f32)>,
        pub is_procedural: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for AdaptedWallpaperPaintable {
        const NAME: &'static str = "NiriDeskAdaptedWallpaperPaintable";
        type Type = super::AdaptedWallpaperPaintable;
        type Interfaces = (gdk4::Paintable,);
    }

    impl ObjectImpl for AdaptedWallpaperPaintable {}

    impl PaintableImpl for AdaptedWallpaperPaintable {
        fn flags(&self) -> gdk4::PaintableFlags {
            gdk4::PaintableFlags::empty()
        }

        fn snapshot(&self, gdk_snapshot: &gdk4::Snapshot, width: f64, height: f64) {
            let vw = if width.is_finite() && width > 1.0 {
                width
            } else {
                1.0
            };
            let vh = if height.is_finite() && height > 1.0 {
                height
            } else {
                1.0
            };
            let Ok(snapshot) = gdk_snapshot.clone().downcast::<gtk4::Snapshot>() else {
                return;
            };
            let full_rect = gtk4::graphene::Rect::new(0.0, 0.0, vw as f32, vh as f32);

            let display = self.display.borrow().clone();
            let tex_opt = self.texture.borrow().clone();
            let Some(tex) = tex_opt else {
                let (r, g, b) = *self.fallback_bg.borrow();
                snapshot.append_color(&gdk4::RGBA::new(r, g, b, 1.0), &full_rect);
                return;
            };

            if self.is_procedural.get() {
                snapshot.append_texture(&tex, &full_rect);
                return;
            }

            let mw = f64::from(tex.width().max(1));
            let mh = f64::from(tex.height().max(1));
            let (dx, dy, dw, dh, effective_mode) =
                compute_wallpaper_draw_rect(vw, vh, mw, mh, &display);

            snapshot.push_clip(&full_rect);

            let has_exposed_bars =
                dx > 0.5 || dy > 0.5 || (dx + dw) < (vw - 0.5) || (dy + dh) < (vh - 0.5);
            let (bg_r, bg_g, bg_b) = display.bg_rgb_f32();
            snapshot.append_color(&gdk4::RGBA::new(bg_r, bg_g, bg_b, 1.0), &full_rect);

            // Render a soft GPU-blurred ambient fill underneath letterboxed/pillarboxed wallpapers
            // (zero harsh black bars while keeping 100% of the foreground subject uncropped).
            if display.blur_backdrop
                && has_exposed_bars
                && matches!(effective_mode, WallpaperFitMode::Contain | WallpaperFitMode::Center)
                && let Some((bx, by, bw, bh)) = compute_ambient_blur_rect(vw, vh, mw, mh)
            {
                let blur_rect = gtk4::graphene::Rect::new(bx, by, bw, bh);
                snapshot.push_blur(36.0);
                snapshot.append_texture(&tex, &blur_rect);
                snapshot.pop();
                snapshot.append_color(&gdk4::RGBA::new(bg_r, bg_g, bg_b, 0.36), &full_rect);
            }

            if let Some((rx, ry, rw, rh)) = sanitize_wallpaper_rect(dx, dy, dw, dh) {
                let dst_rect = gtk4::graphene::Rect::new(rx, ry, rw, rh);
                snapshot.append_texture(&tex, &dst_rect);
            }
            snapshot.pop();
        }
    }
}

glib::wrapper! {
    pub struct AdaptedWallpaperPaintable(ObjectSubclass<imp::AdaptedWallpaperPaintable>)
        @implements gdk4::Paintable;
}

impl AdaptedWallpaperPaintable {
    fn new(
        texture: gdk4::Texture,
        display: WallpaperDisplayPrefs,
        fallback_bg: (f32, f32, f32),
        is_procedural: bool,
    ) -> Self {
        let obj: Self = glib::Object::new();
        let inner = obj.imp();
        *inner.texture.borrow_mut() = Some(texture);
        *inner.display.borrow_mut() = display;
        *inner.fallback_bg.borrow_mut() = fallback_bg;
        inner.is_procedural.set(is_procedural);
        obj
    }

    fn set_display(&self, display: WallpaperDisplayPrefs) {
        *self.imp().display.borrow_mut() = display;
        self.invalidate_contents();
    }
}

pub struct WallpaperSurface {
    pub window: gtk4::ApplicationWindow,
    stack: gtk4::Stack,
    pic_a: gtk4::Picture,
    pic_b: gtk4::Picture,
    active_slot_is_a: Rc<Cell<bool>>,
    load_seq: Rc<Cell<u64>>,
    texture_cache: Rc<RefCell<Vec<(String, gdk4::Texture)>>>,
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

        if gtk4_layer_shell::is_supported() {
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
        surface.apply_wallpaper(model.snapshot.wallpaper_path.as_deref(), &model.theme, false);
        surface
    }

    pub fn set_locale(&self, loc: UiLocale) {
        self.window.set_title(Some(tr(
            loc,
            "NiriDesk 壁纸背景层",
            "NiriDesk Wallpaper Backdrop",
        )));
    }

    pub fn is_using_procedural(&self) -> bool {
        self.using_procedural.get()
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
        self.load_seq.set(self.load_seq.get().wrapping_add(1));
        self.pic_a.set_paintable(gdk4::Paintable::NONE);
        self.pic_b.set_paintable(gdk4::Paintable::NONE);
        self.texture_cache.borrow_mut().clear();
        self.last_path = None;
        self.using_procedural.set(true);
        let was_gl = crate::wayland_bridge::window_uses_gl_renderer(&self.window);
        if self.window.is_visible() {
            crate::surfaces::disarm_window_tooltip_query(&self.window);
            self.window.set_visible(false);
        }
        self.window.set_opacity(1.0);
        if self.window.is_realized() && !self.window.is_visible() {
            if !self.window.is_mapped() {
                WidgetExt::unrealize(&self.window);
                if was_gl {
                    crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
                }
                crate::daemon::trim_allocator_memory();
            } else {
                // Defer `unrealize` until after the active frame finishes unmapping so GTK4 never
                // violates `GDK_FRAME_PREPARING`.
                let win = self.window.clone();
                glib::idle_add_local_once(move || {
                    if !win.is_visible() && !win.is_mapped() && win.is_realized() {
                        let deferred_was_gl = crate::wayland_bridge::window_uses_gl_renderer(&win);
                        WidgetExt::unrealize(&win);
                        if deferred_was_gl {
                            crate::wayland_bridge::schedule_gl_dmabuf_reclaim();
                        }
                        crate::daemon::trim_allocator_memory();
                    }
                });
            }
        }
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
            let stack = self.stack.clone();
            let pic_a = self.pic_a.clone();
            let pic_b = self.pic_b.clone();
            let active_slot = Rc::clone(&self.active_slot_is_a);
            let load_seq_ref = Rc::clone(&self.load_seq);
            let proc_ref = Rc::clone(&self.using_procedural);
            let cache_ref = Rc::clone(&self.texture_cache);
            let prefs_ref = Rc::clone(&self.display_prefs);
            let fallback_theme = theme.clone();

            glib::MainContext::default().spawn_local(async move {
                let path_for_decode = path_owned.clone();
                let decoded = gio::spawn_blocking(move || {
                    gdk4::Texture::from_filename(Path::new(&path_for_decode)).ok()
                })
                .await
                .ok()
                .flatten();

                if load_seq_ref.get() != seq {
                    return;
                }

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
                    let fallback =
                        build_procedural_backdrop_texture(&fallback_theme).upcast::<gdk4::Texture>();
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

fn theme_fallback_rgb(theme: &ResolvedTheme) -> (f32, f32, f32) {
    let c = theme.roles.surface_sunken;
    (
        f32::from(c.r) / 255.0,
        f32::from(c.g) / 255.0,
        f32::from(c.b) / 255.0,
    )
}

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
        let old_pic = inactive_pic.clone();
        let seq_check = Rc::clone(load_seq);
        glib::timeout_add_local_once(
            Duration::from_millis(u64::from(duration_ms) + 40),
            move || {
                if seq_check.get() == expected_seq {
                    old_pic.set_paintable(gdk4::Paintable::NONE);
                }
            },
        );
    }
}

/// Generate a crisp architectural gradient texture (`160×90` bilinearly upscaled by GSK)
/// matching `ResolvedTheme` when running in isolated environments without image files.
fn build_procedural_backdrop_texture(theme: &ResolvedTheme) -> gdk4::MemoryTexture {
    let w = 160usize;
    let h = 90usize;
    let stride = w * 4;
    let mut buf = vec![0u8; stride * h];

    let bg = theme.roles.background;
    let sunken = theme.roles.surface_sunken;
    let accent = theme.roles.accent;

    for y in 0..h {
        let ty = (y as f64) / (h as f64);
        for x in 0..w {
            let tx = (x as f64) / (w as f64);
            let glow = ((1.0 - tx) * (1.0 - ty)).powi(2) * 0.16;
            let base = sunken.mix(bg, ty * 0.85).mix(accent, glow);
            let off = y * stride + x * 4;
            // RGBA8
            buf[off] = base.r;
            buf[off + 1] = base.g;
            buf[off + 2] = base.b;
            buf[off + 3] = 255;
        }
    }

    let bytes = glib::Bytes::from_owned(buf);
    gdk4::MemoryTexture::new(
        w as i32,
        h as i32,
        gdk4::MemoryFormat::R8g8b8a8,
        &bytes,
        stride,
    )
}

pub(crate) fn sanitize_wallpaper_rect(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> Option<(f32, f32, f32, f32)> {
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0
    {
        return None;
    }
    let rw = (w as f32).max(1.0);
    let rh = (h as f32).max(1.0);
    Some((x as f32, y as f32, rw, rh))
}

pub(crate) fn compute_ambient_blur_rect(
    vw: f64,
    vh: f64,
    mw: f64,
    mh: f64,
) -> Option<(f32, f32, f32, f32)> {
    if !vw.is_finite() || !vh.is_finite() || !mw.is_finite() || !mh.is_finite() || mw <= 0.0 || mh <= 0.0 {
        return None;
    }
    let bg_scale = ((vw / mw).max(vh / mh) * 1.12).clamp(0.01, 256.0);
    let bw = mw * bg_scale;
    let bh = mh * bg_scale;
    let bx = (vw - bw) * 0.5;
    let by = (vh - bh) * 0.5;
    sanitize_wallpaper_rect(bx, by, bw, bh)
}

pub(crate) fn resolve_crossfade_duration_ms(
    prefs: &WallpaperDisplayPrefs,
    animate: bool,
    reduced_motion: bool,
) -> u32 {
    if !animate || reduced_motion {
        return 0;
    }
    if prefs.transition.trim().eq_ignore_ascii_case("none") {
        return 0;
    }
    if !prefs.duration.is_finite() {
        return 600;
    }
    (prefs.duration * 1000.0).round().clamp(120.0, 1500.0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crossfade_duration_honors_prefs_reduced_motion_and_clamping() {
        let mut prefs = WallpaperDisplayPrefs {
            duration: 0.6,
            ..Default::default()
        };
        assert_eq!(resolve_crossfade_duration_ms(&prefs, true, false), 600);
        assert_eq!(resolve_crossfade_duration_ms(&prefs, false, false), 0);
        assert_eq!(resolve_crossfade_duration_ms(&prefs, true, true), 0);

        prefs.duration = 0.02;
        assert_eq!(resolve_crossfade_duration_ms(&prefs, true, false), 120);

        prefs.duration = 4.5;
        assert_eq!(resolve_crossfade_duration_ms(&prefs, true, false), 1500);

        prefs.duration = f64::NAN;
        assert_eq!(resolve_crossfade_duration_ms(&prefs, true, false), 600);

        prefs.transition = "none".to_string();
        assert_eq!(resolve_crossfade_duration_ms(&prefs, true, false), 0);
    }

    #[test]
    fn wallpaper_rect_sanitization_handles_extreme_ratios_and_degenerate_inputs() {
        assert_eq!(sanitize_wallpaper_rect(f64::NAN, 0.0, 100.0, 100.0), None);
        assert_eq!(sanitize_wallpaper_rect(0.0, 0.0, 0.0, 100.0), None);
        assert_eq!(sanitize_wallpaper_rect(0.0, 0.0, -5.0, 100.0), None);

        // Extreme 32:9 ultrawide (5120x1440) with 9:16 portrait media (1080x1920)
        let prefs = WallpaperDisplayPrefs::default();
        let (dx, dy, dw, dh, _) = compute_wallpaper_draw_rect(5120.0, 1440.0, 1080.0, 1920.0, &prefs);
        let draw = sanitize_wallpaper_rect(dx, dy, dw, dh).expect("valid 32:9 rect");
        assert!(draw.2.is_finite() && draw.2 >= 1.0);
        assert!(draw.3.is_finite() && draw.3 >= 1.0);
        let blur = compute_ambient_blur_rect(5120.0, 1440.0, 1080.0, 1920.0).expect("valid blur rect");
        assert!(blur.2 >= 5120.0 && blur.3 >= 1440.0);

        // Extreme 9:16 portrait display (2160x3840) with 32:9 panorama (3840x1080)
        let (dx2, dy2, dw2, dh2, _) =
            compute_wallpaper_draw_rect(2160.0, 3840.0, 3840.0, 1080.0, &prefs);
        let draw2 = sanitize_wallpaper_rect(dx2, dy2, dw2, dh2).expect("valid 9:16 rect");
        assert!(draw2.2.is_finite() && draw2.3.is_finite());
        assert!(compute_ambient_blur_rect(2160.0, 3840.0, 0.0, 1080.0).is_none());
    }

    #[test]
    fn mixed_media_suspend_releases_textures_and_resume_seeds_active_slot() {
        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            let app = gtk4::Application::builder()
                .application_id("org.niridesk.Shell.WallpaperUnit")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();
            let store = niridesk_sys::StateStore::open_in_memory().unwrap();
            let model = ShellModel::new(true, store, niridesk_sys::UserDesktopState::default());
            let mut wp = WallpaperSurface::new(&app, &model);

            // Seed cache + flip stack to `slot_b` (`active_slot_is_a = false`), then suspend
            // as if `niridesk-wallpaperd` took over `Layer::Background`.
            let bytes = glib::Bytes::from_static(&[57, 197, 187, 255]);
            let tex = gdk4::MemoryTexture::new(1, 1, gdk4::MemoryFormat::R8g8b8a8, &bytes, 4)
                .upcast::<gdk4::Texture>();
            wp.texture_cache
                .borrow_mut()
                .push(("/tmp/fake-wp.png".to_string(), tex));
            wp.active_slot_is_a.set(false);
            wp.stack.set_visible_child_name("slot_b");
            assert_eq!(wp.texture_cache_len(), 1);

            wp.suspend_for_external();
            assert_eq!(wp.texture_cache_len(), 0);
            assert!(!wp.has_active_paintable());
            assert!(wp.pic_a.paintable().is_none());
            assert!(wp.pic_b.paintable().is_none());
            assert!(!wp.window.is_visible());
            assert!((wp.window.opacity() - 1.0).abs() < f64::EPSILON);

            // Switching back from external renderer with `None` or procedural fallback must
            // populate the active stack slot cleanly instead of leaving an empty black child.
            wp.apply_wallpaper(None, &model.theme, false);
            assert!(wp.has_active_paintable());
            assert!(wp.pic_b.paintable().is_some());
        });
    }
}
