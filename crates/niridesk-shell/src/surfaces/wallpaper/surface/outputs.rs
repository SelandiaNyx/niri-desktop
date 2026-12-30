//! Own one GTK layer per valid GDK monitor while sharing the source
//! pictures and crossfade state. Bind by live monitor identity, never by
//! connector text or position. No decoder runs when a display is added.

#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::{WallpaperSurface, schedule_safe_wallpaper_unrealize};
use crate::surfaces::{
    init_layer_window, retire_and_destroy_transient_window, unmap_window_when_frame_idle,
};
use crate::wayland_bridge::{install_click_through_guard, layer_shell_supported};

/// The primary window owns the current pictures. All other GTK windows
/// only reference those paintables and compute their own snapshot geometry.
pub(super) struct Canvas {
    pub(super) window: gtk4::ApplicationWindow,
    pub(super) stack: gtk4::Stack,
    pub(super) pic_a: gtk4::Picture,
    pub(super) pic_b: gtk4::Picture,
}

impl Canvas {
    pub(super) fn new(app: &gtk4::Application, loc: UiLocale) -> Self {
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
        Self {
            window,
            stack,
            pic_a,
            pic_b,
        }
    }
}

#[derive(Default)]
pub(super) struct Outputs {
    primary: Option<gdk4::Monitor>,
    mirrors: Vec<Mirror>,
    revision: Rc<Cell<u64>>,
    rebinding: Rc<Cell<bool>>,
    requested: Rc<Cell<bool>>,
}

impl Drop for Outputs {
    fn drop(&mut self) {
        self.revision.set(self.revision.get().wrapping_add(1));
        self.requested.set(false);
    }
}

struct Mirror {
    monitor: gdk4::Monitor,
    canvas: Canvas,
    bindings: Vec<glib::Binding>,
}

impl Mirror {
    fn new(source: &WallpaperSurface, app: &gtk4::Application, monitor: gdk4::Monitor) -> Self {
        let canvas = Canvas::new(app, source.locale.get());
        canvas.window.set_monitor(Some(&monitor));
        // GBinding holds weak endpoint references. A newly attached output
        // starts on the visible slot even if the previous load ended on B.
        let bindings = vec![
            source
                .pic_a
                .bind_property("paintable", &canvas.pic_a, "paintable")
                .sync_create()
                .build(),
            source
                .pic_b
                .bind_property("paintable", &canvas.pic_b, "paintable")
                .sync_create()
                .build(),
            source
                .stack
                .bind_property("transition-duration", &canvas.stack, "transition-duration")
                .sync_create()
                .build(),
            source
                .stack
                .bind_property("visible-child-name", &canvas.stack, "visible-child-name")
                .sync_create()
                .build(),
            source
                .window
                .bind_property("title", &canvas.window, "title")
                .sync_create()
                .build(),
            source
                .window
                .bind_property("opacity", &canvas.window, "opacity")
                .sync_create()
                .build(),
        ];
        Self {
            monitor,
            canvas,
            bindings,
        }
    }
}

impl Drop for Mirror {
    fn drop(&mut self) {
        // Unbind first. The retiring window may still be completing a frame
        // while a subsequent image or theme arrives on the primary.
        for binding in self.bindings.drain(..) {
            binding.unbind();
        }
        retire_and_destroy_transient_window(self.canvas.window.clone().upcast());
    }
}

fn valid_monitors(display: &gdk4::Display) -> Vec<gdk4::Monitor> {
    let mut monitors = Vec::new();
    let list = display.monitors();
    for index in 0..list.n_items() {
        if let Some(monitor) = list.item(index).and_downcast::<gdk4::Monitor>()
            && monitor.is_valid()
            && !monitors.contains(&monitor)
        {
            monitors.push(monitor);
        }
    }
    monitors
}

impl WallpaperSurface {
    pub(crate) fn sync_outputs(&mut self) {
        if !layer_shell_supported() || !self.window.is_layer_window() {
            return;
        }
        self.reconcile_outputs(valid_monitors(&WidgetExt::display(&self.window)));
    }

