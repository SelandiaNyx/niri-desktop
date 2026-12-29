//! Synthetic schedule roots. No desktop session, clock service or user files.
//! Retain the former parser boundary tests here alongside transaction checks.

use super::*;
use crate::fs_safe::sockets::SocketWorkspace;
use std::{
    ffi::CString,
    fs,
    os::unix::{
        ffi::OsStrExt,
        fs::{PermissionsExt, symlink},
    },
};

fn fixed() -> DayNightSettings {
    DayNightSettings {
        mode: DayNightMode::FixedClock,
        ..Default::default()
    }
}

#[test]
fn no_mutation_until_save_no_op_keeps_undo_and_first_creation_is_reversible() {
    let root = SocketWorkspace::new().unwrap();
    let path = root.join(File::DayNight.name());
    let other = root.join(File::NightLight.name());
    fs::write(&other, "unrelated").unwrap();
    let before = DayNightDocument::open_in(&root).unwrap();
    let before = before.save(DayNightSettings::default()).unwrap();
    assert!(!path.exists());
    let saved = before.save(fixed()).unwrap();
    assert_ne!(before.revision(), saved.revision());
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let read = DayNightDocument::open_in(&root).unwrap();
    assert_eq!(read.values(), fixed());
    assert_eq!(read.revision(), saved.revision());
    let same = read.save(fixed()).unwrap();
    assert_eq!(same.revision(), read.revision());
    assert_eq!(same.undo_preview(), Some(DayNightSettings::default()));
    assert_eq!(same.undo().unwrap().values(), DayNightSettings::default());
    assert!(!path.exists());
    assert_eq!(fs::read_to_string(&other).unwrap(), "unrelated");
}

#[test]
fn active_edits_retain_inactive_precision_extra_fields_and_history() {
    let root = SocketWorkspace::new().unwrap();
    let path = root.join(File::DayNight.name());
    let raw = "{\r\n  \"kind\": \"fixed_clock\", \"day_start_min\": 4.20e2,\r\n\"night_start_min\": 1140.0,\"latitude_deg\": 31.2345678901, \"extra\": [1e999] }";
    fs::write(&path, raw).unwrap();
    let start = DayNightDocument::open_in(&root).unwrap();
    assert_eq!(start.values().latitude_deg, 31.2345678901);
    let stop = start.save(DayNightSettings::default()).unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        raw.replace("fixed_clock", "off")
    );
    assert_eq!(stop.undo_preview(), Some(start.values()));
    let restored = stop.undo().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    let solar = restored
        .save(DayNightSettings {
            mode: DayNightMode::SolarLatitude,
            ..restored.values()
        })
        .unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        raw.replace("fixed_clock", "solar_latitude")
    );
    let changed = solar
        .save(DayNightSettings {
            night_start_min: 2,
            ..fixed()
        })
        .unwrap();
    assert_eq!(changed.values().day_start_min, 420);
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        raw.replace("1140.0", "2")
    );
}

#[test]
fn replacement_during_review_prevents_save_and_undo_even_if_same_bytes() {
    let root = SocketWorkspace::new().unwrap();
    let path = root.join(File::DayNight.name());
    let original = DayNightDocument::open_in(&root)
        .unwrap()
        .save(fixed())
        .unwrap();
    fs::copy(&path, root.join("other")).unwrap();
    fs::rename(root.join("other"), &path).unwrap();
    for r in [
        original.undo(),
        original.save(fixed()),
        original.save(DayNightSettings::default()),
    ] {
        assert_eq!(r.err().unwrap().kind(), ErrorKind::AlreadyExists);
    }
    let newer = DayNightDocument::open_in(&root).unwrap();
    assert_ne!(original.revision(), newer.revision());
    assert!(newer.undo_preview().is_none());
}

