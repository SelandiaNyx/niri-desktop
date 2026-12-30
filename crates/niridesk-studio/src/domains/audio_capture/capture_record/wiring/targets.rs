//! Connector names are exact Wayland identifiers. Keep the selected
//! connector, even while absent, and never silently expand it to a different
//! screen. The system chooser is offered only with confirmed encoder support.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use gtk4::{gdk, gio, glib, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{RecordTarget as Target, ScreenRecorderConfig, ScreenRecorderController};

use super::super::ui_layout::CaptureRecordWidgets;
use super::recorder::Controls;
use super::sanitize::sanitize_path_display;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

#[cfg(test)]
mod tests;

struct Choice {
    target: Target,
    label: String,
    available: bool,
}

fn short_name(name: &str, index: usize) -> String {
    let clean = sanitize_path_display(name);
    if clean.chars().count() <= 22 {
        return clean;
    }
    let short: String = clean.chars().take(15).collect();
    format!("{short}… #{index}")
}

fn choices(
    loc: UiLocale,
    current: &Target,
    names: Vec<String>,
    supported: &[Target],
) -> Vec<Choice> {
    let mut entries = vec![
        Choice {
            target: Target::Screen,
            label: tr(loc, "当前屏幕", "Current display").into(),
            available: true,
        },
        Choice {
            target: Target::FocusedWindow,
            label: tr(loc, "选择窗口", "Choose a window").into(),
            available: supported.contains(&Target::FocusedWindow),
        },
        Choice {
            target: Target::Portal,
            label: tr(loc, "系统选择器", "System chooser").into(),
            available: supported.contains(&Target::Portal),
        },
    ];
    // The screencopy client compares connector names byte-for-byte. Exclude
    // CLI aliases, malformed names and duplicates rather than guessing.
    let mut connectors = BTreeMap::new();
    for name in names {
        if !name.is_empty()
            && name.len() <= 255
            && name.trim() == name
            && !name.starts_with('-')
            && !name.contains('/')
            && !matches!(
                name.as_str(),
                "screen" | "all" | "focused" | "window" | "portal"
            )
            && sanitize_path_display(&name) == name
        {
            connectors
                .entry(name)
                .and_modify(|unique| *unique = false)
                .or_insert(true);
        }
    }
    for (name, unique) in connectors {
        if unique {
            entries.push(Choice {
                label: short_name(&name, entries.len()),
                target: Target::Output(name),
                available: true,
            });
        }
    }
    if let Target::Output(name) = current
        && !entries.iter().any(|entry| entry.target == *current)
    {
        entries.push(Choice {
            label: format!(
                "{} · {}",
                short_name(name, entries.len()),
                tr(loc, "不可用", "Unavailable")
            ),
            target: current.clone(),
            available: false,
        });
    }
    entries
}

// GDK's monitor model can live longer than both the card and the window.
struct Watch(gio::ListModel, Option<glib::SignalHandlerId>);
impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(id) = self.1.take() {
            self.0.disconnect(id);
        }
    }
}

pub(super) struct Picker {
    dropdown: glib::WeakRef<gtk4::DropDown>,
    hint: glib::WeakRef<gtk4::Label>,
    controls: Rc<Controls>,
    cfg: Rc<RefCell<ScreenRecorderConfig>>,
    loc: UiLocale,
    watch: RefCell<Option<Watch>>,
    entries: RefCell<Vec<Choice>>,
    supported: RefCell<Vec<Target>>,
    loaded: Cell<bool>,
    syncing: Cell<bool>,
    generation: Cell<u64>,
}

impl Picker {
    pub(super) fn wire(
        w: &CaptureRecordWidgets,
        runtime: &StudioRuntime,
        coord: &DomainCoordinator,
        controls: Rc<Controls>,
        loc: UiLocale,
    ) -> Rc<Self> {
        let picker = Rc::new(Self {
            dropdown: w.rec_target_dd.downgrade(),
            hint: w.rec_source_hint.downgrade(),
            controls,
            cfg: Rc::clone(&w.rec_cfg),
            loc,
            watch: RefCell::default(),
            entries: RefCell::default(),
            supported: RefCell::default(),
            loaded: Cell::new(false),
            syncing: Cell::new(false),
            generation: Cell::new(0),
        });
        w.rec_target_dd.add_css_class("nd-user-content");
        let current = picker.clone();
        w.rec_target_dd.connect_selected_notify(move |dropdown| {
            if !current.syncing.get() {
                current.select(dropdown);
            }
        });
        let mapped = picker.clone();
        let rt = runtime.clone();
        let coord = coord.clone();
        w.rec_target_dd
            .connect_map(move |dropdown| mapped.map(dropdown, &rt, &coord));
        let unmapped = picker.clone();
        w.rec_target_dd.connect_unmap(move |_| {
            unmapped.watch.replace(None);
            unmapped
                .generation
                .set(unmapped.generation.get().wrapping_add(1));
        });
        picker
    }

