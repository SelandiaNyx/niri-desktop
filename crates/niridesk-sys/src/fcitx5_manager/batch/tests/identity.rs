//! Exercises the same immutable edits as Studio. No real processes, input
//! methods, settings or package installs. Tamper only with test receipts,
//! including valid-looking text in otherwise untouched sections.

use super::super::super::{parse_fcitx5_core_config, parse_fcitx5_ui_config};
use super::*;
use crate::input_devices::parse_fcitx5_profile;
use Fcitx5ProfileAction::*;
use niridesk_config::proof;
use serde_json::{Value, json};

const GROUPS: &str = concat!(
    "[Groups/0]\r\nName=A\r\nDefault Layout=us\r\nDefaultIM=mozc\r\n",
    "[Groups/0/Items/0]\r\nName=keyboard-us\r\n",
    "[Groups/0/Items/1]\r\nName=mozc\r\n",
    "[Groups/1]\r\nName=B\r\nDefault Layout=de\r\n  DefaultIM = rime \t\r\n",
    "[Groups/1/Items/0]\r\nName=keyboard-de\r\n",
    "  [Groups/1/Items/1] \r\nName=rime\r\nAddon=handmade\r\n",
    "[Groups/1/Items/2]\r\nName=pinyin\r\nLayout=de-nodeadkeys\r\n",
);
const ORDER: &str = "[GroupOrder]\r\n0=B\r\n1=A\r\nExtension=untouched";

fn method(group: &str, id: &str, action: Fcitx5ProfileAction) -> Fcitx5Edit {
    Fcitx5Edit::Method {
        group: Some(group.to_owned()),
        id: id.to_owned(),
        action,
    }
}

fn receipt(f: &Fixture) -> PathBuf {
    f.backups
        .join("fcitx5-batches")
        .join(proof::scope_key("fcitx5-batch", &f.root))
        .join("receipt.json")
}

#[test]
fn numeric_aliases_do_not_select_or_replace_a_different_group() {
    for order in [
        "0=A\n00=B\n1=B\n",
        "0=A\n+0=B\n1=B\n",
        "0=A\n2=B\n",
        "0=A\n1=A\n",
        "0=A\n0=B\n",
        "0=gone\n1=A\n",
        "1=B\n",
    ] {
        let f = Fixture::new();
        let profile = format!("{GROUPS}[GroupOrder]\n{order}");
        f.set(Slot::Profile, &profile);
        if order.contains("00=") || order.contains("+0=") {
            assert_eq!(
                parse_fcitx5_profile(&profile).active_group.as_deref(),
                Some("A")
            );
        }
        let view = f.load();
        assert_eq!(view.check(Slot::Profile), Err(Problem::InvalidFormat));
        for action in [
            method("B", "rime", Remove),
            method("A", "pinyin", Add),
            Fcitx5Edit::Ready { prefer_rime: true },
        ] {
            assert_eq!(view.review(action).err(), Some(Problem::InvalidFormat));
        }
        assert_eq!(f.raw(Slot::Profile), profile);
        assert!(!f.backups.exists());
        view.review(Fcitx5Edit::Core(Fcitx5CoreConfig::default()))
            .unwrap()
            .commit()
            .unwrap();
        assert_eq!(f.raw(Slot::Profile), profile);
    }
    let f = Fixture::new();
    f.set(Slot::Profile, GROUPS);
    assert_eq!(f.load().check(Slot::Profile), Err(Problem::InvalidFormat));
}

#[test]
fn row_actions_are_bound_to_one_group_and_default_never_reorders() {
    let f = Fixture::new();
    let raw = format!("{GROUPS}{ORDER}");
    f.set(Slot::Profile, &raw);
    let sheet = f.load();
    assert_eq!(
        sheet.review(method("A", "mozc", Remove)).err(),
        Some(Problem::Changed)
    );
    for (id, action) in [
        ("missing", Up),
        ("keyboard-de", Up),
        ("rime", Add),
        ("pinyin", Down),
        ("keyboard-de", Remove),
        ("keyboard-de", Default),
        ("rime", Remove),
    ] {
        assert_eq!(
            sheet.review(method("B", id, action)).err(),
            Some(Problem::InvalidChoice)
        );
    }
    let set = sheet.review(method("B", "pinyin", Default)).unwrap();
    assert_eq!(set.files().len(), 1);
    set.commit().unwrap();
    assert_eq!(
        f.raw(Slot::Profile),
        raw.replace("DefaultIM = rime", "DefaultIM = pinyin")
    );
    f.load().review_undo().unwrap().commit().unwrap();
    assert_eq!(f.raw(Slot::Profile), raw);
    let move_up = f.load().review(method("B", "pinyin", Up)).unwrap();
    move_up.commit().unwrap();
    let moved = f.raw(Slot::Profile);
    assert_eq!(
        moved,
        raw.replace("Items/1] \r", "Items/2] \r")
            .replace("[Groups/1/Items/2]\r", "[Groups/1/Items/1]\r")
    );
    f.load().review_undo().unwrap().commit().unwrap();
    assert_eq!(f.raw(Slot::Profile), raw);

    let pending = f.load().review(method("B", "new-method", Add)).unwrap();
    f.set(Slot::Profile, raw.replace("0=B\r\n1=A", "0=A\r\n1=B"));
    assert_eq!(pending.commit(), Err(Problem::Changed));
    assert_eq!(
        f.load().review(method("B", "new-method", Add)).err(),
        Some(Problem::Changed)
    );
    assert!(f.raw(Slot::Profile).contains("Name=mozc"));
}