#[test]
fn existing_document_requires_real_kind_and_exact_bounds() {
    let root = SocketWorkspace::new().unwrap();
    let path = root.join(File::DayNight.name());
    for invalid in [
        "{}\n",
        "{}",
        "[]",
        r#"{"kind":"fixed_clock"}"#,
        r#"{"kind":"unknown"}"#,
        r#"{"kind":"solar_latitude"}"#,
        r#"{"kind":"solar_latitude","latitude_deg":"45"}"#,
        r#"{"kind":"off","day_start_min":-1}"#,
    ] {
        fs::write(&path, invalid).unwrap();
        assert!(DayNightDocument::open_in(&root).is_err(), "{invalid}");
        assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
    }
    for value in [
        "-1",
        "0.25",
        "1e500000000000",
        "1e-500",
        "1e+2147483647",
        "1439.00000000000000001",
        "1440",
        "420",
        "\"1\"",
    ] {
        let text =
            format!(r#"{{"kind":"fixed_clock","day_start_min":{value},"night_start_min":420}}"#);
        assert!(decode(&text).is_err(), "{value}");
    }
    for (value, n) in [("0", 0), ("114.00e1", 1140), ("1439", 1439), ("20e-1", 2)] {
        let text =
            format!(r#"{{"kind":"fixed_clock","day_start_min":{value},"night_start_min":420}}"#);
        assert_eq!(decode(&text).unwrap().day_start_min, n);
    }
}

#[test]
fn oversized_invalid_utf8_links_and_fifo_cannot_be_written_through() {
    let root = SocketWorkspace::new().unwrap();
    let path = root.join(File::DayNight.name());
    let exact = format!("{{\"kind\":\"off\"}}{}", " ".repeat(MAX_BYTES - 14));
    fs::write(&path, &exact).unwrap();
    let active = DayNightDocument::open_in(&root).unwrap();
    assert!(active.save(fixed()).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), exact);
    fs::write(&path, [0xff]).unwrap();
    assert!(DayNightDocument::open_in(&root).is_err());
    fs::rename(&path, root.join("other")).unwrap();
    symlink("other", &path).unwrap();
    assert!(DayNightDocument::open_in(&root).is_err());
    fs::remove_file(&path).unwrap();
    symlink(&*root, root.join("link")).unwrap();
    assert!(DayNightDocument::open_in(&root.join("link")).is_err());
    let fifo = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: The live CString holds a NUL-terminated private fixture path.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    assert!(DayNightDocument::open_in(&root).is_err());
}

/// 17 Unicode Bidi / invisible format control characters.
const BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// 18 Unicode whitespace characters (non-ASCII + vertical/form feed).
const UNICODE_WS_CHARS: [char; 18] = [
    '\u{000B}', '\u{000C}', '\u{0085}', '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}',
    '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}',
    '\u{2028}', '\u{3000}',
];

fn read_mode(text: &str) -> Option<DayNightMode> {
    decode(text).ok().map(|s| s.mode)
}
#[test]
fn rejects_bidi_controls_unicode_whitespace_and_ambiguous_records() {
    // 17 Bidi / invisible format chars embedded in `kind` value or key delimiter are rejected.
    for ch in BIDI_CHARS {
        let in_kind = format!("{{\"kind\":\"of{ch}f\"}}");
        assert_eq!(
            read_mode(&in_kind),
            None,
            "accepted bidi U+{:04X}",
            ch as u32
        );
        let in_delim = format!("{{\"kind\"{ch}:\"off\"}}");
        assert_eq!(
            read_mode(&in_delim),
            None,
            "accepted bidi delim U+{:04X}",
            ch as u32
        );
    }

    // All 65 ASCII/C1 control chars (0x00..=0x1F, 0x7F, 0x80..=0x9F) never panic and are rejected
    // inside `kind` value.
    let controls: Vec<char> = (0x00_u32..=0x1F)
        .chain(std::iter::once(0x7F))
        .chain(0x80..=0x9F)
        .filter_map(char::from_u32)
        .collect();
    assert_eq!(controls.len(), 65);
    for ch in controls {
        let payload = format!("{{\"kind\":\"off{ch}\"}}");
        assert_eq!(
            read_mode(&payload),
            None,
            "accepted ctrl U+{:04X}",
            ch as u32
        );
    }

    // 18 Unicode whitespace chars are NOT legal JSON whitespace around `:`.
    for ch in UNICODE_WS_CHARS {
        let payload = format!("{{\"kind\"{ch}:\"off\"}}");
        assert_eq!(read_mode(&payload), None, "accepted ws U+{:04X}", ch as u32);
    }

    // Non-finite numeric literals are rejected.
    for bad in [
        "{\"kind\":\"solar_latitude\",\"latitude_deg\":NaN}",
        "{\"kind\":\"solar_latitude\",\"latitude_deg\":inf}",
        "{\"kind\":\"solar_latitude\",\"latitude_deg\":-inf}",
        "{\"kind\":\"solar_latitude\",\"latitude_deg\":90.5}",
    ] {
        assert_eq!(read_mode(bad), None, "accepted {bad}");
    }

    // Exact MAX_BYTES boundary succeeds. An extra byte is rejected.
    let prefix = "{\"kind\":\"off\",\"pad\":\"";
    let suffix = "\"}";
    let exact = format!(
        "{prefix}{}{suffix}",
        "a".repeat(MAX_BYTES - prefix.len() - suffix.len())
    );
    assert_eq!(exact.len(), MAX_BYTES);
    assert_eq!(read_mode(&exact), Some(DayNightMode::Off));
    let over = format!("{exact} ");
    assert_eq!(over.len(), MAX_BYTES + 1);
    assert_eq!(read_mode(&over), None);

    // Duplicate decoded members are ambiguous even if the last is valid.
    for duplicate in [
        r#"{"kind":"off","kind":"off"}"#,
        r#"{"kind":"off","k\u0069nd":"fixed_clock","day_start_min":1,"night_start_min":21}"#,
        r#"{"kind":"fixed_clock","day_start_min":420,"day_start_min":480,"night_start_min":1140}"#,
        r#"{"kind":"off","future":[{"latitude_deg":5,"latitude_deg":7}]}"#,
    ] {
        assert!(decode(duplicate).is_err());
    }
    // Key-like text inside a quoted string value or nested object must not override top-level keys.
    assert_eq!(
        read_mode(r#"{"kind":"off","pad":"\"kind\":\"fixed_clock\""}"#),
        Some(DayNightMode::Off)
    );
    assert_eq!(
        read_mode(
            r#"{"kind":"off","meta":{"kind":"fixed_clock","day_start_min":420,"night_start_min":1140}}"#
        ),
        Some(DayNightMode::Off)
    );

    // Outer `{` / `}` JSON object framing must be strictly valid.
    for malformed in [
        "\"kind\":\"off\"",
        "garbage \"kind\":\"off\" trailing",
        "leading {\"kind\":\"off\"}",
        "{\"kind\":\"off\"} trailing",
        "{\"kind\":\"off\"",
        "\"kind\":\"off\"}",
        "{\"kind\":\"off\"}{\"kind\":\"off\"}",
        "{\"kind\":\"off\",}",
        "{\"kind\":\"off\",\"pad\":\"}\"} trailing",
    ] {
        assert_eq!(read_mode(malformed), None, "accepted {malformed}");
    }
    // Escaped/quoted brace inside a string value still parses when outer framing is intact.
    assert_eq!(
        read_mode(r#"{"kind":"off","pad":"{}"}"#),
        Some(DayNightMode::Off)
    );
}

#[test]
fn automatic_color_change_requires_the_same_active_plan_and_prior_color() {
    let dir = SocketWorkspace::new().unwrap();
    let root = &*dir;
    let plan = DayNightDocument::open_in(root)
        .unwrap()
        .save(fixed())
        .unwrap();
    let app = super::super::AppearanceDocument::open_in(root).unwrap();
    let dark = serde_json::json!("dark");
    let light = serde_json::json!("light");
    let bad = serde_json::json!("mixed");
    let updated = app
        .compare_scheduled_color(plan.revision(), &dark, &light)
        .unwrap();
    assert_eq!(updated.values().color_mode, "light");
    assert!(
        updated
            .compare_scheduled_color(plan.revision(), &light, &bad)
            .is_err()
    );
    assert!(
        updated
            .compare_scheduled_color(plan.revision(), &bad, &dark)
            .is_err()
    );
    let stopped = plan.save(DayNightSettings::default()).unwrap();
    assert!(
        updated
            .compare_scheduled_color(plan.revision(), &light, &dark)
            .is_err()
    );
    assert!(
        updated
            .compare_scheduled_color(stopped.revision(), &light, &dark)
            .is_err()
    );
    updated.check_current().unwrap();
}
