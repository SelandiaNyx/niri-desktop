//! Window-local, non-native help for Wayland with GTK 4.24.0–2 only.
//!
//! A GtkTooltipWindow is a separate Wayland popup sharing its parent's frame clock.
//! In these releases two surfaces can submit different presentation times for one
//! frame. Use the existing overlay for Studio's plain text tips. Keep GTK's own
//! tooltip text intact for accessible names and descriptions, and leave other
//! backends, windows and custom query handlers alone. No display-wide hooks,
//! log filtering, recurring sources or extra frame requests.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;

#[cfg(test)]
mod tests;

pub(super) fn install(window: &gtk4::Window, host: &gtk4::Overlay) {
    let version = (
        gtk4::major_version(),
        gtk4::minor_version(),
        gtk4::micro_version(),
    );
    if affected(version, WidgetExt::display(window).type_().name()) {
        Help::attach(window, host);
    }
}

fn affected(version: (u32, u32, u32), display: &str) -> bool {
    matches!(version, (4, 24, 0..=2)) && display == "GdkWaylandDisplay"
}

struct Help {
    host: glib::WeakRef<gtk4::Overlay>,
    label: glib::WeakRef<gtk4::Label>,
    pointer: Cell<Option<(f64, f64)>>,
    keyboard: Cell<bool>,
    hovered: RefCell<Vec<Watch>>,
    delay: Cell<Option<glib::SourceId>>,
    repick: Cell<Option<glib::SourceId>>,
}

// Only the hit widget and its parents are watched. Holding strong references
// here would keep entire old settings pages alive after a rebuild.
struct Watch {
    widget: glib::WeakRef<gtk4::Widget>,
    handlers: Vec<glib::SignalHandlerId>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(widget) = self.widget.upgrade() {
            for handler in self.handlers.drain(..) {
                widget.disconnect(handler);
            }
        }
    }
}

fn cancel(source: &Cell<Option<glib::SourceId>>) {
    if let Some(id) = source.take() {
        id.remove();
    }
}

impl Drop for Help {
    fn drop(&mut self) {
        cancel(&self.delay);
        cancel(&self.repick);
    }
}

impl Help {
    fn attach(window: &gtk4::Window, host: &gtk4::Overlay) -> Rc<Self> {
        // Decorative copy only. The actual widget still owns its accessible
        // label, tooltip text and explicit description. Never intercept a click.
        let label = gtk4::Label::builder()
            .accessible_role(gtk4::AccessibleRole::Presentation)
            .visible(false)
            .can_target(false)
            .focusable(false)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .lines(4)
            .max_width_chars(62)
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::End)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        label.set_css_classes(&["nd-inset", "nd-caption", "nd-user-content"]);
        host.add_overlay(&label);
        host.set_measure_overlay(&label, false);
        host.set_clip_overlay(&label, true);

        let help = Rc::new(Self {
            host: host.downgrade(),
            label: label.downgrade(),
            pointer: Cell::new(None),
            keyboard: Cell::new(false),
            hovered: RefCell::default(),
            delay: Cell::default(),
            repick: Cell::default(),
        });
        // Controllers are owned by their widget. All paths back to that widget
        // from Help, timer closures and signal handlers are weak.
        let motion = gtk4::EventControllerMotion::new();
        motion.set_propagation_phase(gtk4::PropagationPhase::Capture);
        for connect in [
            gtk4::EventControllerMotion::connect_enter,
            gtk4::EventControllerMotion::connect_motion,
        ] {
            let state = Rc::clone(&help);
            connect(&motion, move |ctrl: &gtk4::EventControllerMotion, x, y| {
                if !ctrl
                    .current_event_device()
                    .is_some_and(|d| d.source() == gdk4::InputSource::Touchscreen)
                {
                    state.hover(x, y);
                }
            });
        }
        let state = Rc::clone(&help);
        motion.connect_leave(move |_| state.leave());
        host.add_controller(motion);

        let events = gtk4::EventControllerLegacy::new();
        events.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let state = Rc::clone(&help);
        events.connect_event(move |_, event| {
            use gdk4::EventType::*;
            match event.event_type() {
                ButtonPress | Scroll | KeyPress | TouchBegin | DragEnter | GrabBroken => {
                    state.hide()
                }
                ButtonRelease => state.queue_repick(),
                _ => {}
            }
            glib::Propagation::Proceed
        });
        host.add_controller(events);

