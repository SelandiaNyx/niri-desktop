//! Rebuild a saved transition from the visible typed settings. A private
//! receipt detects version changes but cannot authorize writing arbitrary
//! INI keys, another group, a proxy, or unrelated Chromium arguments.
//! All comparisons are byte-exact and have no filesystem or process access.

use super::super::{parse_fcitx5_ui_config, profile};
use super::*;
use crate::input_devices::parse_fcitx5_profile;
use validation::{get, put};

fn profile_matches(original: &str, installed: &str) -> bool {
    let source = parse_fcitx5_profile(original);
    let target = parse_fcitx5_profile(installed);
    let Some(group) = target.groups.first() else {
        return false;
    };
    if source.active_group.is_some() && source.active_group != target.active_group {
        return false;
    }
    let Some(layout) = group.default_layout.as_deref() else {
        return false;
    };
    let items: Vec<_> = group.items.iter().map(|item| item.name.clone()).collect();
    let default = group.default_im.as_deref();
    // A hand-written group can inherit a default. A move may leave it
    // implicit and a default-only action may replace it without a move.
    [(false, default), (false, None), (true, default)]
        .into_iter()
        .any(|(whole, choice)| {
            profile::update(original, &items, layout, choice, whole).is_ok_and(|s| s == installed)
        })
}

pub(super) fn written(slot: Slot, before: Option<&str>, after: &str) -> bool {
    let src = before.unwrap_or_default();
    if src == after
        || validation::existing(slot, src).is_err()
        || validation::existing(slot, after).is_err()
    {
        return false;
    }
    match slot {
        Slot::Profile => profile_matches(src, after),
        Slot::Core => {
            let values = settings::effective(after);
            settings::core(before, &values).is_ok_and(|s| s == after)
                // Saving only a panel's page size can create a sparse
                // core config without installing any trigger defaults.
                || (settings::effective(src).page_size != values.page_size
                    && put(src, "Behavior", "DefaultPageSize", Some(&values.page_size.to_string())) == after)
        }
        Slot::ClassicUi => {
            settings::panel(before, &parse_fcitx5_ui_config(after)).is_ok_and(|s| s == after)
        }
        Slot::Pinyin => pinyin::local(src, &pinyin::effective(Some(after), None, true))
            .is_ok_and(|s| s == after),
        Slot::CloudPinyin => {
            let Some(provider @ ("Google" | "GoogleCN" | "Baidu")) = get(after, "", "Backend")
            else {
                return false;
            };
            put(src, "", "Backend", Some(provider)) == after
        }
        Slot::Electron | Slot::Chromium | Slot::Chrome => validation::managed(after)
            .and_then(|enabled| validation::flags(src, enabled))
            .is_ok_and(|s| s == after),
    }
}
