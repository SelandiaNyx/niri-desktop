//! Keep user-facing display names separate from the connector used on
//! the wire. Unknown, missing and duplicate names cannot select the wrong
//! connector. The saved value stays available during a disconnect.

use gtk4::{gdk, prelude::*};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::RailPlacement as Choice;

pub(super) struct Options {
    pub(super) labels: Vec<String>,
    pub(super) choices: Vec<Choice>,
    pub(super) selected: u32,
    pub(super) offline: bool,
}

pub(super) fn monitors(widget: &gtk4::DropDown) -> gtk4::gio::ListModel {
    gtk4::prelude::WidgetExt::display(widget).monitors()
}

pub(super) fn available(widget: &gtk4::DropDown) -> Vec<String> {
    let model = monitors(widget);
    (0..model.n_items())
        .filter_map(|index| {
            let item = model.item(index)?.downcast::<gdk::Monitor>().ok()?;
            item.is_valid()
                .then(|| item.connector())?
                .map(|g| g.to_string())
        })
        .collect()
}

pub(super) fn options(loc: UiLocale, saved: &Choice, names: Vec<String>) -> Options {
    let mut labels: Vec<String> = [
        tr(loc, "默认屏幕", "Default display"),
        tr(loc, "跟随焦点", "Follow focus"),
        tr(loc, "所有屏幕", "All displays"),
    ]
    .map(str::to_owned)
    .into();
    let mut choices = vec![Choice::Primary, Choice::Focused, Choice::All];
    // Match the ASCII-insensitive choice made by the Stage registry. Never
    // normalize what gets persisted when a compositor changes name casing.
    let mut by_name = std::collections::BTreeMap::new();
    for name in names
        .into_iter()
        .filter(|name| Choice::valid_connector(name))
    {
        by_name
            .entry(name.to_ascii_lowercase())
            .and_modify(|entry| *entry = None)
            .or_insert(Some(name));
    }
    for mut name in by_name.into_values().flatten() {
        if let Choice::Output(stored) = saved
            && stored.eq_ignore_ascii_case(&name)
        {
            name = stored.clone();
        }
        labels.push(name.clone());
        choices.push(Choice::Output(name));
    }
    let mut offline = false;
    if let Choice::Output(stored) = saved
        && !choices.contains(saved)
    {
        offline = true;
        labels.push(format!("{} · {}", stored, tr(loc, "不可用", "Unavailable")));
        choices.push(saved.clone());
    }
    let selected = choices
        .iter()
        .position(|candidate| candidate == saved)
        .unwrap_or(0) as u32;
    Options {
        labels,
        choices,
        selected,
        offline,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_does_not_replace_an_offline_connector_or_guess_an_ambiguous_name() {
        let saved = Choice::Output("Panel A".into());
        let unavailable = options(
            UiLocale::ZhCn,
            &saved,
            [
                "Panel A",
                "PANEL A",
                "Output-X",
                "bad\nvalue",
                "Duplicate",
                "duplicate",
            ]
            .map(str::to_owned)
            .into(),
        );
        assert!(unavailable.offline);
        assert_eq!(unavailable.choices.len(), 5);
        assert_eq!(unavailable.choices[unavailable.selected as usize], saved);
        assert!(unavailable.labels.last().unwrap().contains("不可用"));

        let restored = options(UiLocale::EnUs, &saved, vec!["panel a".into()]);
        assert!(!restored.offline);
        assert_eq!(restored.choices.len(), 4);
        assert_eq!(restored.choices[restored.selected as usize], saved);
        assert_eq!(restored.labels[3], "Panel A");
    }
}
