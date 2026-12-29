//! Controller for the existing timezone card. The parent retains one
//! instance for its lifetime. Descendant signals and queued work only
//! capture Weak handles. Refreshes supersede old probes; an in-flight
//! mutation locks its controls through readback and cannot be retried.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{LanguageDocument, SystemTimezone, list_available_timezones};

use super::TzControlsState;
use super::selectors::{BarSelectorWidgets, PillButtonList, SysSelectorWidgets};
use crate::domains::set_pill_active;
use crate::runtime::{StudioRuntime, language_error, preview_message};

mod clock;
mod system;

struct Reading {
    host: SystemTimezone,
    source: Result<LanguageDocument, std::io::ErrorKind>,
    system_zone: Option<glib::TimeZone>,
    clock_zone: Option<glib::TimeZone>,
    clock: String,
    sync: bool,
    repaired: bool,
    zones: Vec<String>,
}

impl Reading {
    fn load(mut zones: Vec<String>) -> Self {
        let host = SystemTimezone::read();
        let source = LanguageDocument::open().map_err(|e| e.kind());
        if zones.is_empty() {
            zones = list_available_timezones();
        }
        let values = source.as_ref().ok().map(LanguageDocument::values);
        let override_ = values.and_then(|v| v.effective_clock_timezone());
        let sync = override_.is_none();
        let repaired = sync && values.is_some_and(|v| !v.clock_sync_system_tz);
        let inactive = values
            .map(|v| v.clock_timezone.trim_matches(' '))
            .filter(|zone| niridesk_sys::is_valid_iana_timezone(zone));
        let clock = inactive
            .or(host.name())
            .filter(|name| niridesk_sys::is_valid_iana_timezone(name))
            .or_else(|| {
                zones
                    .iter()
                    .find(|name| *name == "UTC")
                    .or_else(|| zones.first())
                    .map(String::as_str)
            })
            .unwrap_or_default()
            .to_owned();
        for zone in [host.name(), Some(clock.as_str())].into_iter().flatten() {
            if !zones.iter().any(|existing| existing == zone)
                && niridesk_sys::is_valid_iana_timezone(zone)
            {
                zones.push(zone.into());
            }
        }
        let system_zone = host.name().map(|zone| glib::TimeZone::new(Some(zone)));
        let clock_zone = override_.map(|zone| glib::TimeZone::new(Some(zone)));
        Self {
            host,
            source,
            system_zone,
            clock_zone,
            clock,
            sync,
            repaired,
            zones,
        }
    }
}

struct Controller {
    rt: StudioRuntime,
    state: TzControlsState,
    host: RefCell<Option<SystemTimezone>>,
    source: RefCell<Option<LanguageDocument>>,
    zones: RefCell<Vec<String>>,
    sys: SysSelectorWidgets,
    bar: BarSelectorWidgets,
    status: glib::WeakRef<gtk4::Label>,
    redraw: Rc<dyn Fn()>,
    busy: Cell<bool>,
    revision: Cell<u64>,
}

pub(super) fn attach(
    runtime: &StudioRuntime,
    card: &gtk4::Box,
    state: TzControlsState,
    sys: SysSelectorWidgets,
    bar: BarSelectorWidgets,
    status: &gtk4::Label,
    redraw: Rc<dyn Fn()>,
) {
    let zones = if runtime.read_only_mode || state.all_zones.len() > 3 {
        (*state.all_zones).clone()
    } else {
        Vec::new()
    };
    let view = Rc::new(Controller {
        rt: runtime.clone(),
        state,
        host: RefCell::default(),
        source: RefCell::default(),
        zones: RefCell::new(zones),
        sys,
        bar,
        status: status.downgrade(),
        redraw,
        busy: Cell::new(false),
        revision: Cell::new(0),
    });
    view.wire_system();
    view.wire_clock();
    view.render();
    let weak = Rc::downgrade(&view);
    view.sys.refresh.connect_clicked(move |_| {
        if let Some(view) = weak.upgrade().filter(|view| !view.busy.get()) {
            view.zones.borrow_mut().clear();
            view.load(None);
        }
    });
    if card.is_mapped() {
        view.load(None);
    }
    card.connect_map(move |_| {
        if !view.busy.get() {
            view.load(None);
        }
    });
}

fn select(dropdown: &gtk4::DropDown, pills: &PillButtonList, name: &str, data: &[String]) {
    let selected = data
        .iter()
        .position(|item| item == name)
        .map_or(gtk4::INVALID_LIST_POSITION, |pos| pos as u32);
    dropdown.set_selected(selected);
    for (zone, weak) in pills.iter() {
        if let Some(button) = weak.upgrade() {
            button.set_sensitive(data.iter().any(|item| item == zone));
            set_pill_active(&button, *zone == name);
        }
    }
}

impl Controller {
    fn message(&self, text: &str, error: bool) {
        if let Some(label) = self.status.upgrade() {
            if error {
                label.add_css_class("error");
            } else {
                label.remove_css_class("error");
            }
            label.set_text(text);
        }
    }

    fn begin(&self) -> u64 {
        let ticket = self.revision.get().saturating_add(1);
        self.revision.set(ticket);
        self.busy.set(true);
        self.render();
        ticket
    }