        let state = Rc::clone(&help);
        host.connect_unmap(move |_| {
            state.leave();
            state.hide();
        });
        let weak = Rc::downgrade(&help);
        window.connect_destroy(move |_| {
            if let Some(state) = weak.upgrade() {
                state.leave();
                state.hide();
            }
        });
        for connect in [
            gtk4::Window::connect_focus_visible_notify,
            gtk4::Window::connect_focus_widget_notify,
            gtk4::Window::connect_is_active_notify,
        ] {
            let weak = Rc::downgrade(&help);
            connect(window, move |window: &gtk4::Window| {
                if let Some(state) = weak.upgrade() {
                    state.focus_changed(window);
                }
            });
        }
        help
    }

    fn hide(&self) {
        cancel(&self.delay);
        self.keyboard.set(false);
        if let Some(label) = self.label.upgrade() {
            label.set_visible(false);
        }
    }

    fn leave(&self) {
        self.pointer.set(None);
        cancel(&self.repick);
        self.hovered.borrow_mut().clear();
        if !self.keyboard.get() {
            self.hide();
        }
    }

    fn focus_changed(&self, window: &gtk4::Window) {
        if !window.is_active() || self.keyboard.get() {
            self.hide();
        }
        if !window.is_active() || !window.gets_focus_visible() {
            return;
        }
        if let (Some(host), Some(widget)) = (self.host.upgrade(), GtkWindowExt::focus(window))
            && widget.is_ancestor(&host)
            && widget.native() == host.native()
            && let Some(bounds) = widget.compute_bounds(&host)
        {
            self.hide();
            self.present(
                &host,
                &widget,
                f64::from(bounds.y() + bounds.height() / 2.0),
                true,
            );
        }
    }

    fn present(&self, host: &gtk4::Overlay, target: &gtk4::Widget, y: f64, keyboard: bool) {
        let Some(label) = self.label.upgrade() else {
            return;
        };
        let mut current = Some(target.clone());
        while let Some(widget) = current {
            if widget == *host || !widget.is_mapped() {
                break;
            }
            if widget.has_tooltip()
                && let Some(text) = widget.tooltip_text()
                && !text.trim().is_empty()
            {
                // Keep the active control unobscured. This is plain text even
                // when an application or device name contains markup.
                label.set_valign(if y < f64::from(host.height()) / 2.0 {
                    gtk4::Align::End
                } else {
                    gtk4::Align::Start
                });
                label.set_text(&text.chars().take(1024).collect::<String>());
                self.keyboard.set(keyboard);
                label.set_visible(true);
                return;
            }
            current = widget.parent();
        }
    }

    fn hover(self: &Rc<Self>, x: f64, y: f64) {
        self.pointer.set(Some((x, y)));
        self.retarget(false);
    }

    // A page jump, list rebuild or scroll can replace the target under a
    // stationary pointer. Coalesce unmap/state changes and pick after GTK
    // finishes dispatching the triggering event, never from an unmap signal.
    fn queue_repick(self: &Rc<Self>) {
        if self.pointer.get().is_none() {
            return;
        }
        if let Some(id) = self.repick.take() {
            self.repick.set(Some(id));
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::idle_add_local_once(move || {
            if let Some(state) = weak.upgrade() {
                state.repick.take();
                state.retarget(false);
            }
        });
        self.repick.set(Some(id));
    }

    fn retarget(self: &Rc<Self>, show: bool) {
        let (Some((x, y)), Some(host)) = (self.pointer.get(), self.host.upgrade()) else {
            return;
        };
        if !host.is_mapped() {
            self.leave();
            return;
        }
        // Match GtkTooltip picking, including disabled controls with an
        // explanation. Query-tooltip walks up until one ancestor handles it.
        let Some(target) = host.pick(x, y, gtk4::PickFlags::INSENSITIVE) else {
            self.leave();
            return;
        };
        let previous = self
            .hovered
            .borrow()
            .first()
            .and_then(|w| w.widget.upgrade());
        if previous.as_ref() != Some(&target) {
            self.hide();
            self.hovered.borrow_mut().clear();
            let mut current = Some(target.clone());
            while let Some(widget) = current {
                self.watch(&widget, widget == target);
                if widget == host {
                    break;
                }
                current = widget.parent();
            }
        } else if !show && !self.keyboard.get() {
            return;
        }
        self.hide();
        if show {
            self.present(&host, &target, y, false);
        } else {
            self.schedule();
        }
    }

    fn schedule(self: &Rc<Self>) {
        cancel(&self.delay);
        let weak = Rc::downgrade(self);
        // Re-pick once just before GTK's normal 500 ms delay to cover a
        // deferred layout change. No tick callback or permanent timeout.
        let id = glib::timeout_add_local_once(Duration::from_millis(420), move || {
            if let Some(state) = weak.upgrade() {
                state.delay.take();
                state.retarget(true);
            }
        });
        self.delay.set(Some(id));
    }

    fn watch(self: &Rc<Self>, widget: &gtk4::Widget, leaf: bool) {
        let mut handlers = vec![widget.connect_query_tooltip(|widget, _, _, _, _| {
            // GtkWidget's default handler is RUN_LAST. Returning false by
            // itself would still let it create the native tooltip window.
            if widget.tooltip_text().is_some() {
                widget.stop_signal_emission_by_name("query-tooltip");
            }
            false
        })];
        let weak = Rc::downgrade(self);
        handlers.push(widget.connect_tooltip_text_notify(move |_| {
            if let Some(state) = weak.upgrade()
                && !state.keyboard.get()
            {
                state.hide();
                state.schedule();
            }
        }));
        if leaf {
            let weak = Rc::downgrade(self);
            handlers.push(widget.connect_unmap(move |_| {
                if let Some(state) = weak.upgrade() {
                    state.queue_repick();
                }
            }));
            let weak = Rc::downgrade(self);
            handlers.push(widget.connect_state_flags_changed(move |w, old| {
                if old.contains(gtk4::StateFlags::PRELIGHT)
                    && !w.state_flags().contains(gtk4::StateFlags::PRELIGHT)
                    && let Some(state) = weak.upgrade()
                {
                    state.queue_repick();
                }
            }));
        }
        if let Some(stack) = widget.downcast_ref::<gtk4::Stack>() {
            let weak = Rc::downgrade(self);
            handlers.push(stack.connect_visible_child_notify(move |_| {
                if let Some(state) = weak.upgrade() {
                    state.queue_repick();
                }
            }));
        }
        self.hovered.borrow_mut().push(Watch {
            widget: widget.downgrade(),
            handlers,
        });
    }
}
