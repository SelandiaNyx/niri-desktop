//! Byte-level tests for the structured settings contract. Transaction
//! tests use a separate synthetic install and offline validation only.

mod transactions;

use super::*;
use Key::*;
use Value::{Choice, Number, On, Unset};

fn propose(
    src: &str,
    group: Group,
    fields: impl IntoIterator<Item = (Key, Value)>,
) -> Result<String, Issue> {
    let changes = fields.into_iter().collect();
    let before = read::values(src, group)?;
    let (out, _) = write::compose(src, group, &before, &changes)?;
    let current = read::values(&out, group)?;
    // Every successful edit must support a byte-exact inverse. A neighbouring
    // manual comment, even with no changed settings, is never our undo.
    let restore = write::inverse(Some(src), &out, group, &current)?;
    for (k, v) in &restore {
        assert_eq!(before.get(k), Some(v));
    }
    assert_eq!(
        write::inverse(Some(src), &format!("{out}\n// Other\n"), group, &current),
        Err(Issue::NoUndo)
    );
    Ok(out)
}

fn sample(key: Key) -> Value {
    match key {
        Column => Number(0.66667),
        Gaps => Number(12.),
        Ring => Number(3.),
        Focus | NumLock | MouseNatural | Tap | DisableWhileTyping | TouchNatural | Shadow => {
            On(true)
        }
        Motion => On(false),
        Slowdown => Number(0.75),
        Key::Keyboard => Value::Keyboard {
            layout: "us".into(),
            variant: "intl".into(),
        },
        Rate => Number(38.),
        Delay => Number(260.),
        MouseCurve => Choice("adaptive".into()),
        MouseSpeed => Number(-0.45),
        TouchSpeed => Number(0.1),
        HideDelay => Number(5000.),
        Warp => Choice("center-xy".into()),
        TapMap => Choice("left-middle-right".into()),
        Zoom => Number(0.73),
        Backdrop => Choice("#1234beff".into()),
        Key::Corners => Value::Corners(6),
        ViewScroll => Number(0.),
        WorkspaceSwitch => Number(77.),
    }
}

#[test]
fn only_requested_keys_cross_the_boundary() {
    for group in [
        Group::Layout,
        Group::Overview,
        Group::Input,
        Group::Gestures,
        Group::Motion,
    ] {
        let src = "// 停用的模板\r\n/- layout { gaps 5; }\r\n// eof";
        let before = read::values(src, group).unwrap();
        assert_eq!(before.len(), group.keys().len());
        for &key in group.keys() {
            let out = propose(src, group, [(key, sample(key))]).unwrap();
            assert!(out.starts_with(src));
            assert!(!out.replace("\r\n", "").contains('\n'));
            let mut expected = before.clone();
            expected.insert(key, sample(key));
            assert_eq!(read::values(&out, group).unwrap(), expected);
        }
        assert_eq!(propose(src, group, before), Err(Issue::NoChange));
    }
    for (group, key) in [
        (Group::Motion, Gaps),
        (Group::Layout, Zoom),
        (Group::Gestures, Delay),
        (Group::Input, ViewScroll),
    ] {
        assert_eq!(
            propose("", group, [(key, sample(key))]),
            Err(Issue::Invalid)
        );
    }
}

#[test]
fn declarations_can_share_lines_with_opaque_and_commented_nodes() {
    let src = "// 中文\r\nlayout {\r\n    focus-ring { active-color \"#abbaef\"; width 2; inactive-color \"#ff0000\"; }\r\n    gaps /* leave */ 8 // spacing\r\n}\r\nspawn-at-startup \"ignored\" \"gaps 8\"";
    let next = propose(
        src,
        Group::Layout,
        [(Gaps, Number(15.)), (Ring, sample(Ring))],
    )
    .unwrap();
    assert_eq!(
        next,
        src.replace("width 2", "width 3").replace("*/ 8", "*/ 15")
    );
    let src = "input { keyboard { xkb { layout r\"us\"; options \"caps:escape\"; }; repeat-delay 300; }; }\n";
    let next = propose(src, Group::Input, [(Key::Keyboard, sample(Key::Keyboard))]).unwrap();
    assert_eq!(next, src.replace("xkb {", "xkb { variant \"intl\";"));
    let src = "input { keyboard { xkb { layout \"gb\"; variant \"\"; }; }; }\n";
    let next = propose(
        src,
        Group::Input,
        [(
            Key::Keyboard,
            Value::Keyboard {
                layout: "jp".into(),
                variant: String::new(),
            },
        )],
    )
    .unwrap();
    assert_eq!(next, src.replace("\"gb\"", "\"jp\""));
}

