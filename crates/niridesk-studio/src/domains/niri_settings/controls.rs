//! Spatial Glass rows for bounded settings. Bind signals only after
//! initialization. An absent declaration is visible as unset. A protected
//! declaration never receives a default value or an editable widget.

use super::*;
use crate::domains::{
    ListRow, build_list_row, build_segmented, set_pointer, widgets_kit::build_compact_dropdown,
};

pub(in crate::domains) struct ScaleSpec {
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub suggested: f64,
    pub snap: fn(f64) -> f64,
    pub clear: bool,
}

impl Form {
    pub(in crate::domains) fn row(
        &self,
        list: &gtk4::Box,
        key: Key,
        note: Option<&str>,
    ) -> Option<ListRow> {
        let original = self.get(key);
        let row = build_list_row(None, title(self.loc, key), note, false);
        list.append(&row.root);
        if original.is_none() {
            let hint = gtk4::Label::new(Some(tr(self.loc, "只读", "Read only")));
            hint.add_css_class("nd-caption");
            row.trailing.append(&hint);
            row.root
                .set_tooltip_text(Some(copy::issue(self.loc, Issue::Protected)));
            return None;
        }
        Some(row)
    }

    pub(in crate::domains) fn toggle(&self, list: &gtk4::Box, key: Key, note: Option<&str>) {
        let Some(row) = self.row(list, key, note) else {
            return;
        };
        let Some(Value::On(on)) = self.get(key) else {
            return;
        };
        let toggle = gtk4::Switch::builder()
            .valign(gtk4::Align::Center)
            .active(*on)
            .build();
        toggle.update_property(&[gtk4::accessible::Property::Label(title(self.loc, key))]);
        set_pointer(&toggle);
        let form = self.clone();
        toggle.connect_active_notify(move |w| form.set(key, Value::On(w.is_active())));
        row.trailing.append(&toggle);
    }

    pub(in crate::domains) fn dropdown(
        &self,
        list: &gtk4::Box,
        key: Key,
        choices: Vec<(Value, String)>,
    ) {
        let Some(row) = self.row(list, key, None) else {
            return;
        };
        let Some(initial) = self.get(key) else { return };
        let (mut values, mut labels): (Vec<_>, Vec<_>) = choices.into_iter().unzip();
        let active = values.iter().position(|x| x == initial).unwrap_or_else(|| {
            values.insert(0, initial.clone());
            labels.insert(0, copy::value(self.loc, key, initial));
            0
        });
        let menu = build_compact_dropdown(&labels, 21);
        menu.set_selected(active as u32);
        menu.add_css_class("nd-user-content");
        menu.update_property(&[gtk4::accessible::Property::Label(title(self.loc, key))]);
        let form = self.clone();
        menu.connect_selected_notify(move |menu| {
            if let Some(value) = values.get(menu.selected() as usize) {
                form.set(key, value.clone());
            }
        });
        row.trailing.append(&menu);
    }

    pub(in crate::domains) fn choices(&self, list: &gtk4::Box, key: Key, values: Vec<Value>) {
        self.dropdown(
            list,
            key,
            values
                .into_iter()
                .map(|value| {
                    let label = copy::value(self.loc, key, &value);
                    (value, label)
                })
                .collect(),
        );
    }

    pub(in crate::domains) fn segments(
        &self,
        list: &gtk4::Box,
        key: Key,
        choices: &[(Value, &str)],
    ) {
        let initial = self.get(key);
        let active = choices.iter().position(|(v, _)| Some(v) == initial);
        let current = initial
            .filter(|_| active.is_none())
            .map(|v| copy::value(self.loc, key, v));
        let Some(row) = self.row(list, key, current.as_deref()) else {
            return;
        };
        let options: Vec<_> = choices
            .iter()
            .enumerate()
            .map(|(i, (_, label))| (i, *label, None))
            .collect();
        let values: Vec<_> = choices.iter().map(|(v, _)| v.clone()).collect();
        let form = self.clone();
        // No exact preset means no selected button. Avoid silently rounding
        // custom proportions or presenting half-width as an inherited value.
        let segments = build_segmented(&options, active.unwrap_or(usize::MAX), move |index| {
            if let Some(value) = values.get(index) {
                form.set(key, value.clone());
            }
        });
        segments.container.add_css_class("nd-tabular");
        segments
            .container
            .update_property(&[gtk4::accessible::Property::Label(title(self.loc, key))]);
        row.trailing.append(&segments.container);
    }

    pub(in crate::domains) fn scale(&self, list: &gtk4::Box, key: Key, spec: ScaleSpec) {
        let source = self.get(key);
        let exact = match source {
            Some(Value::Number(n))
                if n.is_finite() && (spec.min..=spec.max).contains(n) && (spec.snap)(*n) == *n =>
            {
                Some(*n)
            }
            _ => None,
        };
        let needs_switch = exact.is_none() || spec.clear;
        let note = source
            .filter(|_| exact.is_none())
            .map(|v| copy::value(self.loc, key, v));
        let Some(row) = self.row(list, key, note.as_deref()) else {
            return;
        };
        let start = exact.unwrap_or(spec.suggested);
        let adjustment =
            gtk4::Adjustment::new(start, spec.min, spec.max, spec.step, spec.step * 3., 0.);
        let scale = gtk4::Scale::new(gtk4::Orientation::Horizontal, Some(&adjustment));
        scale.add_css_class("nd-tactile-slider");
        scale.set_draw_value(false);
        scale.set_width_request(150);
        scale.set_sensitive(exact.is_some());
        scale.update_property(&[gtk4::accessible::Property::Label(title(self.loc, key))]);
        set_pointer(&scale);
        let metric = gtk4::Label::new(Some(&copy::value(self.loc, key, &Value::Number(start))));
        metric.add_css_class("nd-metric-sm");
        metric.add_css_class("nd-tabular");
        metric.set_width_chars(8);
        metric.set_xalign(1.);
        metric.set_sensitive(exact.is_some());
        row.trailing.append(&scale);
        row.trailing.append(&metric);
        let form = self.clone();
        let readout = metric.downgrade();
        let snap = spec.snap;
        scale.connect_value_changed(move |sc| {
            if sc.is_sensitive() && sc.value().is_finite() {
                let value = Value::Number(snap(sc.value()));
                if let Some(label) = readout.upgrade() {
                    label.set_text(&copy::value(form.loc, key, &value));
                }
                form.set(key, value);
            }
        });
        if needs_switch {
            let toggle = gtk4::Switch::builder()
                .valign(gtk4::Align::Center)
                .active(exact.is_some())
                .build();
            let tip = tr(self.loc, "使用此数值", "Use this value");
            toggle.set_tooltip_text(Some(tip));
            let name = format!("{} · {tip}", title(self.loc, key));
            toggle.update_property(&[gtk4::accessible::Property::Label(&name)]);
            set_pointer(&toggle);
            let form = self.clone();
            let slider = scale.downgrade();
            let readout = metric.downgrade();
            toggle.connect_active_notify(move |sw| {
                let Some(scale) = slider.upgrade() else {
                    return;
                };
                let active = sw.is_active();
                scale.set_sensitive(active);
                if let Some(label) = readout.upgrade() {
                    label.set_sensitive(active);
                }
                if active {
                    form.set(key, Value::Number(snap(scale.value())));
                } else if spec.clear && exact.is_some() {
                    form.set(key, Value::Unset);
                } else if let Some(original) = form.get(key) {
                    form.set(key, original.clone());
                }
            });
            row.trailing.append(&toggle);
        }
    }
}
