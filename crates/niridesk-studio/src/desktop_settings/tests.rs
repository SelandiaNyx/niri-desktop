//! Typed wire and receipt checks. No backend or user files.

use super::*;

#[test]
fn custom_backends_and_profiles_are_rejected_before_gio_starts() {
    assert_eq!(check_backend(|_| None), Ok(()));
    let with = |name, value: &str| check_backend(|key| (key == name).then(|| value.into()));
    assert_eq!(with("GSETTINGS_BACKEND", "dconf"), Ok(()));
    assert_eq!(with("GSETTINGS_BACKEND", "memory"), Err(Issue::Backend));
    for name in [
        "DCONF_PROFILE",
        "GSETTINGS_SCHEMA_DIR",
        "GIO_EXTRA_MODULES",
        "GIO_MODULE_DIR",
    ] {
        assert_eq!(with(name, "custom"), Err(Issue::Backend));
        assert_eq!(with(name, ""), Err(Issue::Backend));
    }
}

#[test]
fn stale_desktop_preference_receipts_never_reset_a_new_value() {
    let before = State {
        key: Key::Size,
        current: Value::Size(24),
        user: None,
        default: Value::Size(24),
        writable: true,
        bus: "mock".into(),
    };
    let after = before.expected(Some(Value::Size(24)));
    assert_ne!(after, before);
    let receipt = Receipt {
        before: before.clone(),
        after: after.clone(),
    };
    assert_eq!(receipt.inverse(&after), Ok(None));
    assert_eq!(receipt.inverse(&before), Err(Issue::Changed));
    let reset = Receipt {
        before: after.clone(),
        after: before.clone(),
    };
    assert_eq!(reset.inverse(&before), Ok(Some(Value::Size(24))));
    let mut changed = after.clone();
    changed.default = Value::Size(28);
    assert_eq!(receipt.inverse(&changed), Err(Issue::Changed));
    let serialized = serde_json::to_vec(&Request::Change {
        prior: before,
        next: None,
    })
    .unwrap();
    assert!(serde_json::from_slice::<Request>(&serialized).is_ok());
    for payload in [
        r#"{"Inspect":"Other"}"#,
        r#"{"Change":{"next":null}}"#,
        r#"{"Inspect":"Cursor","schema":"custom"}"#,
        r#"{"Inspect":"font-name"}"#,
    ] {
        assert!(serde_json::from_str::<Request>(payload).is_err());
    }
    assert!(!Key::Font.accepts(&Value::Name("Sans 12\nfoo".into())));
    assert!(!Key::Cursor.accepts(&Value::Name("../../usr".into())));
    assert!(!Key::Reduced.accepts(&Value::Name("unknown".into())));
}
