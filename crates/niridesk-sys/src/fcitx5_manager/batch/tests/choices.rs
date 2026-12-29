//! Check active groups, candidate options and cloud privacy on real byte
//! fixtures. No actual provider, session, desktop or product profile is used.

use super::super::super::{
    parse_fcitx5_core_config, parse_fcitx5_ui_config, save_fcitx5_pinyin_config_in,
};
use super::*;

#[tokio::test]
async fn explicit_choice_is_pinned_and_uncertain_undo_never_claims_a_named_vendor() {
    let f = Fixture::new();
    let mut displayed = pinyin::effective(None, None, true);
    assert!(displayed.cloud_backend.is_empty());
    displayed.cloud_pinyin_enabled = true;
    assert_eq!(
        f.load().review(Fcitx5Edit::Pinyin(displayed)).err(),
        Some(Problem::InvalidChoice)
    );
    let enabled = Fcitx5PinyinConfig {
        cloud_pinyin_enabled: true,
        cloud_backend: "GoogleCN".into(),
        ..Default::default()
    };
    let plan = f.load().review(Fcitx5Edit::Pinyin(enabled)).unwrap();
    assert_eq!(plan.cloud_recipient(), Ok(Some("GoogleCN")));
    assert_eq!(plan.after(Slot::CloudPinyin), Some("Backend=GoogleCN\n"));
    assert_eq!(
        plan.apply(Some("GoogleCN")).await,
        Ok(Fcitx5Reload::Stopped)
    );
    assert_eq!(f.raw(Slot::CloudPinyin), "Backend=GoogleCN\n");
    f.load().review_undo().unwrap().apply(None).await.unwrap();
    assert!(!f.path(Slot::CloudPinyin).exists());
    assert!(!f.path(Slot::Pinyin).exists());

    for source in ["# default\n", "Backend=ThirdParty\n# private endpoint\n"] {
        let f = Fixture::new();
        f.set(Slot::Pinyin, "CloudPinyinEnabled=True\n");
        f.set(Slot::CloudPinyin, source);
        f.load()
            .review(Fcitx5Edit::Pinyin(Default::default()))
            .unwrap()
            .apply(None)
            .await
            .unwrap();
        let restore = || f.load().review_undo().unwrap();
        assert_eq!(restore().cloud_recipient(), Ok(Some("Unverified")));
        assert_eq!(
            restore().apply(Some("GoogleCN")).await,
            Err(Problem::InvalidChoice)
        );
        assert_eq!(f.raw(Slot::Pinyin), "CloudPinyinEnabled=False\n");
        assert_eq!(
            restore().reload_targets(),
            [Slot::CloudPinyin, Slot::Pinyin]
        );
        restore().apply(Some("Unverified")).await.unwrap();
        assert_eq!(f.raw(Slot::CloudPinyin), source);
    }
}