    fn load(self: &Rc<Self>, feedback: Option<(String, bool)>) {
        let loc = self.state.loc;
        if self.rt.read_only_mode {
            self.message(preview_message(loc), false);
            let system = self.state.active_sys_tz.borrow().clone();
            let clock = self.state.active_clock_tz.borrow().clone();
            let weak = Rc::downgrade(self);
            let ticket = self.begin();
            self.rt.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let zone = |id: &str| {
                            niridesk_sys::is_valid_iana_timezone(id)
                                .then(|| glib::TimeZone::new(Some(id)))
                        };
                        (zone(&system), zone(&clock))
                    })
                    .await
                },
                move |result| {
                    let Some(view) = weak.upgrade().filter(|v| v.revision.get() == ticket) else {
                        return;
                    };
                    view.busy.set(false);
                    if let Ok((system, clock)) = result {
                        view.state.system_zone.replace(system);
                        view.state.clock_zone.replace(clock);
                        (view.redraw)();
                    }
                },
            );
            return;
        }
        let ticket = self.begin();
        let zones = self.zones.borrow().clone();
        let weak = Rc::downgrade(self);
        self.rt.spawn_on_main(
            async move { tokio::task::spawn_blocking(move || Reading::load(zones)).await },
            move |result| {
                let Some(this) = weak.upgrade().filter(|v| v.revision.get() == ticket) else { return };
                this.busy.set(false);
                let Ok(reading) = result else {
                    this.source.take();
                    this.host.take();
                    this.render();
                    this.message(tr(loc, "无法核实时区，请刷新。", "Could not verify time zones. Refresh to try again."), true);
                    return;
                };
                let fallback = if let Err(err) = &reading.source {
                    (language_error(loc, *err), true)
                } else if !reading.host.can_change() {
                    (tr(loc, "系统时区来自自定义文件或无法识别。已保留原文件，仍可单独设置时钟。",
                        "The system time zone uses a custom or unrecognized file. You can still set the clock separately."), true)
                } else if reading.repaired {
                    (tr(loc, "已保存的时钟时区不可用，暂时跟随系统。可重新选择时区。",
                        "The saved clock zone is unavailable. The clock follows the system until you choose another zone."), true)
                } else {
                    (tr(loc, "系统时区影响所有用户。独立时钟仅用于状态栏、日历和锁屏。",
                        "The system time zone affects everyone. An independent clock affects the bar, calendar and lock screen."), false)
                };
                this.install(reading);
                if let Some((text, error)) = feedback { this.message(&text, error); }
                else { this.message(fallback.0, fallback.1); }
            },
        );
    }

    fn install(&self, reading: Reading) {
        self.state.updating_ui.set(true);
        let refs = reading.zones.iter().map(String::as_str).collect::<Vec<_>>();
        let model = gtk4::StringList::new(&refs);
        self.bar.bar_dropdown.set_model(Some(&model));
        self.sys.sys_dropdown.set_model(Some(&model));
        self.zones.replace(reading.zones);
        let name = reading.host.name().unwrap_or_default().to_owned();
        self.state.selected_sys_tz.replace(name.clone());
        self.state.active_sys_tz.replace(name);
        self.state.clock_sync_state.set(reading.sync);
        self.state.active_clock_tz.replace(reading.clock);
        self.state.system_zone.replace(reading.system_zone);
        self.state.clock_zone.replace(reading.clock_zone);
        self.source.replace(reading.source.ok());
        self.host.replace(Some(reading.host));
        self.render();
        (self.redraw)();
    }

    fn render(&self) {
        let state = &self.state;
        state.updating_ui.set(true);
        let zones = self.zones.borrow();
        let available = !self.busy.get() && !self.rt.read_only_mode;
        let host = self.host.borrow();
        let system = available && host.as_ref().is_some_and(SystemTimezone::can_change);
        let selected = state.selected_sys_tz.borrow();
        self.sys.refresh.set_sensitive(available);
        self.sys.sys_dropdown.set_sensitive(system);
        self.sys.apply_sys_btn.set_sensitive(
            system && *selected != *state.active_sys_tz.borrow() && zones.contains(&selected),
        );
        self.sys.undo.set_sensitive(
            system
                && self
                    .rt
                    .timezone_undo
                    .borrow()
                    .as_ref()
                    .is_some_and(|(expected, _)| Some(expected) == host.as_ref()),
        );
        select(
            &self.sys.sys_dropdown,
            &self.sys.sys_pill_buttons,
            &selected,
            &zones,
        );
        if !system {
            for (_, weak) in self.sys.sys_pill_buttons.iter() {
                if let Some(button) = weak.upgrade() {
                    button.set_sensitive(false);
                }
            }
        }
        let source = self.source.borrow();
        let clock = available && source.is_some() && !zones.is_empty();
        let sync = state.clock_sync_state.get();
        self.bar.sync_switch.set_sensitive(clock);
        self.bar.sync_switch.set_active(sync);
        self.bar.sync_switch.set_state(sync);
        self.bar.manual_box.set_sensitive(clock && !sync);
        self.bar.undo.set_sensitive(
            available
                && source.as_ref().is_some_and(|doc| {
                    doc.undo_preview()
                        .is_some_and(|old| old.ui_language == doc.values().ui_language)
                }),
        );
        select(
            &self.bar.bar_dropdown,
            &self.bar.bar_pill_buttons,
            &state.active_clock_tz.borrow(),
            &zones,
        );
        state.updating_ui.set(false);
    }
}
