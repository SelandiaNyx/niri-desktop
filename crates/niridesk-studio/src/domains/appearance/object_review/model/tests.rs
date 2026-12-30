//! Pure previews on private JSON fixtures and synthetic typed session
//! receipts. No GIO calls and no desktop settings or data access.

use super::*;
use niridesk_sys::fs_safe::sockets::SocketWorkspace;
use std::fs;

#[test]
fn destination_matrix_is_explicit_and_limited_to_supported_objects() {
    use DesktopFile::*;
    use Target::*;
    assert_eq!(
        Target::options(Key::Font),
        &[Local, File(Gtk4), File(Gtk3), Session]
    );
    assert_eq!(Target::options(Key::Icons), Target::options(Key::Font));
    assert_eq!(
        Target::options(Key::Cursor),
        &[File(Niri), File(Gtk4), File(Gtk3), Session]
    );
    assert_eq!(
        Target::options(Key::Animations),
        Target::options(Key::Cursor)
    );
    assert_eq!(Target::options(Key::Size), Target::options(Key::Cursor));
    for key in [Key::Mono, Key::TextScale, Key::Reduced] {
        assert_eq!(Target::options(key), &[Local, Session]);
    }
    assert_eq!(Target::options(Key::Contrast), &[Session]);
}

#[test]
fn local_preview_does_not_write_and_limits_undo_to_the_same_asset() {
    let root = SocketWorkspace::new().unwrap();
    let path = root.join("appearance.json");
    let src = r#"{"font":"Local Font", "font_size":11.0, "future":"kept", "opacity":0.88}"#;
    fs::write(&path, src).unwrap();
    let doc = Arc::new(AppearanceDocument::open_in(&root).unwrap());
    let draft = Draft {
        key: Key::Font,
        value: Some(Value::Name("Family Sans 15".into())),
    };
    let plan = local::inspect(doc.clone(), draft.clone(), Mode::Save, UiLocale::EnUs).unwrap();
    assert!(plan.text.contains("Local Font 11") && plan.text.contains("Family Sans 15"));
    assert_eq!(fs::read_to_string(&path).unwrap(), src);
    let Some(Task::Local {
        change: Some(asset),
        ..
    }) = plan.task
    else {
        panic!()
    };
    let mut updated = doc.values().clone();
    asset.project(&mut updated);
    let saved = Arc::new(doc.save_projection(doc.values(), &updated).unwrap());
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains(r#""future":"kept", "opacity":0.88"#)
    );
    let icons = Draft {
        key: Key::Icons,
        value: None,
    };
    assert!(matches!(
        local::inspect(saved.clone(), icons, Mode::Undo, UiLocale::ZhCn),
        Err(Problem::NoHistory)
    ));
    assert!(matches!(
        local::inspect(doc, draft.clone(), Mode::Save, UiLocale::ZhCn),
        Err(Problem::Stale)
    ));
    let undo = local::inspect(saved, draft, Mode::Undo, UiLocale::EnUs).unwrap();
    let Some(Task::Local { doc, change: None }) = undo.task else {
        panic!()
    };
    doc.undo().unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), src);
}

#[test]
fn contrast_never_changes_opacity_and_reduced_motion_is_independent_of_scale() {
    let dir = SocketWorkspace::new().unwrap();
    let doc = Arc::new(AppearanceDocument::open_in(&dir).unwrap());
    let high = Draft {
        key: Key::Contrast,
        value: Some(Value::Flag(true)),
    };
    assert!(matches!(
        local::inspect(doc.clone(), high, Mode::Save, UiLocale::EnUs),
        Err(Problem::Unavailable)
    ));
    for (key, value) in [
        (Key::Reduced, Value::Name("reduce".into())),
        (Key::TextScale, Value::Scale(1.25_f64.to_bits())),
    ] {
        let plan = local::inspect(
            doc.clone(),
            Draft {
                key,
                value: Some(value),
            },
            Mode::Save,
            UiLocale::EnUs,
        )
        .unwrap();
        let Some(Task::Local {
            change: Some(asset),
            ..
        }) = plan.task
        else {
            panic!()
        };
        let mut next = doc.values().clone();
        asset.project(&mut next);
        let mut expected = doc.values().clone();
        if key == Key::Reduced {
            expected.reduced_motion = true;
        } else {
            expected.font_scale = 1.25;
        }
        assert_eq!(next, expected);
    }
    assert!(!dir.join("appearance.json").exists());
}

#[test]
fn explicit_default_reset_lock_and_undo_remain_distinguishable() {
    let key = Key::Size;
    let before = State::fixture(key, Value::Size(24));
    let draft = Draft {
        key,
        value: Some(Value::Size(24)),
    };
    let save = session_plan(
        before.clone(),
        draft.clone(),
        Mode::Save,
        None,
        UiLocale::EnUs,
    )
    .unwrap();
    assert!(
        save.text.contains("Inherited") && save.text.contains("Explicit") && save.task.is_some()
    );
    let after = before.expected(draft.value.clone());
    let reset = session_plan(
        after.clone(),
        draft.clone(),
        Mode::Reset,
        None,
        UiLocale::EnUs,
    )
    .unwrap();
    assert!(matches!(reset.task, Some(Task::Session { next: None, .. })));
    let receipt = Receipt {
        before,
        after: after.clone(),
    };
    let undo = session_plan(
        after.clone(),
        draft.clone(),
        Mode::Undo,
        Some(receipt.clone()),
        UiLocale::ZhCn,
    )
    .unwrap();
    assert!(matches!(undo.task, Some(Task::Session { next: None, .. })));
    let mut locked = after.clone();
    locked.writable = false;
    let review = session_plan(locked, draft.clone(), Mode::Reset, None, UiLocale::EnUs).unwrap();
    assert!(review.text.contains("locked") && review.task.is_none());
    let changed = after.expected(Some(Value::Size(32)));
    assert!(matches!(
        session_plan(changed, draft, Mode::Undo, Some(receipt), UiLocale::ZhCn),
        Err(Problem::Session(Issue::Changed))
    ));
}