#[test]
fn one_add_preserves_an_implicit_default_and_never_invents_a_keyboard_in_a_custom_group() {
    let f = Fixture::new();
    let raw = "[Groups/0]\r\nName=A\r\nDefault Layout=fr\r\n[Groups/0/Items/0]\r\nName=custom";
    f.set(Slot::Profile, raw);
    let review = f.load().review(method("A", "rime", Add)).unwrap();
    review.commit().unwrap();
    assert_eq!(
        f.raw(Slot::Profile),
        format!("{raw}\r\n\r\n[Groups/0/Items/1]\r\nName=rime\r\n")
    );
    f.load().review_undo().unwrap().commit().unwrap();
    assert_eq!(f.raw(Slot::Profile), raw);
}

#[test]
fn sparse_and_out_of_order_shortcuts_do_not_become_active_or_change_line_endings() {
    let f = Fixture::new();
    let raw = concat!(
        "# header\r\n[Hotkey/TriggerKeys]\r\n1=Zenkaku_Hankaku\r\n",
        "   0 = Control+space  \r\n# personal\r\n7=Hangul\r\n",
        "X-Custom=untouched\r\n[Behavior]\r\nOther=true"
    );
    f.set(Slot::Core, raw);
    for mut draft in [settings::effective(raw), parse_fcitx5_core_config(raw)] {
        draft.trigger_keys[0] = "Shift_L".into();
        let plan = f.load().review(Fcitx5Edit::Core(draft)).unwrap();
        plan.commit().unwrap();
        let changed = f.raw(Slot::Core);
        assert_eq!(changed, raw.replace("Control+space", "Shift_L"));
        assert_eq!(
            settings::effective(&changed).trigger_keys,
            ["Shift_L", "Zenkaku_Hankaku"]
        );
        f.load().review_undo().unwrap().commit().unwrap();
        assert_eq!(f.raw(Slot::Core), raw);
    }
}

#[test]
fn closing_a_gap_or_editing_an_ambiguous_trigger_is_blocked_independently() {
    for line in ["00=custom", "+0=custom", "2=custom"] {
        let f = Fixture::new();
        let raw = format!(
            "[Hotkey/TriggerKeys]\r\n0=Control+space\r\n{line}\r\n[Behavior]\r\nActiveByDefault=False"
        );
        f.set(Slot::Core, &raw);
        let mut draft = settings::effective(&raw);
        draft.trigger_keys.push("Shift_L".into());
        assert!(f.load().review(Fcitx5Edit::Core(draft)).is_err());
        let mut changed = settings::effective(&raw);
        changed.active_by_default = true;
        f.load()
            .review(Fcitx5Edit::Core(changed))
            .unwrap()
            .commit()
            .unwrap();
        assert_eq!(f.raw(Slot::Core), raw.replace("=False", "=True"));
        f.load().review_undo().unwrap().commit().unwrap();
        assert_eq!(f.raw(Slot::Core), raw);
    }
}

#[test]
fn choosing_a_secondary_key_as_primary_cannot_collapse_later_indices() {
    let f = Fixture::new();
    let raw = "[Hotkey/TriggerKeys]\r\n0=Control+space\r\n1=Shift_L\r\n2=Hangul\r\n";
    f.set(Slot::Core, raw);
    let mut draft = settings::effective(raw);
    draft.trigger_keys[0] = "Shift_L".into();
    assert_eq!(
        f.load().review(Fcitx5Edit::Core(draft)).err(),
        Some(Problem::InvalidChoice)
    );
    assert_eq!(f.raw(Slot::Core), raw);
}

#[test]
fn a_panel_toggle_preserves_quoted_font_and_unselected_custom_theme() {
    let f = Fixture::new();
    for theme in ["default", "Custom/Family"] {
        let raw = format!("Theme={theme}\r\nFont=\"  CJK 11  \"\r\nPreferTextIcon=False\r\n");
        f.set(Slot::ClassicUi, &raw);
        let mut ui = parse_fcitx5_ui_config(&raw);
        ui.prefer_text_icon = true;
        f.load()
            .review(Fcitx5Edit::Panel {
                ui,
                page_size: None,
            })
            .unwrap()
            .commit()
            .unwrap();
        assert_eq!(f.raw(Slot::ClassicUi), raw.replace("False", "True"));
        f.load().review_undo().unwrap().commit().unwrap();
        assert_eq!(f.raw(Slot::ClassicUi), raw);
    }
}

