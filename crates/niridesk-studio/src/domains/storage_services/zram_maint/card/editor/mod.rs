//! State for the existing ZRAM configurator. Live swap telemetry and
//! maintenance switches never set these controls. Changes are relative to one
//! validated on-disk snapshot, with explicit inheritance for absent values.
//! Only weak widget handles survive asynchronous reads, dialogs and writes.

mod review;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ZramConfig, ZramError};

use super::super::helpers::{normalize_zram_algo, normalize_zram_size_preset};
use super::controls::ConfiguratorWidgets;
use crate::domains::{DomainCoordinator, set_pill_active};
use crate::runtime::StudioRuntime;

type Pills = Vec<(&'static str, glib::WeakRef<gtk4::Button>)>;

#[derive(Default)]
struct Draft {
    original_size: Option<String>,
    original_algorithm: Option<String>,
    size: Option<String>,
    algorithm: Option<String>,
}

impl Draft {
    fn dirty(&self) -> bool {
        self.size.is_some() || self.algorithm.is_some()
    }
    fn valid(&self) -> bool {
        self.size.as_deref().is_none_or(ZramConfig::valid_size)
    }
    fn current_size(&self) -> Option<&str> {
        self.size.as_deref().or(self.original_size.as_deref())
    }
    fn current_algorithm(&self) -> Option<&str> {
        self.algorithm
            .as_deref()
            .or(self.original_algorithm.as_deref())
    }

    fn choose_size(&mut self, value: &str) {
        let input = value.trim_matches([' ', '\t']);
        let original = self.original_size.as_deref().unwrap_or_default();
        // Clicking an already selected preset must not normalize the
        // whitespace of a manually written rule on an algorithm-only edit.
        let same = input == original
            || (normalize_zram_size_preset(input).is_some()
                && normalize_zram_size_preset(input) == normalize_zram_size_preset(original));
        self.size = (!same).then(|| input.to_owned());
    }

    fn choose_algorithm(&mut self, value: &str) {
        self.algorithm =
            (self.original_algorithm.as_deref() != Some(value)).then(|| value.to_owned());
    }

    fn reset(&mut self) {
        self.size = None;
        self.algorithm = None;
    }
}

pub(super) struct Editor {
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    document: RefCell<Option<ZramConfig>>,
    draft: RefCell<Draft>,
    epoch: Cell<u64>,
    busy: Cell<bool>,
    pushing: Cell<bool>,
    sizes: Pills,
    algorithms: Pills,
    entry: glib::WeakRef<gtk4::Entry>,
    saved: glib::WeakRef<gtk4::Label>,
    message: glib::WeakRef<gtk4::Label>,
    reset: glib::WeakRef<gtk4::Button>,
    undo: glib::WeakRef<gtk4::Button>,
    save: glib::WeakRef<gtk4::Button>,
}

impl Editor {
    pub(super) fn bind(
        w: &ConfiguratorWidgets,
        rt: &StudioRuntime,
        coord: &DomainCoordinator,
        loc: UiLocale,
    ) -> Rc<Self> {
        let state = Rc::new(Self {
            runtime: rt.clone(),
            coord: coord.clone(),
            loc,
            document: RefCell::default(),
            draft: RefCell::default(),
            epoch: Cell::new(0),
            busy: Cell::new(false),
            pushing: Cell::new(false),
            sizes: w
                .size_buttons
                .iter()
                .map(|(key, b)| (*key, b.downgrade()))
                .collect(),
            algorithms: w
                .algo_buttons
                .iter()
                .map(|(key, b)| (*key, b.downgrade()))
                .collect(),
            entry: w.size.downgrade(),
            saved: w.saved.downgrade(),
            message: w.message.downgrade(),
            reset: w.reset.downgrade(),
            undo: w.undo.downgrade(),
            save: w.apply_zram_btn.downgrade(),
        });

        for (buttons, is_size) in [(&w.size_buttons, true), (&w.algo_buttons, false)] {
            for &(value, ref btn) in buttons {
                let state = Rc::clone(&state);
                btn.connect_clicked(move |_| {
                    if !state.editable() {
                        return;
                    }
                    if is_size {
                        state.draft.borrow_mut().choose_size(value);
                    } else {
                        state.draft.borrow_mut().choose_algorithm(value);
                    }
                    state.sync(is_size);
                    state.explain();
                });
            }
        }
        let entry = Rc::clone(&state);
        w.size.connect_changed(move |widget| {
            if entry.pushing.get() || !entry.editable() {
                return;
            }
            entry.draft.borrow_mut().choose_size(&widget.text());
            entry.sync(false);
            entry.explain();
        });
        let reset = Rc::clone(&state);
        w.reset.connect_clicked(move |_| {
            if !reset.busy.get()
                && !reset.runtime.read_only_mode
                && reset.document.borrow().is_none()
            {
                reset.draft.replace(Draft::default());
                reset.sync(true);
                reset.refresh();
                return;
            }
            if !reset.editable() {
                return;
            }
            reset.draft.borrow_mut().reset();
            reset.sync(true);
            reset.explain();
        });
        for (button, undo) in [(&w.apply_zram_btn, false), (&w.undo, true)] {
            let state = Rc::clone(&state);
            button.connect_clicked(move |button| {
                if button.is_mapped() && button.is_sensitive() {
                    state.review(undo);
                }
            });
        }
        state.sync(true);
        state
    }

    fn editable(&self) -> bool {
        !self.runtime.read_only_mode
            && !self.busy.get()
            && self
                .document
                .borrow()
                .as_ref()
                .is_some_and(|doc| !doc.read_only())
    }

    fn message(&self, text: &str, error: bool) {
        if let Some(label) = self.message.upgrade() {
            if error {
                label.add_css_class("error");
            } else {
                label.remove_css_class("error");
            }
            label.set_text(text);
        }
    }

    fn explain(&self) {
        if self
            .document
            .borrow()
            .as_ref()
            .is_some_and(ZramConfig::read_only)
        {
            self.message(review::error_text(self.loc, ZramError::ReadOnly), false);
            return;
        }
        let draft = self.draft.borrow();
        if !draft.valid() {
            self.message(review::error_text(self.loc, ZramError::InvalidSize), true);
        } else if draft.dirty() {
            self.message(
                tr(
                    self.loc,
                    "修改尚未保存。预览后可授权保存，当前交换区保持运行。",
                    "Review these edits before saving. Active swap stays in use.",
                ),
                false,
            );
        } else {
            self.message(
                tr(
                    self.loc,
                    "只会修改选中的设置。其他系统配置可能影响下次启动的结果。",
                    "Only edited fields are saved. Other system settings can affect the next boot.",
                ),
                false,
            );
        }
    }

    fn sync(&self, write_entry: bool) {
        let ready = self.editable();
        let draft = self.draft.borrow();
        for (buttons, selected) in [
            (
                &self.sizes,
                draft.current_size().and_then(normalize_zram_size_preset),
            ),
            (
                &self.algorithms,
                draft.current_algorithm().and_then(normalize_zram_algo),
            ),
        ] {
            for (key, weak) in buttons {
                if let Some(btn) = weak.upgrade() {
                    let selected = Some(*key) == selected;
                    set_pill_active(&btn, selected);
                    let pressed = if selected {
                        gtk4::AccessibleTristate::True
                    } else {
                        gtk4::AccessibleTristate::False
                    };
                    btn.update_state(&[gtk4::accessible::State::Pressed(pressed)]);
                    btn.set_sensitive(ready);
                }
            }
        }
        if let Some(entry) = self.entry.upgrade() {
            if write_entry {
                self.pushing.set(true);
                entry.set_text(draft.current_size().unwrap_or_default());
                self.pushing.set(false);
            }
            entry.set_sensitive(ready);
            if draft.valid() {
                entry.remove_css_class("error");
            } else {
                entry.add_css_class("error");
            }
        }
        if let Some(save) = self.save.upgrade() {
            save.set_sensitive(ready && draft.dirty() && draft.valid());
        }
        if let Some(reset) = self.reset.upgrade() {
            reset.set_sensitive(!self.runtime.read_only_mode && !self.busy.get() && draft.dirty());
        }
        if let Some(undo) = self.undo.upgrade() {
            let can_undo = self
                .document
                .borrow()
                .as_ref()
                .is_some_and(ZramConfig::can_undo);
            undo.set_sensitive(ready && !draft.dirty() && can_undo);
        }
    }

    fn begin(&self) -> u64 {
        let epoch = self.epoch.get().wrapping_add(1);
        self.epoch.set(epoch);
        self.busy.set(true);
        self.sync(false);
        epoch
    }

    pub(super) fn refresh(self: &Rc<Self>) {
        if self.busy.get() || self.runtime.read_only_mode {
            return;
        }
        if self.draft.borrow().dirty() {
            self.message(
                tr(
                    self.loc,
                    "已保留未保存的修改。清除修改后可重新读取启动配置。",
                    "Unsaved edits kept. Reset edits to reload the boot settings.",
                ),
                false,
            );
            return;
        }
        let epoch = self.begin();
        self.message(
            tr(self.loc, "正在读取启动配置…", "Reading boot settings…"),
            false,
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async {
                tokio::task::spawn_blocking(ZramConfig::open)
                    .await
                    .unwrap_or(Err(ZramError::Unreadable))
            },
            move |result| {
                if let Some(state) = weak.upgrade()
                    && state.epoch.get() == epoch
                {
                    state.loaded(result);
                }
            },
        );
    }

    fn loaded(&self, result: Result<ZramConfig, ZramError>) {
        self.busy.set(false);
        let config = match result {
            Ok(config) => config,
            Err(error) => {
                self.document.replace(None);
                self.draft.replace(Draft::default());
                if let Some(saved) = self.saved.upgrade() {
                    saved.set_text("");
                }
                self.sync(true);
                self.message(review::error_text(self.loc, error), true);
                return;
            }
        };
        let inherited = tr(self.loc, "继承系统设置", "Inherited");
        let size = config.size().unwrap_or(inherited);
        let algorithm = config.algorithm().unwrap_or(inherited);
        if let Some(saved) = self.saved.upgrade() {
            if config.exists() {
                let text = match self.loc {
                    UiLocale::ZhCn => {
                        format!("已保存的启动配置  ·  容量 {size}  ·  算法 {algorithm}")
                    }
                    UiLocale::EnUs => {
                        format!("Saved boot settings  ·  Size {size}  ·  Algorithm {algorithm}")
                    }
                };
                saved.set_text(&text);
            } else {
                saved.set_text(tr(
                    self.loc,
                    "尚未创建专用配置，当前沿用系统设置。",
                    "No dedicated file yet. System settings apply.",
                ));
            }
        }
        self.draft.replace(Draft {
            original_size: config.size().map(str::to_owned),
            original_algorithm: config.algorithm().map(str::to_owned),
            ..Draft::default()
        });
        self.document.replace(Some(config));
        self.sync(true);
        self.explain();
    }
}
