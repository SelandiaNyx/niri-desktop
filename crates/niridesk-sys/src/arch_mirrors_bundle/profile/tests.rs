//! Profiles round-trip without local files, desktop libraries or hardware.
//! Test the exact payload used by export, import and recovery authorization.

use super::{Fields, PortableScope::*};
use crate::{DesktopSettingsKdl, InputSettingsKdl};
use serde_json::json;

#[test]
fn bundle_json_roundtrip_ignores_extra_fields_and_never_migrates_device_authority() {
    for (scope, source) in [
        (
            Appearance,
            r#"{"preset":"sora","opacity":0.8,"color_mode":"light","font":"sensitive","audio_overamp":true}"#,
        ),
        (
            NightLight,
            r#"{"kelvin":3500,"enabled":true,"schedule":true,"start_hour":19,"end_hour":5,"room":"sensitive"}"#,
        ),
        (
            Performance,
            r#"{"mode":"gaming","work_mode":"eco","auto_dynamic":true,"custom_game_app_ids":["sensitive"]}"#,
        ),
        (
            Idle,
            r#"{"lock_minutes":0,"screen_minutes":30,"suspend_minutes":0,"cmd":"sensitive"}"#,
        ),
        (
            Language,
            r#"{"ui_language":"en_US","session_locale":"sensitive"}"#,
        ),
        (
            DayNight,
            r#"{"kind":"fixed_clock","day_start_min":480,"night_start_min":1260,"latitude_deg":33.347,"name":"sensitive"}"#,
        ),
        (
            DayNight,
            r#"{"kind":"off","latitude_deg":33.347,"night_start_min":1245}"#,
        ),
    ] {
        let fields = scope.projection(source).unwrap();
        assert!(!fields.is_empty());
        let raw = serde_json::to_string(&fields).unwrap();
        assert_eq!(scope.decode(raw.as_bytes()).unwrap(), fields);
        for bad in [
            "sensitive",
            "audio_overamp",
            "auto_dynamic",
            "latitude",
            "33.347",
            "lock_minutes",
        ] {
            assert!(!raw.contains(bad), "{scope:?} leaked {bad}");
        }
        let out = scope.patch(None, &fields).unwrap();
        assert_eq!(scope.projection(&out).unwrap(), fields);
        assert_eq!(scope.patch(Some(source), &fields).unwrap(), source);
    }
    assert!(
        DayNight
            .projection(r#"{"kind":"solar_latitude","latitude_deg":40}"#)
            .is_err()
    );
    assert!(
        DayNight
            .projection(r#"{"kind":"fixed_clock","day_start_min":1440,"night_start_min":2}"#)
            .is_err()
    );
    assert!(
        DayNight
            .projection(r#"{"kind":"fixed_clock","day_start_min":10,"night_start_min":10}"#)
            .is_err()
    );
    let old = r#"{"kind":"off","latitude_deg":42.330000,"extension":1e20}"#;
    let fields = DayNight
        .projection(r#"{"kind":"fixed_clock","day_start_min":0,"night_start_min":1439}"#)
        .unwrap();
    let output = DayNight.patch(Some(old), &fields).unwrap();
    assert!(output.contains(r#""latitude_deg":42.330000,"extension":1e20"#));
}

#[test]
fn bundle_v2_cannot_install_noncanonical_or_injected_profiles() {
    for (scope, raw) in [
        (Performance, r#"{"mode":"balanced","mode":"eco"}"#),
        (Performance, r#"{"auto_dynamic":true}"#),
        (Performance, r#"{"mode":"gaming\n$PATH"}"#),
        (NightLight, r#"{"kelvin":7000}"#),
        (Language, r#"{"ui_language":"zh_CN@private"}"#),
        (Idle, r#"{"lock_minutes":0}"#),
        (Appearance, r#"{"preset":"file:///secret"}"#),
        (Appearance, r#"{"opacity":0.2}"#),
        (DayNight, r#"{"kind":"off","latitude_deg":50}"#),
        (
            DisplayColors,
            r##"{"layout/shadow/color":"#000000;\nspawn-at-startup"}"##,
        ),
        (Input, r#"{"output/HDMI/mode":"auto"}"#),
        (
            Desktop,
            r#"{"managed.startup_commands":[["sh","-c","hidden"]]}"#,
        ),
        (Terminal, r##"{"shell.program":"#000000"}"##),
    ] {
        assert!(scope.decode(raw.as_bytes()).is_err(), "{scope:?}");
    }
    assert!(
        Performance
            .projection(r#"{"mode":"eco","\u006dode":"gaming"}"#)
            .is_err()
    );
    assert!(
        Appearance
            .projection(r#"{"preset":"sora","custom":{"id":1,"id":2}}"#)
            .is_err()
    );
}

#[test]
fn bundle_kdl_scalar_edits_preserve_untouched_text_without_serialising_commands_or_outputs() {
    for (kind, text, from, to) in [
        (Layout, "layout { gaps 16; }\n", "16", "12"),
        (
            Animation,
            "animations { window-open { duration-ms 120; }; }\n",
            "120",
            "144",
        ),
        (
            Input,
            "input { keyboard { repeat-rate 40; }; }\n",
            "40",
            "30",
        ),
        (Desktop, "layout { focus-ring { width 2; }; }\n", "2", "4"),
        (
            DisplayColors,
            "layout { focus-ring { active-gradient from=\"#123456\" to=\"#808080\" angle=90; }; }\n",
            "#123456",
            "#ABCDEF",
        ),
    ] {
        let annotation = "// local-sensitive\noutput \"sensitive\" { scale 1; }\nspawn-at-startup \"sensitive\" \"--token\"\n";
        let text = format!("{text}{annotation}");
        let fields = kind.projection(&text).unwrap();
        let raw = serde_json::to_string(&fields).unwrap();
        assert!(!fields.is_empty() && !raw.contains("sensitive") && !raw.contains("token"));
        let next = kind.decode(raw.replace(from, to).as_bytes()).unwrap();
        let after = kind.patch(Some(&text), &next).unwrap();
        assert_eq!(after, text.replacen(from, to, 1));
        assert!(kind.patch(Some(annotation), &next).is_err());
    }
    assert!(Layout.projection("layout { gaps 11; gaps 12; }\n").is_err());
    assert!(Layout.projection(&"{".repeat(4096)).is_err());
}

#[test]
fn bundle_managed_layout_roundtrip_preserves_target_commands_and_keyboard() {
    let desktop = DesktopSettingsKdl {
        startup_commands: vec![vec!["sensitive".to_string()]],
        ..Default::default()
    };
    let source = desktop.render_kdl().unwrap();
    let mut profile = Desktop.projection(&source).unwrap();
    assert!(profile.contains_key("managed.gaps"));
    assert!(
        !serde_json::to_string(&profile)
            .unwrap()
            .contains("sensitive")
    );
    profile.insert("managed.gaps".into(), json!(42));
    let new = Desktop.patch(Some(&source), &profile).unwrap();
    assert_eq!(
        DesktopSettingsKdl::parse_kdl(&new).startup_commands,
        desktop.startup_commands
    );
    let input = InputSettingsKdl {
        xkb_layout: "us,gb".into(),
        ..Default::default()
    };
    let raw = input.render_kdl().unwrap();
    let mut profile = Input.projection(&raw).unwrap();
    assert!(!serde_json::to_string(&profile).unwrap().contains("us,gb"));
    profile.insert("managed.repeat_rate".into(), json!(33));
    let next = Input.patch(Some(&raw), &profile).unwrap();
    assert_eq!(
        InputSettingsKdl::parse_kdl(&next).xkb_layout,
        input.xkb_layout
    );
}

#[test]
fn bundle_alacritty_keeps_local_commands_and_comments_and_rejects_ambiguous_syntax() {
    let local =
        "[terminal.shell]\nprogram='/my/secret'\n[colors.normal]\nred = \"#a9a9a9\" # local\n";
    let fields = Fields::from([("normal.red".into(), json!("#F01234"))]);
    for scope in [Terminal, ThemeTerminal] {
        let text = scope.patch(Some(local), &fields).unwrap();
        assert_eq!(text, local.replace("#a9a9a9", "#F01234"));
        assert_eq!(scope.projection(&text).unwrap(), fields);
        assert!(
            scope
                .patch(
                    Some("cmd='''\n[colors.normal]\nred = \"#111111\"\n'''\n"),
                    &fields
                )
                .is_err()
        );
        assert!(
            scope
                .patch(Some("[colors.normal]\nblue = '#eeeeee'\n"), &fields)
                .is_err()
        );
    }
}
