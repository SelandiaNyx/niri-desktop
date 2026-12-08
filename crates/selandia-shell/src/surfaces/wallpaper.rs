//! Surface 6: Native GPU Crossfade & Multi-Resolution `Wallpaper Layer`
//! (`namespace = "selandia-wallpaper"`, `Layer::Background`).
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
use selandia_design::{ResolvedTheme, tr};
use selandia_ipc::UiLocale;
use selandia_sys::{WallpaperDisplayPrefs, WallpaperFitMode, compute_wallpaper_draw_rect};

use crate::state::ShellModel;
use crate::surfaces::init_layer_window;
use crate::wayland_bridge::install_click_through_guard;

const MAX_WALLPAPER_CACHE: usize = 2;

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
        const NAME: &'static str = "SelandiaAdaptedWallpaperPaintable";
        type Type = super::AdaptedWallpaperPaintable;
        type Interfaces = (gdk4::Paintable,);
    }

    impl ObjectImpl for AdaptedWallpaperPaintable {}

    impl PaintableImpl for AdaptedWallpaperPaintable {
        fn flags(&self) -> gdk4::PaintableFlags {
            gdk4::PaintableFlags::empty()
        }

        fn snapshot(&self, gdk_snapshot: &gdk4::Snapshot, width: f64, height: f64) {
            let vw = width.max(1.0);
            let vh = height.max(1.0);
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

            let has_exposed_bars = dx > 0.5 || dy > 0.5 || (dx + dw) < (vw - 0.5) || (dy + dh) < (vh - 0.5);
            let (bg_r, bg_g, bg_b) = display.bg_rgb_f32();
            snapshot.append_color(&gdk4::RGBA::new(bg_r, bg_g, bg_b, 1.0), &full_rect);

            // Render a soft GPU-blurred ambient fill underneath letterboxed/pillarboxed wallpapers
            // (zero harsh black bars while keeping 100% of the foreground subject uncropped).
            if display.blur_backdrop
                && has_exposed_bars
                && matches!(effective_mode, WallpaperFitMode::Contain | WallpaperFitMode::Center)
            {
                let bg_scale = (vw / mw).max(vh / mh) * 1.12;
                let bw = mw * bg_scale;
                let bh = mh * bg_scale;
                let bx = (vw - bw) * 0.5;
                let by = (vh - bh) * 0.5;
                let blur_rect =
                    gtk4::graphene::Rect::new(bx as f32, by as f32, bw as f32, bh as f32);
                snapshot.push_blur(36.0);
                snapshot.append_texture(&tex, &blur_rect);
                snapshot.pop();
                snapshot.append_color(&gdk4::RGBA::new(bg_r, bg_g, bg_b, 0.36), &full_rect);
            }

            let dst_rect = gtk4::graphene::Rect::new(dx as f32, dy as f32, dw as f32, dh as f32);
            snapshot.append_texture(&tex, &dst_rect);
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
    using_procedural: bool,
}

impl WallpaperSurface {
    pub fn new(app: &gtk4::Application, model: &ShellModel) -> Self {
        let loc = model.locale();
        let window = gtk4::ApplicationWindow::new(app);
        window.set_title(Some(tr(
            loc,
            "Selandia 壁纸背景层",
            "Selandia Wallpaper Backdrop",
        )));
        init_layer_window(
            &window,
            "selandia-wallpaper",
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
            using_procedural: true,
        };
        surface.apply_wallpaper(model.snapshot.wallpaper_path.as_deref(), &model.theme, false);
        surface
    }

    pub fn set_locale(&self, loc: UiLocale) {
        self.window.set_title(Some(tr(
            loc,
            "Selandia 壁纸背景层",
            "Selandia Wallpaper Backdrop",
        )));
    }

    pub fn is_using_procedural(&self) -> bool {
        self.using_procedural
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
        if path.is_some() && self.last_path.as_deref() == path && !self.using_procedural {
            return;
        }
        self.last_path = path.map(str::to_string);

        let seq = self.load_seq.get().wrapping_add(1);
        self.load_seq.set(seq);

        let duration_ms = if animate && !theme.reduced_motion {
            420
        } else {
            0
        };
        let fallback_bg = theme_fallback_rgb(theme);

        if let Some(p_str) = path
            && Path::new(p_str).is_file()
        {
            if let Some(cached_tex) = self
                .texture_cache
                .borrow()
                .iter()
                .find(|(k, _)| k == p_str)
                .map(|(_, t)| t.clone())
            {
                self.using_procedural = false;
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

            // Show immediate procedural backdrop on cold startup before async decode finishes
            if self.pic_a.paintable().is_none() && self.pic_b.paintable().is_none() {
                let fallback = build_procedural_backdrop_texture(theme).upcast::<gdk4::Texture>();
                let wrapped = AdaptedWallpaperPaintable::new(
                    fallback,
                    self.display_prefs.borrow().clone(),
                    fallback_bg,
                    true,
                );
                self.pic_a.set_paintable(Some(&wrapped));
            }
            self.using_procedural = false;

            let path_owned = p_str.to_string();
            let stack = self.stack.clone();
            let pic_a = self.pic_a.clone();
            let pic_b = self.pic_b.clone();
            let active_slot = Rc::clone(&self.active_slot_is_a);
            let load_seq_ref = Rc::clone(&self.load_seq);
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

        self.using_procedural = true;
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

/// Generate a crisp architectural gradient texture (`320×180` bilinearly upscaled by GSK)
/// matching `ResolvedTheme` when running in isolated environments without image files.
fn build_procedural_backdrop_texture(theme: &ResolvedTheme) -> gdk4::MemoryTexture {
    let w = 320usize;
    let h = 180usize;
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
