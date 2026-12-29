//! Main-thread rendering from an immutable worker result. No filesystem
//! queries, blocking probes or authority checks here. The selected field
//! set is explicit, even if an entry still contains an unselected value.

use super::{
    Edit, Field, Issue, Scope, Snapshot, UiLocale, View, labels,
    widgets::{Control, Input},
};
use crate::domains::{BadgeKind, set_badge_state, set_pill_active};
use gtk4::prelude::*;
use niridesk_design::tr;

fn pair(field: Field, value: &str, loc: UiLocale) -> String {
    format!(
        "{} {}",
        labels::field(field, loc),
        labels::value(field, value, loc)
    )
}

fn readout(ws: &Snapshot, scope: Scope, loc: UiLocale) -> String {
    let mut result = Vec::new();
    for &field in ws.group.fields() {
        let text = match scope {
            Scope::Live => ws.live(field).map(|item| {
                let mut text = pair(field, item.value(), loc);
                if let Some(scale) = item.denominator() {
                    text.push_str(&format!(" / {scale}"));
                }
                text
            }),
            Scope::Startup => ws.saved(field).map(|v| pair(field, v, loc)),
        };
        if let Some(v) = text {
            result.push(v);
        } else if scope == Scope::Live {
            result.push(format!("{} —", labels::field(field, loc)));
        }
    }
    if result.is_empty() && ws.issue(scope).is_none() {
        result.push(labels::missing(loc).to_owned());
    }
    if let Some(error) = ws.issue(scope) {
        result.push(labels::problem(error, loc).to_owned());
    }
    let title = match scope {
        Scope::Live => tr(loc, "当前", "Live"),
        Scope::Startup => tr(loc, "开机设置", "Startup"),
    };
    format!("{title}    {}", result.join(" · "))
}

fn allowed(ws: &Snapshot, scope: Scope, edit: &Edit) -> bool {
    let mut changed = false;
    for (field, value) in edit.changes() {
        if !ws.available(scope, field) || !ws.live(field).is_some_and(|r| r.supports(value)) {
            return false;
        }
        let base = match scope {
            Scope::Live => ws.live(field).map(|r| r.value()),
            Scope::Startup => ws.saved(field),
        };
        if base != Some(value) {
            changed = true;
        }
    }
    changed
}

fn supports_preset(ws: &Snapshot, edit: &Edit) -> bool {
    // A non-standard denominator changes the meaning of both historical
    // VM presets. Never assume a stock ratio. Keep individual fields usable.
    edit.changes().all(|(f, value)| {
        ws.live(f)
            .is_some_and(|r| r.supports(value) && r.denominator().is_none_or(|d| d == 100))
    })
}

impl Control {
    fn fill(&self, ws: &Snapshot, edit: Option<&Edit>, loc: UiLocale) {
        let live = ws.live(self.field);
        let chosen = edit.and_then(|e| e.changes().find(|(f, _)| *f == self.field).map(|(_, v)| v));
        let value = chosen
            .or_else(|| live.map(|v| v.value()))
            .unwrap_or_default();
        match &self.input {
            Input::Decimal(entry) => {
                entry.set_placeholder_text(live.is_none().then(|| labels::unavailable(loc)));
                entry.set_text(value);
            }
            Input::Mode(menu) => {
                let choices = live.map(|r| r.choices()).unwrap_or_default();
                let values: Vec<_> = choices
                    .iter()
                    .map(|s| labels::value(self.field, s, loc))
                    .collect();
                // GTK shows its own "(None)" when the list is empty, in a
                // language that may differ from the Studio locale. A display
                // placeholder must never enter the kernel's list of choices.
                let refs: Vec<_> = if values.is_empty() {
                    vec![labels::unavailable(loc)]
                } else {
                    values.iter().map(String::as_str).collect()
                };
                menu.set_model(Some(&gtk4::StringList::new(&refs)));
                let index = choices.iter().position(|s| s == value).unwrap_or(0);
                menu.set_selected(index as u32);
            }
        }
        self.selected.set_active(chosen.is_some());
    }
    fn writable(&self, enabled: bool) {
        self.selected.set_sensitive(enabled);
        match &self.input {
            Input::Decimal(e) => e.set_sensitive(enabled),
            Input::Mode(m) => m.set_sensitive(enabled),
        }
    }
    fn value(&self, ws: &Snapshot) -> Option<String> {
        match &self.input {
            Input::Decimal(e) => Some(e.text().to_string()),
            Input::Mode(m) => ws
                .live(self.field)?
                .choices()
                .get(m.selected() as usize)
                .cloned(),
        }
    }
}