#[test]
fn save_does_not_grant_reload_to_a_new_or_unverified_process() {
    use Fcitx5Activity::*;
    assert!(Running(42).same_instance(Running(42)));
    for old in [Stopped, Unknown, Running(41)] {
        assert!(!Running(42).same_instance(old));
    }
    assert!(!Stopped.same_instance(Stopped));
    assert!(!Unknown.same_instance(Unknown));
}

fn corrupt_previous(f: &Fixture, replacement: impl FnOnce(&str) -> String) {
    let file = receipt(f);
    let mut journal: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let original = &mut journal["previous"]["items"][0]["original"];
    let previous = original.as_str().unwrap();
    let altered = replacement(previous);
    assert_ne!(altered, previous);
    *original = json!(altered);
    fs::write(file, serde_json::to_vec(&journal).unwrap()).unwrap();
    let view = f.load();
    assert_eq!(view.history(), Ok(Fcitx5History::Stale));
    assert_eq!(view.review_undo().err(), Some(Problem::Changed));
}

#[test]
fn receipt_cannot_restore_an_unrelated_group_or_extension_even_with_a_current_version() {
    let f = Fixture::new();
    f.set(Slot::Profile, format!("{GROUPS}{ORDER}"));
    f.load()
        .review(method("B", "pinyin", Default))
        .unwrap()
        .commit()
        .unwrap();
    corrupt_previous(&f, |text| text.replace("Name=mozc", "Name=other"));
    assert!(f.raw(Slot::Profile).contains("Name=mozc"));
    let raw = "[Behavior]\nDefaultPageSize=4\nOther=mine\n";
    f.set(Slot::Core, raw);
    let mut draft = settings::effective(raw);
    draft.page_size = 8;
    f.load()
        .review(Fcitx5Edit::Core(draft))
        .unwrap()
        .commit()
        .unwrap();
    corrupt_previous(&f, |s| s.replace("Other=mine", "Other=forged"));
    let raw = "Theme=mine\n[Extra]\nOther=mine\n";
    f.set(Slot::ClassicUi, raw);
    let mut ui = parse_fcitx5_ui_config(raw);
    ui.per_screen_dpi = !ui.per_screen_dpi;
    f.load()
        .review(Fcitx5Edit::Panel {
            ui,
            page_size: None,
        })
        .unwrap()
        .commit()
        .unwrap();
    corrupt_previous(&f, |s| s.replace("Other=mine", "Other=changed"));
    let raw = "CloudPinyinEnabled=False\nPrediction=False\nProxy=private\n";
    f.set(Slot::Pinyin, raw);
    let mut py = pinyin::effective(Some(raw), None, true);
    py.prediction_enabled = true;
    f.load()
        .review(Fcitx5Edit::Pinyin(py))
        .unwrap()
        .commit()
        .unwrap();
    corrupt_previous(&f, |s| s.replace("private", "another"));
    let raw = "--keep\r\n";
    f.set(Slot::Electron, raw);
    f.load()
        .review(Fcitx5Edit::Electron(true))
        .unwrap()
        .commit()
        .unwrap();
    corrupt_previous(&f, |s| format!("--unreviewed-option\r\n{s}"));
    assert!(!f.raw(Slot::Electron).contains("--unreviewed"));
}

#[test]
fn interrupted_inverse_is_proved_in_the_other_direction_and_untrusted_recovery_can_only_keep() {
    let f = Fixture::new();
    f.load()
        .review(Fcitx5Edit::Electron(true))
        .unwrap()
        .commit()
        .unwrap();
    let written = f.raw(Slot::Electron);
    let file = receipt(&f);
    let mut journal: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let old = journal["previous"]["items"][0].clone();
    let mut pending = old.clone();
    pending["original"] = json!(written);
    pending["base"] = old["installed"].clone();
    pending["desired"] = json!(proof::content(Slot::Electron.relative(), None));
    pending["installed"] = old["base"].clone();
    journal["pending"] = json!({"nonce": proof::new_nonce().unwrap(), "items":[pending]});
    fs::remove_file(f.path(Slot::Electron)).unwrap();
    fs::write(&file, serde_json::to_vec(&journal).unwrap()).unwrap();
    let review = f.load().review_recovery(false).unwrap();
    assert_eq!(review.after(Slot::Electron), Some(written.as_str()));
    review.commit().unwrap();
    assert_eq!(f.raw(Slot::Electron), written);

    let f = super::recovery::interrupted(1, false);
    let file = receipt(&f);
    let mut journal: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    journal["pending"]["items"][0]["original"] = json!("--unapproved\n");
    fs::write(&file, serde_json::to_vec(&journal).unwrap()).unwrap();
    let snapshot = f.load();
    let before = f.raw(Slot::Electron);
    assert_eq!(
        snapshot.review_recovery(false).err(),
        Some(Problem::Changed)
    );
    assert!(matches!(
        snapshot.history(),
        Ok(Fcitx5History::Interrupted { conflict: true, .. })
    ));
    snapshot.review_recovery(true).unwrap().commit().unwrap();
    assert_eq!(f.raw(Slot::Electron), before);
}