#[test]
fn switching_the_service_requires_a_known_single_token_and_installs_it_before_enabling() {
    let f = Fixture::new();
    let config = |provider: &str| {
        Fcitx5Edit::Pinyin(Fcitx5PinyinConfig {
            cloud_pinyin_enabled: true,
            cloud_backend: provider.into(),
            ..Default::default()
        })
    };
    for invalid in [
        "Baidu\nProxy=example",
        "Google\n[Options]\nProxy=private",
        "Other",
        "",
    ] {
        assert_eq!(
            f.load().review(config(invalid)).err(),
            Some(Problem::InvalidChoice)
        );
    }
    let review = f.load().review(config("Baidu")).unwrap();
    let mut order = Vec::new();
    review
        .publish(|slot| {
            order.push(slot);
            if slot == Slot::CloudPinyin {
                assert!(!f.path(Slot::Pinyin).exists());
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(order, [Slot::CloudPinyin, Slot::Pinyin]);
}

#[test]
fn a_failed_followup_preserves_last_undo_and_disabled_cloud_never_reappears() {
    let f = Fixture::new();
    let pinyin = "CloudPinyinEnabled=False\n# offline\n";
    f.set(Slot::Pinyin, pinyin);
    let config = Fcitx5PinyinConfig {
        prediction_enabled: true,
        ..Default::default()
    };
    f.load()
        .review(Fcitx5Edit::Pinyin(config))
        .unwrap()
        .commit()
        .unwrap();
    assert!(!f.path(Slot::CloudPinyin).exists());
    let failed = f
        .load()
        .review(Fcitx5Edit::Pinyin(Default::default()))
        .unwrap();
    assert_eq!(
        failed.publish(|_| Err(io::Error::other("injected write failure"))),
        Err(Problem::Write)
    );
    assert_eq!(f.load().history(), Ok(Fcitx5History::Undo));
    f.load().review_undo().unwrap().commit().unwrap();
    assert_eq!(f.raw(Slot::Pinyin), pinyin);
    assert!(!f.path(Slot::CloudPinyin).exists());
    f.load()
        .review(Fcitx5Edit::Ready { prefer_rime: true })
        .unwrap()
        .commit()
        .unwrap();
    assert_eq!(f.raw(Slot::Pinyin), pinyin);
    assert!(!f.path(Slot::CloudPinyin).exists());
}

#[test]
fn first_ordered_group_only_and_default_match_upstream_layout_rules() {
    let f = Fixture::new();
    let raw = concat!(
        "# untouched\n[Groups/0]\nName=A\nDefault Layout=jp\nDefaultIM=mozc\n",
        "[Groups/0/Items/0]\nName=keyboard-jp\nLayout=jp\n",
        "[Groups/0/Items/1]\nName=mozc\nLayout=jp\n",
        "[Groups/1]\nName=中文\nDefault Layout=de\nDefaultIM=rime\nCustom=true\n",
        "[Groups/1/Items/0]\nName=keyboard-de\nLayout=de\n",
        "[Groups/1/Items/1]\nName=rime\n# keep\nLayout=de-nodeadkeys\nAddon=custom\n",
        "[Groups/1/Items/2]\nName=pinyin\nLayout=cn\n",
        "[GroupOrder]\n0=中文\n1=A\n"
    );
    f.set(Slot::Profile, raw);
    let ims = vec!["keyboard-de".into(), "pinyin".into(), "rime".into()];
    let profile = |default: &str| Fcitx5Edit::Profile {
        ims: ims.clone(),
        layout: "de".into(),
        default: Some(default.into()),
    };
    assert_eq!(
        f.load().review(profile("keyboard-de")).err(),
        Some(Problem::InvalidChoice)
    );
    f.load()
        .review(profile("pinyin"))
        .unwrap()
        .commit()
        .unwrap();
    let changed = f.raw(Slot::Profile);
    assert!(changed.starts_with(raw.split("[Groups/1]").next().unwrap()));
    assert!(changed.contains("DefaultIM=pinyin\nCustom=true\n"));
    assert!(
        changed.contains(
            "[Groups/1/Items/2]\nName=rime\n# keep\nLayout=de-nodeadkeys\nAddon=custom\n"
        )
    );
    assert!(changed.contains("[Groups/1/Items/1]\nName=pinyin\nLayout=cn\n"));
    assert!(changed.ends_with("[GroupOrder]\n0=中文\n1=A\n"));
    f.load().review_undo().unwrap().commit().unwrap();
    assert_eq!(f.raw(Slot::Profile), raw);
    f.load()
        .review(Fcitx5Edit::Ready { prefer_rime: false })
        .unwrap()
        .commit()
        .unwrap();
    assert_eq!(f.raw(Slot::Profile), raw);
}

#[test]
fn ambiguous_groups_and_custom_flags_are_not_repaired_by_saving() {
    let f = Fixture::new();
    let raw = "[Groups/0]\nName=First\nDefault Layout=us\n[Groups/0/Items/0]\nName=keyboard-us\n[GroupOrder]\n0=unknown\n";
    f.set(Slot::Profile, raw);
    assert_eq!(
        f.load()
            .review(Fcitx5Edit::Ready { prefer_rime: true })
            .err(),
        Some(Problem::InvalidFormat)
    );
    for flags in [
        "# BEGIN NIRIDESK WAYLAND IME\n--keep\n",
        "# END NIRIDESK WAYLAND IME\n",
        "# BEGIN NIRIDESK WAYLAND IME\n--manual\n# END NIRIDESK WAYLAND IME\n",
        "--wayland-text-input-version=2\n",
    ] {
        f.set(Slot::Chrome, flags);
        assert_eq!(
            f.load().review(Fcitx5Edit::Electron(true)).err(),
            Some(Problem::InvalidFormat)
        );
        assert_eq!(f.raw(Slot::Chrome), flags);
        assert!(!f.path(Slot::Electron).exists());
    }
    assert_eq!(f.raw(Slot::Profile), raw);
}

#[test]
fn panel_is_one_action_and_preserves_nonstandard_hotkeys_theme_font_and_comments() {
    let f = Fixture::new();
    let core = "[Hotkey/TriggerKeys]\n# Personal\n0=Control+semicolon\n1=Super+Tab\nExtra=mine\n[Behavior]\nDefaultPageSize=2\n";
    let ui = "Font = \"Custom Serif 11\"\nTheme=HandMade\n# retain\n[Other]\nTheme=private\n";
    f.set(Slot::Core, core);
    f.set(Slot::ClassicUi, ui);
    let mut config = parse_fcitx5_ui_config(ui);
    config.vertical_candidate_list = true;
    let plan = f
        .load()
        .review(Fcitx5Edit::Panel {
            ui: config,
            page_size: Some(8),
        })
        .unwrap();
    assert_eq!(plan.files().len(), 2);
    plan.commit().unwrap();
    assert_eq!(f.raw(Slot::Core), core.replace("PageSize=2", "PageSize=8"));
    assert_eq!(
        f.raw(Slot::ClassicUi),
        ui.replace("[Other]", "Vertical Candidate List=True\n[Other]")
    );
    f.load().review_undo().unwrap().commit().unwrap();
    assert_eq!(f.raw(Slot::Core), core);
    assert_eq!(f.raw(Slot::ClassicUi), ui);
    let mut behavior = parse_fcitx5_core_config(core);
    behavior.trigger_keys = vec!["Super+space".into()];
    f.load()
        .review(Fcitx5Edit::Core(behavior))
        .unwrap()
        .commit()
        .unwrap();
    let out = f.raw(Slot::Core);
    assert!(
        out.contains("Extra=mine\n")
            && out.contains("# Personal\n")
            && out.contains("DefaultPageSize=2")
    );
}

#[test]
fn local_pinyin_edits_leave_cloud_bytes_and_unrelated_fuzzy_choices_intact() {
    let f = Fixture::new();
    let pinyin = "CloudPinyinEnabled = False\r\nPrediction=False\r\n[Fuzzy]\r\nAN_ANG=True\r\nC_CH=False\r\n";
    let cloud = "Backend = ThirdParty\r\nProxy=private\r\n";
    f.set(Slot::Pinyin, pinyin);
    f.set(Slot::CloudPinyin, cloud);
    let old_cloud = f.load().image(Slot::CloudPinyin).unwrap().clone();
    let edit = Fcitx5PinyinConfig {
        cloud_backend: "ThirdParty".into(),
        prediction_enabled: true,
        fuzzy_pinyin: true,
        emoji_enabled: false,
        ..Default::default()
    };
    let review = f.load().review(Fcitx5Edit::Pinyin(edit.clone())).unwrap();
    assert_eq!(review.cloud_recipient(), Ok(None));
    assert_eq!(review.files().collect::<Vec<_>>(), vec![Slot::Pinyin]);
    review.commit().unwrap();
    assert_eq!(
        f.raw(Slot::Pinyin),
        "CloudPinyinEnabled = False\r\nPrediction=True\r\nSymbolsEnabled=False\r\n[Fuzzy]\r\nAN_ANG=True\r\nC_CH=True\r\n"
    );
    assert!(&old_cloud == f.load().image(Slot::CloudPinyin).unwrap());
    let enable = Fcitx5PinyinConfig {
        cloud_pinyin_enabled: true,
        ..edit
    };
    assert_eq!(
        f.load().review(Fcitx5Edit::Pinyin(enable)).err(),
        Some(Problem::InvalidChoice)
    );
}

#[tokio::test]
async fn cloud_changes_require_consent_and_recheck_the_provider_before_writing() {
    let f = Fixture::new();
    let enable = Fcitx5PinyinConfig {
        cloud_pinyin_enabled: true,
        cloud_backend: "Baidu".into(),
        ..Default::default()
    };
    let review = || f.load().review(Fcitx5Edit::Pinyin(enable.clone())).unwrap();
    assert_eq!(review().cloud_recipient(), Ok(Some("Baidu")));
    assert_eq!(review().apply(None).await, Err(Problem::InvalidChoice));
    assert_eq!(
        review().apply(Some("Google")).await,
        Err(Problem::InvalidChoice)
    );
    assert!(save_fcitx5_pinyin_config_in(&f.root, &f.backups, &enable).is_err());
    assert!(!f.path(Slot::Pinyin).exists() && !f.path(Slot::CloudPinyin).exists());
    let stale = review();
    f.set(Slot::CloudPinyin, "Backend=Google\n");
    assert_eq!(stale.apply(Some("Baidu")).await, Err(Problem::Changed));
    assert!(!f.path(Slot::Pinyin).exists());
    let ready = review();
    assert_eq!(ready.reload_targets(), [Slot::CloudPinyin, Slot::Pinyin]);
    assert_eq!(ready.apply(Some("Baidu")).await, Ok(Fcitx5Reload::Stopped));
    assert_eq!(f.raw(Slot::Pinyin), "CloudPinyinEnabled=True\n");
    assert_eq!(f.raw(Slot::CloudPinyin), "Backend=Baidu\n");
    let off = Fcitx5PinyinConfig {
        cloud_pinyin_enabled: false,
        ..enable
    };
    f.load()
        .review(Fcitx5Edit::Pinyin(off))
        .unwrap()
        .apply(None)
        .await
        .unwrap();
    assert_eq!(
        f.load().review_undo().unwrap().cloud_recipient(),
        Ok(Some("Baidu"))
    );
    assert_eq!(
        f.load().review_undo().unwrap().apply(None).await,
        Err(Problem::InvalidChoice)
    );
    assert_eq!(f.raw(Slot::Pinyin), "CloudPinyinEnabled=False\n");
}
