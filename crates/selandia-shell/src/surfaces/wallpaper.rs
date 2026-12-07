//! Surface 6: Native GPU Crossfade `Wallpaper Layer` (`namespace = "selandia-wallpaper"`, `Layer::Background`).
//!
//! Full-bleed `gtk4::Stack` with `StackTransitionType::Crossfade` (`420ms`) alternating between
//! two `gtk4::Picture` slots (`ContentFit::Cover`), replacing `swaybg` with native Vulkan/NGL
//! crossfade transitions and procedural blueprint fallback when no raster file is present.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use selandia_design::{ResolvedTheme, tr};
use selandia_ipc::UiLocale;

use crate::state::ShellModel;
use crate::surfaces::init_layer_window;
use crate::wayland_bridge::install_click_through_guard;

const MAX_WALLPAPER_CACHE: usize = 2;

pub struct WallpaperSurface {
    pub window: gtk4::ApplicationWindow,
    stack: gtk4::Stack,
    pic_a: gtk4::Picture,
    pic_b: gtk4::Picture,
    active_slot_is_a: Rc<Cell<bool>>,
    load_seq: Rc<Cell<u64>>,
    texture_cache: Rc<RefCell<Vec<(String, gdk4::Texture)>>>,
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
        init_layer_window(&window, "selandia-wallpaper", Layer::Background, KeyboardMode::None);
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
        pic_a.set_content_fit(gtk4::ContentFit::Cover);
        pic_a.set_can_shrink(true);
        pic_a.set_hexpand(true);
        pic_a.set_vexpand(true);

        let pic_b = gtk4::Picture::new();
        pic_b.set_content_fit(gtk4::ContentFit::Cover);
        pic_b.set_can_shrink(true);
        pic_b.set_hexpand(true);
        pic_b.set_vexpand(true);

        stack.add_named(&pic_a, Some("slot_a"));
        stack.add_named(&pic_b, Some("slot_b"));
        stack.set_visible_child_name("slot_a");

        window.set_child(Some(&stack));

        let mut surface = Self {
            window,
            stack,
            pic_a,
            pic_b,
            active_slot_is_a: Rc::new(Cell::new(true)),
            load_seq: Rc::new(Cell::new(0)),
            texture_cache: Rc::new(RefCell::new(Vec::with_capacity(MAX_WALLPAPER_CACHE))),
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
                commit_paintable_swap(
                    &self.stack,
                    &self.pic_a,
                    &self.pic_b,
                    &self.active_slot_is_a,
                    &self.load_seq,
                    seq,
                    &cached_tex,
                    duration_ms,
                );
                return;
            }

            // Show immediate procedural backdrop on cold startup before async decode finishes
            if self.pic_a.paintable().is_none() && self.pic_b.paintable().is_none() {
                let fallback = build_procedural_backdrop_texture(theme);
                self.pic_a.set_paintable(Some(&fallback));
            }
            self.using_procedural = false;

            let path_owned = p_str.to_string();
            let stack = self.stack.clone();
            let pic_a = self.pic_a.clone();
            let pic_b = self.pic_b.clone();
            let active_slot = Rc::clone(&self.active_slot_is_a);
            let load_seq_ref = Rc::clone(&self.load_seq);
            let cache_ref = Rc::clone(&self.texture_cache);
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

                if let Some(tex) = decoded {
                    {
                        let mut cache = cache_ref.borrow_mut();
                        cache.retain(|(k, _)| k != &path_owned);
                        if cache.len() >= MAX_WALLPAPER_CACHE {
                            cache.remove(0);
                        }
                        cache.push((path_owned, tex.clone()));
                    }
                    commit_paintable_swap(
                        &stack,
                        &pic_a,
                        &pic_b,
                        &active_slot,
                        &load_seq_ref,
                        seq,
                        &tex,
                        duration_ms,
                    );
                } else {
                    let fallback = build_procedural_backdrop_texture(&fallback_theme);
                    commit_paintable_swap(
                        &stack,
                        &pic_a,
                        &pic_b,
                        &active_slot,
                        &load_seq_ref,
                        seq,
                        &fallback,
                        duration_ms,
                    );
                }
            });
            return;
        }

        self.using_procedural = true;
        let fallback = build_procedural_backdrop_texture(theme);
        commit_paintable_swap(
            &self.stack,
            &self.pic_a,
            &self.pic_b,
            &self.active_slot_is_a,
            &self.load_seq,
            seq,
            &fallback,
            duration_ms,
        );
    }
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
