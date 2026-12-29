//! Protocol-only tests. Strings, paths and wildcard patterns never become
//! an arbitrary sysfs target. No real device access.

use super::*;
use crate::proof::Operation;

#[test]
fn canonical_device_only_and_field_value_domains_cannot_cross() {
    for id in [
        "",
        "usb1",
        "0-1",
        "1-0",
        "1-0:1.0",
        "1-2:1.0",
        " 1-2",
        "+1-2",
        "01-1",
        "1-2..3",
        "1-003",
        "1-2.",
        "1-256",
        "65536-1",
        "1-2/../3",
        "3-4\n",
        "3-1*",
        "3-1;echo",
        "1-1.2.3.4.5.6.7.8",
    ] {
        assert!(Key::new(id, Field::Control).is_none(), "{id}");
    }
    for (field, a, b) in [
        (Field::Control, Value::Auto, Value::On),
        (Field::Wakeup, Value::Disabled, Value::Enabled),
    ] {
        assert_eq!(a.opposite(), b);
        assert_eq!(b.opposite(), a);
        let key = Key::new("2-3.4", field).unwrap();
        assert_eq!(field.parse(a.text()), Some(a));
        assert_eq!(field.parse(b.text()), Some(b));
        for bad in ["", "ON", "auto\n", "enabled ", "-1", "enable", "true"] {
            assert!(field.parse(bad).is_none());
        }
        for value in [Value::On, Value::Auto, Value::Disabled, Value::Enabled] {
            assert_eq!(
                Reading::from_identity(key.clone(), "a".repeat(64), value).is_some(),
                value == a || value == b
            );
        }
    }
}

#[test]
fn request_is_bound_to_one_field_and_one_device_instance() {
    let key = Key::new("1-2", Field::Control).unwrap();
    let old = Reading::from_identity(key.clone(), "a".repeat(64), Value::Auto).unwrap();
    let new = old.opposite();
    assert_ne!(old.version(), new.version());
    for id in ["1-3", "1-2.1"] {
        let other = Key::new(id, Field::Control).unwrap();
        assert_ne!(
            old.version(),
            Reading::from_identity(other, "a".repeat(64), Value::Auto)
                .unwrap()
                .version()
        );
    }
    for operation in [Operation::Save, Operation::Undo] {
        let request = Request {
            key: key.clone(),
            operation,
            base: old.version(),
            desired: new.version(),
            nonce: "c".repeat(64),
        };
        let args = request.arguments();
        assert_eq!(Request::parse(&args), Some(request));
        assert!(Request::parse(&args[..5]).is_none());
        for (at, bad) in [
            (0, "live-v1"),
            (1, "exec"),
            (2, "usb.control.usb1"),
            (2, "usb.power.1-2"),
            (2, "usb.control.1-2/"),
            (3, "1"),
            (4, &args[3]),
            (5, "no"),
        ] {
            let mut altered = args.clone();
            altered[at] = bad.into();
            assert!(Request::parse(&altered).is_none());
        }
    }
}