    pub(super) fn loaded(&self) {
        self.loaded.set(true);
        self.refresh();
    }

    fn map(
        self: &Rc<Self>,
        dropdown: &gtk4::DropDown,
        runtime: &StudioRuntime,
        coord: &DomainCoordinator,
    ) {
        let list = gtk4::prelude::WidgetExt::display(dropdown).monitors();
        let weak = Rc::downgrade(self);
        let id = list.connect_items_changed(move |_, _, _, _| {
            if let Some(picker) = weak.upgrade() {
                picker.refresh();
            }
        });
        self.watch.replace(Some(Watch(list, Some(id))));
        self.supported.borrow_mut().clear();
        self.refresh();
        if runtime.read_only_mode || runtime.gallery {
            return;
        }
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        let weak = Rc::downgrade(self);
        coord.spawn_scoped(
            runtime,
            ScreenRecorderController::picker_targets(),
            move |targets| {
                if let Some(picker) = weak.upgrade()
                    && picker.generation.get() == generation
                {
                    picker.supported.replace(targets);
                    picker.refresh();
                }
            },
        );
    }

    fn refresh(&self) {
        let Some(dd) = self.dropdown.upgrade() else {
            return;
        };
        if !self.loaded.get() {
            return;
        }
        let names = self
            .watch
            .borrow()
            .as_ref()
            .map_or_else(Vec::new, |Watch(list, _)| {
                (0..list.n_items())
                    .filter_map(|i| {
                        let monitor = list.item(i)?.downcast::<gdk::Monitor>().ok()?;
                        monitor
                            .is_valid()
                            .then(|| monitor.connector())?
                            .map(|name| name.to_string())
                    })
                    .collect()
            });
        let current = self.cfg.borrow().target.clone();
        let entries = choices(self.loc, &current, names, &self.supported.borrow());
        let Some(index) = entries.iter().position(|entry| entry.target == current) else {
            self.controls.source(false);
            return;
        };
        let labels: Vec<_> = entries.iter().map(|entry| entry.label.as_str()).collect();
        self.syncing.set(true);
        dd.set_model(Some(&gtk4::StringList::new(&labels)));
        dd.set_selected(index as u32);
        self.entries.replace(entries);
        self.syncing.set(false);
        self.select(&dd);
    }

    fn select(&self, dd: &gtk4::DropDown) {
        let entries = self.entries.borrow();
        let Some(entry) = entries.get(dd.selected() as usize) else {
            self.controls.source(false);
            return;
        };
        let loc = self.loc;
        let text = match &entry.target {
            Target::Output(_) if !entry.available => tr(
                loc,
                "所选屏幕不可用。请重新连接或选择其他来源。",
                "The selected display is unavailable. Reconnect it or choose another source.",
            ),
            Target::Output(_) | Target::Screen => "",
            _ if !entry.available => tr(
                loc,
                "此来源需要系统选择器，当前无法确认支持。",
                "This source needs a system chooser. Support could not be confirmed.",
            ),
            Target::FocusedWindow => tr(
                loc,
                "开始后，请在系统选择器中确认要录制的单个窗口。",
                "After starting, confirm one window in the system chooser.",
            ),
            Target::Portal => tr(
                loc,
                "开始后，请在系统选择器中确认一个屏幕或窗口。",
                "After starting, confirm one display or window in the system chooser.",
            ),
        };
        if let Some(hint) = self.hint.upgrade() {
            hint.set_text(text);
            hint.set_visible(!text.is_empty());
        }
        let tooltip = match &entry.target {
            Target::Output(name) => Some(sanitize_path_display(name)),
            _ => None,
        };
        dd.set_tooltip_text(tooltip.as_deref());
        self.cfg.borrow_mut().target = entry.target.clone();
        self.controls.source(entry.available);
    }
}
