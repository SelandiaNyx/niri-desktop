//! Compact, per-capsule visibility and refresh controls in the existing
//! disclosure. Preserve a valid interval selected by a different editor.
//! Retired rows never address a new capsule by list position or reused ID.

use crate::domains::{set_pointer, widgets_kit::build_compact_dropdown};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DeclarativeStatusCapsule as Capsule, RailLayoutConfig};
use std::{cell::RefCell, rc::Rc};

fn intervals(value: u16) -> Vec<u16> {
    let mut options = vec![5, 15, 30, 60, 120, 300];
    if let Err(index) = options.binary_search(&value) {
        options.insert(index, value);
    }
    options
}

pub(super) fn append(
    trailing: &gtk4::Box,
    capsule: &Capsule,
    state: &Rc<RefCell<RailLayoutConfig>>,
    persist: &Rc<dyn Fn(RailLayoutConfig, &'static str)>,
    ro: bool,
    loc: UiLocale,
) {
    let choices = intervals(capsule.interval_secs);
    let suffix = tr(loc, "秒", "s");
    let labels = choices
        .iter()
        .map(|value| format!("{value} {suffix}"))
        .collect::<Vec<_>>();
    let timing = build_compact_dropdown(&labels, 8);
    timing.set_tooltip_text(Some(tr(loc, "检查间隔", "Check interval")));
    timing.set_sensitive(!ro);
    if let Ok(index) = choices.binary_search(&capsule.interval_secs) {
        timing.set_selected(index as u32);
    }
    let active = gtk4::CheckButton::with_label(tr(loc, "仅活跃时显示", "Only when active"));
    active.set_active(capsule.hide_when_inactive);
    active.set_sensitive(!ro);
    set_pointer(&active);
    let change = {
        let state = Rc::clone(state);
        let persist = Rc::clone(persist);
        let initial = capsule.clone();
        Rc::new(move |seconds: Option<u16>, hide: Option<bool>| {
            let mut next = state.borrow().clone();
            let Some(item) = next.capsules.iter_mut().find(|c| **c == initial) else {
                return;
            };
            if let Some(seconds) = seconds {
                item.interval_secs = seconds;
            }
            if let Some(hide) = hide {
                item.hide_when_inactive = hide;
            }
            if *item != initial {
                persist(next, tr(loc, "已更新状态胶囊。", "Updated status capsule."));
            }
        })
    };
    let set_interval = Rc::clone(&change);
    timing.connect_selected_notify(move |menu| {
        if !ro
            && menu.is_mapped()
            && menu.is_sensitive()
            && let Some(value) = choices.get(menu.selected() as usize)
        {
            set_interval(Some(*value), None);
        }
    });
    active.connect_toggled(move |button| {
        if !ro && button.is_mapped() && button.is_sensitive() {
            change(None, Some(button.is_active()));
        }
    });
    trailing.append(&timing);
    trailing.append(&active);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn existing_intervals_are_preserved_once_in_sorted_choices() {
        for current in 5..=300 {
            let values = intervals(current);
            assert!(values.windows(2).all(|pair| pair[0] < pair[1]));
            assert!(values.contains(&current));
            assert_eq!(values.first(), Some(&5));
            assert_eq!(values.last(), Some(&300));
        }
    }
}
