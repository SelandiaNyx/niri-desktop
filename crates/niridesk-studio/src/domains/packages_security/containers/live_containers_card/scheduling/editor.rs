//! One explicit choice per review. No preselected value. Quick core
//! limits name the actual IDs even on sparse systems. Manual input remains
//! plain text until resolved against the immutable kernel observation.

use super::*;

#[derive(Clone)]
pub(super) enum OptionRow {
    Placeholder,
    Exact(Choice),
    CoreList,
}

pub(super) struct Editor {
    pub area: gtk4::Box,
    pub(super) menu: gtk4::DropDown,
    pub(super) field: gtk4::Entry,
    picks: Vec<OptionRow>,
}

impl Editor {
    pub fn selected(&self) -> Option<Choice> {
        match self.picks.get(self.menu.selected() as usize)? {
            OptionRow::Placeholder => None,
            OptionRow::Exact(value) => Some(value.clone()),
            OptionRow::CoreList => Some(Choice::Set(Limit::Cores(self.field.text().to_string()))),
        }
    }

    pub fn install(
        loc: UiLocale,
        dialog: &libadwaita::AlertDialog,
        rows: Vec<(String, OptionRow)>,
        mask: &str,
    ) -> Self {
        let area = gtk4::Box::new(gtk4::Orientation::Vertical, 7);
        let (titles, picks): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
        let labels = titles.iter().map(String::as_str).collect::<Vec<_>>();
        let menu = gtk4::DropDown::from_strings(&labels);
        menu.set_selected(0);
        menu.set_hexpand(true);
        menu.add_css_class("nd-user-content");
        area.append(&menu);
        let field = gtk4::Entry::builder()
            .text(mask)
            .max_length(4088)
            .hexpand(true)
            .visible(false)
            .build();
        field.set_tooltip_text(Some(tr(
            loc,
            "保留部分编号，可用逗号或连字符。",
            "Keep some IDs using commas or ranges.",
        )));
        field.add_css_class("nd-user-content");
        area.append(&field);
        let custom = picks.iter().position(|v| matches!(v, OptionRow::CoreList));
        let weak = dialog.downgrade();
        let entry = field.downgrade();
        dialog.set_response_enabled("review", false);
        menu.connect_selected_notify(move |menu| {
            let selection = menu.selected();
            if let Some(field) = entry.upgrade() {
                field.set_visible(Some(selection as usize) == custom);
            }
            if let Some(d) = weak.upgrade() {
                d.set_response_enabled("review", selection != 0);
            }
        });
        Self {
            area,
            menu,
            field,
            picks,
        }
    }
}

pub(super) fn choices(loc: UiLocale, review: &Review) -> Vec<(String, OptionRow)> {
    let mut rows = vec![(
        tr(loc, "选择一项更改", "Choose one change").into(),
        OptionRow::Placeholder,
    )];
    let state = review.state();
    if review.readonly().is_some() {
        return rows;
    }
    let ids = state.core_ids();
    if ids.len() > 1 && state.can_edit(&Limit::Cores(String::new())) {
        // Name the precise indices. CPU numbering carries no guaranteed
        // physical-core, SMT or performance-class meaning.
        let a = ids[0];
        let b = ids[1];
        let pair = if a + 1 == b {
            format!("{a}-{b}")
        } else {
            format!("{a},{b}")
        };
        for mask in [a.to_string(), pair] {
            let item = Choice::Set(Limit::Cores(mask.clone()));
            if review.proposed(&item).is_some() {
                let title = format!("{}  {mask}", tr(loc, "仅使用核心", "Use only core IDs"));
                rows.push((title, OptionRow::Exact(item)));
            }
        }
        rows.push((
            tr(loc, "自选核心编号", "Choose core IDs").into(),
            OptionRow::CoreList,
        ));
    }
    for (percent, limit) in review.quota_presets() {
        rows.push((
            format!("{percent}%  {}", tr(loc, "单核时间", "of one logical CPU")),
            OptionRow::Exact(Choice::Set(limit)),
        ));
    }
    rows
}
