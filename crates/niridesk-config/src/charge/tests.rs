//! Wire grammar, preset restrictions and restoration of non-preset
//! readings are tested independently from the sysfs fixtures.

use super::*;
use crate::proof::Operation;

#[test]
fn reject_paths_caps_aliases_and_invalid_revisions() {
    for name in [
        "",
        " BAT0",
        "../BAT0",
        "BAT0/../BAT1",
        ".bat",
        "-x",
        "BAT*",
        "BAT%0",
        "BAT0\n",
        "a..b",
        "X\0",
        "BAT0:1",
    ] {
        assert!(Key::new(name).is_none(), "{name:?}");
    }
    for pct in [
        "101", "-1", "+60", "0x80", " 60", "60\n", "60%", "000", "080", "",
    ] {
        assert!(percentage(pct).is_none(), "{pct:?}");
    }
    assert_eq!(percentage("0"), Some(0));
    let req = Request {
        key: Key::new("sbs-battery_2").unwrap(),
        operation: Operation::Save,
        base: "a".repeat(64),
        desired: "b".repeat(64),
        nonce: "c".repeat(64),
    };
    assert_eq!(Request::parse(&req.arguments()), Some(req.clone()));
    for (n, value) in [
        (0, "usb-v1"),
        (1, "remove"),
        (2, "charge.end..."),
        (2, "charge.end.BAT0/*"),
        (3, ""),
        (4, req.base.as_str()),
        (5, "F"),
    ] {
        let mut args = req.arguments();
        args[n] = value.into();
        assert!(Request::parse(&args).is_none());
    }
    let mut extra = req.arguments().to_vec();
    extra.push("60".into());
    assert!(Request::parse(&extra).is_none());
}

#[test]
fn only_presets_can_be_saved_and_the_start_value_is_not_overridden() {
    let key = Key::new("CMB0").unwrap();
    let reading = Reading::from_identity(key.clone(), "e".repeat(64), Some(60), 73).unwrap();
    for n in 0..=255 {
        assert_eq!(
            reading.change(n, Operation::Save).is_some(),
            matches!(n, 80 | 100)
        );
    }
    let next = reading.change(80, Operation::Save).unwrap();
    assert_ne!(next.version(), reading.version());
    assert_eq!(next.change(73, Operation::Undo).unwrap(), reading);
    assert!(next.change(73, Operation::Save).is_none());
    assert!(Reading::from_identity(key.clone(), "a".repeat(64), Some(80), 80).is_none());
    assert!(Reading::from_identity(key, "a".repeat(64), None, 0).is_none());
}
