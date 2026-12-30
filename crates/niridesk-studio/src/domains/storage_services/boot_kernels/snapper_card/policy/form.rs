//! Compact controls inside the existing storage card. Unknown settings are
//! shown as unavailable and never synthesized. Durations use exact integral
//! units so opening or closing the form cannot round a native seconds value.

use super::*;
use crate::domains::{build_disclosure, make_pill_button, set_pointer};
use snapper_policy::{Kind, Timers};

pub(super) enum Input {
    Toggle(gtk4::Switch),
    Count(gtk4::Entry),
    Age(gtk4::Entry, gtk4::DropDown),
}

impl Input {
    fn read(&self, field: Field) -> Result<String, Issue> {
        let invalid = Issue::Invalid(field);
        let value = match self {
            Self::Toggle(toggle) => if toggle.is_active() { "yes" } else { "no" }.to_owned(),
            Self::Count(entry) => entry.text().to_string(),
            Self::Age(entry, unit) => {
                let text = entry.text();
                if !field.accepts(text.as_str()) {
                    return Err(invalid);
                }
                let factor = *text::FACTORS.get(unit.selected() as usize).ok_or(invalid)?;
                text.parse::<u32>()
                    .ok()
                    .and_then(|n| n.checked_mul(factor))
                    .ok_or(invalid)?
                    .to_string()
            }
        };
        if !field.accepts(&value) {
            return Err(invalid);
        }
        Ok(value)
    }
}

type Draft = Vec<(Field, String)>;

pub(super) struct Fields(Vec<(Field, Input)>);
impl Fields {
    pub(super) fn draft(&self) -> Result<Draft, Issue> {
        self.0
            .iter()
            .map(|(field, input)| Ok((*field, input.read(*field)?)))
            .collect()
    }
}

pub(super) struct Form {
    pub widget: gtk4::Box,
    pub save: gtk4::Button,
    pub undo: gtk4::Button,
    pub fields: Fields,
    pub status: gtk4::Label,
}

fn entry(label: &str, value: &str, width: i32) -> gtk4::Entry {
    // Keep invalid pasted text visible instead of truncating overlong numbers
    // to a smaller valid limit. The backend checks the complete draft too.
    let edit = gtk4::Entry::builder()
        .text(value)
        .width_chars(width)
        .max_width_chars(width)
        .xalign(1.)
        .build();
    edit.update_property(&[gtk4::accessible::Property::Label(label)]);
    edit.add_css_class("nd-tabular");
    edit
}

fn row(loc: UiLocale, parent: &gtk4::Box, field: Field, current: Option<&str>) -> Option<Input> {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    row.set_css_classes(&["nd-row", "compact"]);
    let title = text::label(loc, field);
    let label = caption(title);
    label.set_hexpand(true);
    label.set_max_width_chars(28);
    row.append(&label);
    parent.append(&row);
    let Some(raw) = current.filter(|v| field.accepts(v)) else {
        let missing = caption(tr(loc, "未设或已自定义", "Unset or custom"));
        missing.set_max_width_chars(16);
        row.append(&missing);
        return None;
    };
    Some(match field.kind() {
        Kind::Switch => {
            let control = gtk4::Switch::builder()
                .active(raw == "yes")
                .valign(gtk4::Align::Center)
                .build();
            control.update_property(&[gtk4::accessible::Property::Label(title)]);
            set_pointer(&control);
            row.append(&control);
            Input::Toggle(control)
        }
        Kind::Count => {
            let count = entry(title, raw, 13);
            row.append(&count);
            Input::Count(count)
        }
        Kind::Seconds => {
            let (amount, index) = text::split_age(raw.parse().ok()?);
            let age = entry(title, &amount.to_string(), 8);
            age.set_input_purpose(gtk4::InputPurpose::Digits);
            let units = gtk4::DropDown::from_strings(&text::duration_units(loc));
            units.set_selected(index as u32);
            units.update_property(&[gtk4::accessible::Property::Label(tr(
                loc,
                "保护期单位",
                "Age unit",
            ))]);
            set_pointer(&units);
            row.append(&age);
            row.append(&units);
            Input::Age(age, units)
        }
    })
}

fn heading(parent: &gtk4::Box, title: &str, description: &str) {
    let label = caption(title);
    label.set_css_classes(&["nd-row-title"]);
    label.set_margin_top(6);
    parent.append(&label);
    parent.append(&caption(description));
}

pub(super) fn build<'a>(
    loc: UiLocale,
    get: impl Fn(Field) -> Option<&'a str>,
    timers: &Timers,
    writable: bool,
    can_undo: bool,
    expanded: bool,
) -> Form {
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let controls = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
    let mut entries = Vec::new();
    let auto = match get(Field::Automatic) {
        Some("yes") => tr(loc, "本卷已参与", "Opted in"),
        Some("no") => tr(loc, "本卷未参与", "Opted out"),
        _ => tr(loc, "未知", "Unknown"),
    };
    content.append(&caption(&text::schedule(loc, timers)));
    content.append(&caption(tr(
        loc,
        "各卷共用系统计划。开关决定本卷是否参与，保留份数不改变创建时间。定时器停止时，对应任务不会自动执行。",
        "Volumes share a schedule. Choose whether this volume participates. Retention counts do not change creation times. A stopped timer does not run its task.",
    )));
    content.append(&controls);
    controls.set_sensitive(writable);
    for field in Field::ALL {
        match field {
            Field::PruneTimeline => heading(
                &controls,
                tr(loc, "时间线保留份数", "Timeline retention"),
                tr(
                    loc,
                    "每个时段选留一份，同一份可跨档保留。填 0 表示该档不保留。可填整数或范围（如 2-10），空间不足时可缩减到下限。",
                    "Keep one per period. A copy can count in multiple periods. Use 0 to skip a tier, a count, or a range such as 2-10 to permit fewer copies under space pressure.",
                ),
            ),
            Field::PruneNumber => heading(
                &controls,
                tr(loc, "按数量保留", "Count-based retention"),
                tr(
                    loc,
                    "普通和重要快照分别计数。只影响标有数量清理规则的快照，不限制全部手动快照。",
                    "Regular and important copies are counted separately. Only snapshots tagged for count cleanup are covered, not every manual snapshot.",
                ),
            ),
            Field::PruneEmpty => heading(
                &controls,
                tr(loc, "没有文件变化的快照对", "Pairs with no file changes"),
                tr(
                    loc,
                    "各保护期只规定多久后才可清理，不能保证届时一定清理。",
                    "Each minimum age protects newer snapshots. Reaching that age does not guarantee immediate removal.",
                ),
            ),
            _ => {}
        }
        if let Some(input) = row(loc, &controls, field, get(field)) {
            entries.push((field, input));
        }
    }
    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let save = make_pill_button(tr(loc, "检查更改", "Review changes"), true);
    let undo = make_pill_button(tr(loc, "撤销上次更改", "Undo last change"), false);
    save.set_sensitive(writable);
    undo.set_sensitive(writable && can_undo);
    actions.append(&save);
    actions.append(&undo);
    content.append(&actions);
    let status = caption("");
    content.append(&status);
    let widget = build_disclosure(
        tr(
            loc,
            "自动快照与保留策略",
            "Automatic snapshots and retention",
        ),
        Some(auto),
        expanded,
        &content,
    );
    Form {
        widget,
        save,
        undo,
        fields: Fields(entries),
        status,
    }
}

#[cfg(test)]
mod tests;