    fn reconcile_outputs(&mut self, monitors: Vec<gdk4::Monitor>) {
        let revision = self.outputs.revision.get().wrapping_add(1);
        self.outputs.revision.set(revision);
        // Preserve a still-connected primary when GDK merely reordered
        // the list. Reassign only after the old physical monitor vanished.
        let primary = self
            .outputs
            .primary
            .as_ref()
            .filter(|old| monitors.contains(old))
            .or_else(|| monitors.first())
            .cloned();
        self.outputs.mirrors.retain(|mirror| {
            Some(&mirror.monitor) != primary.as_ref() && monitors.contains(&mirror.monitor)
        });
        let Some(primary) = primary else {
            self.outputs.primary = None;
            self.outputs.rebinding.set(false);
            let generation = Rc::clone(&self.outputs.revision);
            unmap_window_when_frame_idle(
                self.window.clone(),
                move || generation.get() == revision,
                || {},
            );
            return;
        };
        if self.outputs.primary.as_ref() != Some(&primary) || self.outputs.rebinding.get() {
            self.rebind_primary(primary.clone(), revision);
            self.outputs.primary = Some(primary.clone());
        }
        let Some(app) = self.window.application() else {
            return;
        };
        for monitor in monitors {
            if monitor == primary || self.outputs.mirrors.iter().any(|m| m.monitor == monitor) {
                continue;
            }
            let mirror = Mirror::new(self, &app, monitor);
            self.outputs.mirrors.push(mirror);
        }
    }

    fn rebind_primary(&self, monitor: gdk4::Monitor, revision: u64) {
        // gtk-layer-shell remaps a mapped window inside set_monitor. Wait
        // for the same frame-safe unmap used on suspension and ignore stale
        // hotplug callbacks after either another rebind or renderer takeover.
        self.outputs.rebinding.set(true);
        let generation = Rc::clone(&self.outputs.revision);
        let requested = Rc::clone(&self.outputs.requested);
        let rebinding = Rc::clone(&self.outputs.rebinding);
        let weak = self.window.downgrade();
        unmap_window_when_frame_idle(
            self.window.clone(),
            move || generation.get() == revision,
            move || {
                let Some(window) = weak.upgrade().filter(|_| monitor.is_valid()) else {
                    return;
                };
                window.set_monitor(Some(&monitor));
                rebinding.set(false);
                if requested.get() {
                    window.set_visible(true);
                    window.queue_draw();
                }
            },
        );
    }

    pub(super) fn cancel_pending_map(&self) {
        self.outputs.requested.set(false);
    }

    fn windows(&self) -> impl Iterator<Item = &gtk4::ApplicationWindow> {
        std::iter::once(&self.window).chain(self.outputs.mirrors.iter().map(|m| &m.canvas.window))
    }

    /// Map valid outputs only after a paintable has been seeded. Monitor
    /// events during an external handoff must not resurrect a GTK layer.
    pub(crate) fn show_outputs(&self) {
        if self.renderer_active() || (layer_shell_supported() && self.outputs.primary.is_none()) {
            return;
        }
        self.outputs.requested.set(true);
        for window in self.windows() {
            if *window == self.window && self.outputs.rebinding.get() {
                continue;
            }
            window.set_visible(true);
            window.queue_draw();
        }
    }

    pub(super) fn suspend_outputs(&self, seq: u64) {
        self.cancel_pending_map();
        for window in self.windows() {
            let seq_for_unmap = Rc::clone(&self.load_seq);
            let seq_for_reclaim = Rc::clone(&self.load_seq);
            let weak = window.downgrade();
            unmap_window_when_frame_idle(
                window.clone(),
                move || seq_for_unmap.get() == seq,
                move || {
                    let Some(win) = weak.upgrade() else {
                        return;
                    };
                    win.set_opacity(1.0);
                    schedule_safe_wallpaper_unrealize(win.downgrade(), seq_for_reclaim, seq, 0);
                },
            );
        }
    }
}