impl View {
    pub(super) fn message(&self, text: &str) {
        self.ui.message.set_text(text);
        self.ui.message.set_visible(!text.is_empty());
    }
    pub(super) fn dirty(&self) -> bool {
        self.ui.controls.iter().any(|r| r.selected.is_active())
    }
    pub(super) fn draft(&self) -> Option<Edit> {
        let state = self.baseline.borrow();
        let ws = state.as_ref()?;
        let mut values = Vec::new();
        for row in &self.ui.controls {
            if row.selected.is_active() {
                values.push((row.field, row.value(ws)?));
            }
        }
        Edit::new(self.group, values.iter().map(|(f, v)| (*f, v.as_str()))).ok()
    }
    pub(super) fn may_edit(&self) -> bool {
        self.gate.idle()
            && !self.rt.read_only_mode
            && !self.syncing.get()
            && !self.stale.get()
            && self.review.borrow().is_none()
            && self.baseline.borrow().is_some()
    }
    pub(super) fn edited(&self) {
        if self.may_edit() {
            self.gate.revoke();
            self.message("");
            self.refresh();
        }
    }
    pub(super) fn fill(&self, preset: Option<&Edit>) {
        self.gate.revoke();
        self.syncing.set(true);
        if let Some(ws) = self.baseline.borrow().as_ref() {
            for line in &self.ui.controls {
                line.fill(ws, preset, self.loc);
            }
        }
        self.syncing.set(false);
        self.refresh();
    }
    pub(super) fn present(&self, ws: Snapshot) {
        let ui = &self.ui;
        ui.current.set_text(&readout(&ws, Scope::Live, self.loc));
        ui.saved.set_text(&readout(&ws, Scope::Startup, self.loc));
        self.stale.set(false);
        self.baseline.replace(Some(ws));
        self.fill(None);
    }
    pub(super) fn mark_stale(&self) {
        self.stale.set(true);
        self.gate.revoke();
        self.review.take();
        self.refresh();
        self.message(labels::problem(Issue::Changed, self.loc));
    }

    pub(super) fn refresh(&self) {
        let ui = &self.ui;
        let loc = self.loc;
        let state = self.baseline.borrow();
        let ws = state.as_ref();
        let edit = self.draft();
        let dirty = self.dirty();
        let reviewing = self.review.borrow().is_some();
        let idle = self.gate.idle();
        let editing = self.may_edit();
        let writable = editing
            && ws.is_some_and(|ws| {
                [Scope::Live, Scope::Startup]
                    .into_iter()
                    .any(|scope| ws.issue(scope).is_none())
            });
        for (button, preset) in &ui.presets {
            let supported = ws.is_some_and(|ws| supports_preset(ws, preset));
            button.set_sensitive(writable && supported);
            set_pill_active(button, edit.as_ref() == Some(preset));
            button.set_tooltip_text(if supported{None}else{Some(tr(loc,
                "当前内核的选项或回收比例不适用于这个预设。可逐项调整。",
                "Kernel options or the cache ratio differ from this preset. Adjust individual settings."))});
        }
        for line in &ui.controls {
            line.writable(
                writable
                    && ws.is_some_and(|ws| {
                        [Scope::Live, Scope::Startup]
                            .into_iter()
                            .any(|scope| ws.available(scope, line.field))
                    }),
            );
        }
        if let Some(button) = self.reload.upgrade() {
            button.set_sensitive(idle && !reviewing);
        }
        ui.details.set_sensitive(idle && !reviewing && ws.is_some());
        ui.review.set_visible(reviewing);
        ui.actions.set_visible(dirty && !reviewing);
        ui.draft.set_visible(dirty && !reviewing);
        ui.discard.set_sensitive(idle);
        ui.approve
            .set_sensitive(idle && reviewing && !self.stale.get() && !self.rt.read_only_mode);
        ui.back.set_sensitive(idle && reviewing);
        let mut has_undo = false;
        let mut has_change = false;
        for (button, scope, undo) in ui.targets() {
            let enabled = ws.is_some_and(|ws| {
                if undo {
                    ws.can_undo(scope)
                } else {
                    edit.as_ref().is_some_and(|edit| allowed(ws, scope, edit))
                }
            });
            button.set_sensitive(enabled && writable && undo != dirty);
            if undo {
                button.set_visible(enabled);
                has_undo |= enabled;
            } else {
                has_change |= enabled;
            }
        }
        ui.previous.set_visible(has_undo && !dirty && !reviewing);
        if dirty {
            let preview = match &edit {
                None => labels::problem(Issue::Invalid, loc).to_owned(),
                Some(edit) => {
                    let summary = edit
                        .changes()
                        .map(|(f, v)| pair(f, v, loc))
                        .collect::<Vec<_>>()
                        .join(" · ");
                    if has_change {
                        summary
                    } else {
                        format!(
                            "{summary}\n{}",
                            tr(
                                loc,
                                "目标值已相同或不可写。",
                                "The targets already match or are read only."
                            )
                        )
                    }
                }
            };
            ui.draft.set_text(&preview);
        }
        let (kind, text) = if !idle {
            (BadgeKind::Neutral, tr(loc, "处理中", "Working"))
        } else if self.stale.get() {
            (BadgeKind::Warn, tr(loc, "需重新读取", "Reload needed"))
        } else if reviewing {
            (BadgeKind::Accent, tr(loc, "待确认", "Review"))
        } else if !writable {
            (BadgeKind::Neutral, tr(loc, "只读", "View only"))
        } else if dirty {
            (BadgeKind::Accent, tr(loc, "草稿", "Draft"))
        } else {
            (BadgeKind::Ok, tr(loc, "已读取", "Loaded"))
        };
        set_badge_state(&ui.badge, kind, text);
    }
}