#[test]
fn changing_corner_and_drag_activation_keeps_nonzero_delay_speed_and_comments() {
    let src = "gestures {\n    hot-corners { off; } // old\n    dnd-edge-view-scroll { delay-ms 72; trigger-width 34.5; max-speed 540; }\n    dnd-edge-workspace-switch { trigger-height 40; }\n}\n";
    let next = propose(
        src,
        Group::Gestures,
        [
            (Key::Corners, Value::Corners(9)),
            (ViewScroll, Number(0.)),
            (WorkspaceSwitch, Number(0.)),
        ],
    )
    .unwrap();
    assert_eq!(
        next,
        src.replace("off;", "top-left; bottom-right; ")
            .replace("34.5", "0")
            .replace("height 40", "height 0")
    );
    for mask in 1..=15 {
        let with = propose(src, Group::Gestures, [(Key::Corners, Value::Corners(mask))]).unwrap();
        let without = propose(&with, Group::Gestures, [(Key::Corners, Value::Corners(0))]).unwrap();
        assert!(without.contains("hot-corners { off;"));
        assert!(without.contains("delay-ms 72; trigger-width 34.5; max-speed 540;"));
    }
}

#[test]
fn duplicate_custom_typed_or_structurally_ambiguous_field_is_not_a_default() {
    for (src, group, key) in [
        ("layout { gaps 2; gaps 3; }", Group::Layout, Gaps),
        ("layout { gaps (bytes)3; }", Group::Layout, Gaps),
        (
            "layout { gaps 3; }\nlayout { gaps 4; }",
            Group::Layout,
            Gaps,
        ),
        (
            "layout { default-column-width { fixed 320; }; }",
            Group::Layout,
            Column,
        ),
        (
            "input { focus-follows-mouse max-scroll-amount=\"34%\"; }",
            Group::Layout,
            Focus,
        ),
        (
            "input { keyboard { xkb { file \"other\"; }; }; }",
            Group::Input,
            Key::Keyboard,
        ),
        ("input { touchpad { tap false; }; }", Group::Input, Tap),
        ("input { warp-mouse-to-focus other=0; }", Group::Input, Warp),
        (
            "gestures { hot-corners { off; bottom-left; }; }",
            Group::Gestures,
            Key::Corners,
        ),
        ("animations { off \"manual\"; }", Group::Motion, Motion),
        (
            "overview { workspace-shadow { on; off; }; }",
            Group::Overview,
            Shadow,
        ),
    ] {
        let before = read::values(src, group).unwrap();
        assert!(!before.contains_key(&key), "{src}");
        assert_eq!(
            propose(src, group, [(key, sample(key))]),
            Err(Issue::Protected)
        );
    }
    let src = "overview { backdrop-color \"navy\"; zoom 0.333; }";
    assert_eq!(
        propose(src, Group::Overview, [(Zoom, Number(0.58))]).unwrap(),
        src.replace("0.333", "0.58")
    );
    assert_eq!(
        read::values("layout {", Group::Layout),
        Err(Issue::Protected)
    );
}

#[test]
fn no_unreviewed_commands_or_format_changes_can_hide_in_an_inverse() {
    let src = "animations { slowdown 1.2; }\nspawn-at-startup \"private\"\n";
    let next = propose(
        src,
        Group::Layout,
        [(Motion, sample(Motion)), (Slowdown, sample(Slowdown))],
    )
    .unwrap();
    assert_eq!(
        write::inverse(
            Some(src),
            &next,
            Group::Motion,
            &read::values(&next, Group::Motion).unwrap()
        ),
        Err(Issue::NoUndo)
    );
    for extra in [
        src.replace("private", "other"),
        src.replace("1.2;", "1.2; "),
    ] {
        assert_eq!(
            write::inverse(
                Some(&extra),
                &next,
                Group::Layout,
                &read::values(&next, Group::Layout).unwrap()
            ),
            Err(Issue::NoUndo)
        );
    }
}

#[test]
fn color_enum_keyboard_and_number_inputs_are_finite_and_closed() {
    for text in [
        "#ff11aa\n",
        "12aabc",
        "#abacad\u{202e}",
        "0x123456",
        "#12345G",
        "#000000\"; spawn-at-startup \"ignored",
    ] {
        assert_eq!(
            propose("", Group::Overview, [(Backdrop, Choice(text.into()))]),
            Err(Issue::Invalid)
        );
    }
    for text in ["#ff11aa", "#00CcAaFF"] {
        let out = propose("", Group::Overview, [(Backdrop, Choice(text.into()))]).unwrap();
        assert!(out.contains(text));
        let removed = propose(&out, Group::Overview, [(Backdrop, Unset)]).unwrap();
        assert!(!removed.contains("backdrop-color"));
    }
    for (key, value) in [
        (
            Key::Keyboard,
            Value::Keyboard {
                layout: "us\";".into(),
                variant: String::new(),
            },
        ),
        (
            Key::Keyboard,
            Value::Keyboard {
                layout: "jp".into(),
                variant: "other".into(),
            },
        ),
        (Warp, Choice("center".into())),
        (TapMap, Choice("other".into())),
        (MouseCurve, Choice("".into())),
        (Rate, Number(30.5)),
        (MouseSpeed, Number(f64::NAN)),
        (TouchSpeed, Number(f64::INFINITY)),
        (Delay, Number(-1.)),
        (HideDelay, Number(3999.)),
    ] {
        assert_eq!(
            propose("", Group::Input, [(key, value)]),
            Err(Issue::Invalid)
        );
    }
    for invalid in [f64::NAN, f64::INFINITY, -0.01, 0.5, 501.] {
        assert_eq!(
            propose("", Group::Gestures, [(ViewScroll, Number(invalid))]),
            Err(Issue::Invalid)
        );
    }
}
