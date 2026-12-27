//! Unit tests for `day_night_schedule`: fixed-clock wrap-around, NOAA solar polar safety,
//! strict-absolute XDG path resolution, hardened JSON parsing, and zero-TOCTOU/non-blocking I/O.

use std::env;
use std::ffi::{CString, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::tokens::ColorMode;

use super::persistence::{MAX_SCHEDULE_BYTES, decode_schedule_json, resolve_schedule_path_from};
use super::{
    DayNightSchedule, DayNightScheduleError, PolarState, compute_solar_window, evaluate_schedule,
    format_hhmm, load_day_night_schedule, save_day_night_schedule, utc_minute_and_doy_from_unix,
    validate_schedule,
};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory scoped by PID + monotonic sequence counter.
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "niridesk-schedule-{tag}-{}-{seq}",
            std::process::id(),
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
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

#[test]
fn fixed_clock_handles_normal_and_midnight_wrap_around() {
    let normal = DayNightSchedule::FixedClock {
        day_start_min: 7 * 60,
        night_start_min: 19 * 60,
    };
    let e1 = evaluate_schedule(&normal, 12 * 60, 100);
    assert_eq!(e1.target_mode, Some(ColorMode::Light));
    assert_eq!(e1.next_transition_min, Some(19 * 60));
    assert_eq!(e1.next_transition_mode, Some(ColorMode::Dark));
    assert_eq!(e1.minutes_until_transition, Some(7 * 60));

    let e2 = evaluate_schedule(&normal, 23 * 60, 100);
    assert_eq!(e2.target_mode, Some(ColorMode::Dark));
    assert_eq!(e2.minutes_until_transition, Some(8 * 60));

    // Midnight wrap: Light from 22:00 through 06:00.
    let wrap = DayNightSchedule::FixedClock {
        day_start_min: 22 * 60,
        night_start_min: 6 * 60,
    };
    assert_eq!(
        evaluate_schedule(&wrap, 23 * 60, 1).target_mode,
        Some(ColorMode::Light)
    );
    assert_eq!(
        evaluate_schedule(&wrap, 2 * 60, 1).target_mode,
        Some(ColorMode::Light)
    );
    assert_eq!(
        evaluate_schedule(&wrap, 12 * 60, 1).target_mode,
        Some(ColorMode::Dark)
    );
}

#[test]
fn noaa_solar_handles_equinox_and_polar_extremes_without_nan() {
    // Equinox near equator: ~12h daylight.
    let eq = compute_solar_window(0.0, 80);
    assert_eq!(eq.polar_state, PolarState::Normal);
    let sr = eq.sunrise_min.unwrap();
    let ss = eq.sunset_min.unwrap();
    assert!((340..=380).contains(&sr), "equinox sunrise={sr}");
    assert!((1060..=1100).contains(&ss), "equinox sunset={ss}");

    // High Arctic summer solstice: Polar Day.
    let north_summer = compute_solar_window(78.0, 172);
    assert_eq!(north_summer.polar_state, PolarState::PolarDay);
    let ev_day = evaluate_schedule(
        &DayNightSchedule::SolarLatitude { latitude_deg: 78.0 },
        0,
        172,
    );
    assert_eq!(ev_day.target_mode, Some(ColorMode::Light));
    assert_eq!(ev_day.next_transition_min, None);

    // High Arctic winter solstice: Polar Night.
    let north_winter = compute_solar_window(78.0, 355);
    assert_eq!(north_winter.polar_state, PolarState::PolarNight);
    let ev_night = evaluate_schedule(
        &DayNightSchedule::SolarLatitude { latitude_deg: 78.0 },
        720,
        355,
    );
    assert_eq!(ev_night.target_mode, Some(ColorMode::Dark));
    assert_eq!(ev_night.next_transition_min, None);

    // NaN latitude safely handled.
    let nan_win = compute_solar_window(f64::NAN, 80);
    assert_eq!(nan_win.polar_state, PolarState::Normal);
}

#[test]
fn schedule_persistence_roundtrips_and_degrades_safely_on_corrupt_or_symlink() {
    let dir = TempDir::new("roundtrip");
    let path = dir.path().join("sched.json");
    assert_eq!(load_day_night_schedule(&path), DayNightSchedule::Off);

    let fixed = DayNightSchedule::FixedClock {
        day_start_min: 420,
        night_start_min: 1140,
    };
    save_day_night_schedule(&path, &fixed).unwrap();
    assert_eq!(load_day_night_schedule(&path), fixed);

    let solar = DayNightSchedule::SolarLatitude { latitude_deg: 39.9 };
    save_day_night_schedule(&path, &solar).unwrap();
    match load_day_night_schedule(&path) {
        DayNightSchedule::SolarLatitude { latitude_deg } => {
            assert!((latitude_deg - 39.9).abs() < 1e-3);
        }
        other => panic!("unexpected schedule: {other:?}"),
    }

    // Corrupt JSON degrades to Off.
    fs::write(&path, "{broken json").unwrap();
    assert_eq!(load_day_night_schedule(&path), DayNightSchedule::Off);

    // Symlink rejected.
    let link = dir.path().join("sched-link.json");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    assert_eq!(load_day_night_schedule(&link), DayNightSchedule::Off);
    assert!(matches!(
        save_day_night_schedule(&link, &fixed),
        Err(DayNightScheduleError::SymlinkRejected(_))
    ));

    // Deterministic UTC helper sanity across leap & non-leap boundaries.
    assert_eq!(utc_minute_and_doy_from_unix(1_704_067_200), (0, 1)); // 2024-01-01 00:00 UTC
    assert_eq!(utc_minute_and_doy_from_unix(1_709_164_800), (0, 60)); // 2024-02-29 00:00 UTC
    assert_eq!(utc_minute_and_doy_from_unix(1_709_251_200), (0, 61)); // 2024-03-01 00:00 UTC
    assert_eq!(utc_minute_and_doy_from_unix(1_735_603_200), (0, 366)); // 2024-12-31 00:00 UTC
    assert_eq!(utc_minute_and_doy_from_unix(1_767_139_200), (0, 365)); // 2025-12-31 00:00 UTC
    assert_eq!(format_hhmm(425), "07:05");
}

#[test]
fn resolve_schedule_path_rejects_relative_xdg_and_home_paths() {
    assert_eq!(
        resolve_schedule_path_from(
            Some(OsString::from("relative/state")),
            Some(OsString::from("/home/tester")),
        ),
        Some(PathBuf::from(
            "/home/tester/.local/state/niridesk/day-night-schedule.json"
        ))
    );
    assert_eq!(
        resolve_schedule_path_from(
            Some(OsString::from("relative/state")),
            Some(OsString::from("relative/home")),
        ),
        None
    );
    assert_eq!(
        resolve_schedule_path_from(
            Some(OsString::from("")),
            Some(OsString::from("relative/home")),
        ),
        None
    );
    assert_eq!(resolve_schedule_path_from(None, None), None);
    assert_eq!(
        resolve_schedule_path_from(
            Some(OsString::from("/custom/state")),
            Some(OsString::from("relative/home")),
        ),
        Some(PathBuf::from("/custom/state/niridesk/day-night-schedule.json"))
    );
}

#[test]
fn schedule_persistence_handles_crlf_whitespace_oversized_and_non_regular_inputs() {
    let dir = TempDir::new("hardened");
    let path = dir.path().join("sched.json");

    // Whitespace around ':' plus CRLF and tab delimiters decode cleanly.
    fs::write(
        &path,
        "{\r\n\t\"kind\" : \"fixed_clock\",\r\n\t\"day_start_min\"\t:\t420 ,\r\n\t\"night_start_min\" : 1140\r\n}\r\n",
    )
    .unwrap();
    assert_eq!(
        load_day_night_schedule(&path),
        DayNightSchedule::FixedClock {
            day_start_min: 420,
            night_start_min: 1140,
        }
    );

    fs::write(&path, "{\"kind\"\t:\t\"solar_latitude\" ,\r\n\"latitude_deg\" : 51.5\t}\r\n").unwrap();
    assert_eq!(
        load_day_night_schedule(&path),
        DayNightSchedule::SolarLatitude { latitude_deg: 51.5 }
    );

    // Fractional or out-of-range minutes are rejected rather than rounded.
    for bad in [
        "{\"kind\":\"fixed_clock\",\"day_start_min\":420.5,\"night_start_min\":1140}",
        "{\"kind\":\"fixed_clock\",\"day_start_min\":420,\"night_start_min\":1439.9}",
        "{\"kind\":\"fixed_clock\",\"day_start_min\":-1,\"night_start_min\":1140}",
        "{\"kind\":\"fixed_clock\",\"day_start_min\":420,\"night_start_min\":1440}",
    ] {
        fs::write(&path, bad).unwrap();
        assert_eq!(load_day_night_schedule(&path), DayNightSchedule::Off, "accepted {bad}");
    }

    // Oversized file degrades safely to Off.
    let oversized = format!(
        "{{\"kind\":\"fixed_clock\",\"day_start_min\":420,\"night_start_min\":1140,\"pad\":\"{}\"}}",
        "x".repeat(MAX_SCHEDULE_BYTES + 16)
    );
    fs::write(&path, oversized).unwrap();
    assert_eq!(load_day_night_schedule(&path), DayNightSchedule::Off);

    // Directory (non-regular) degrades safely to Off.
    assert_eq!(load_day_night_schedule(dir.path()), DayNightSchedule::Off);

    // FIFO (non-regular) must not block thanks to O_NONBLOCK and degrades to Off.
    let fifo = dir.path().join("sched.fifo");
    let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
    // SAFETY: `c_fifo` is a valid NUL-terminated path inside our unique test directory.
    let rc = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
    assert_eq!(rc, 0, "mkfifo failed");
    assert_eq!(load_day_night_schedule(&fifo), DayNightSchedule::Off);
}

#[test]
fn validate_schedule_and_format_hhmm_enforce_exact_boundaries() {
    assert_eq!(validate_schedule(&DayNightSchedule::Off), Ok(DayNightSchedule::Off));
    assert_eq!(
        validate_schedule(&DayNightSchedule::FixedClock {
            day_start_min: 0,
            night_start_min: 1439,
        }),
        Ok(DayNightSchedule::FixedClock {
            day_start_min: 0,
            night_start_min: 1439,
        })
    );
    for invalid in [
        DayNightSchedule::FixedClock {
            day_start_min: 420,
            night_start_min: 420,
        },
        DayNightSchedule::FixedClock {
            day_start_min: 1440,
            night_start_min: 0,
        },
        DayNightSchedule::FixedClock {
            day_start_min: 0,
            night_start_min: u16::MAX,
        },
        DayNightSchedule::SolarLatitude {
            latitude_deg: 90.0001,
        },
        DayNightSchedule::SolarLatitude {
            latitude_deg: -90.0001,
        },
        DayNightSchedule::SolarLatitude {
            latitude_deg: f64::NAN,
        },
        DayNightSchedule::SolarLatitude {
            latitude_deg: f64::INFINITY,
        },
        DayNightSchedule::SolarLatitude {
            latitude_deg: f64::NEG_INFINITY,
        },
    ] {
        assert!(
            matches!(validate_schedule(&invalid), Err(DayNightScheduleError::Invalid(_))),
            "expected Invalid for {invalid:?}"
        );
    }

    // Valid ±90.0 latitudes clamp safely to ±89.9.
    assert_eq!(
        validate_schedule(&DayNightSchedule::SolarLatitude { latitude_deg: 90.0 }),
        Ok(DayNightSchedule::SolarLatitude { latitude_deg: 89.9 })
    );
    assert_eq!(
        validate_schedule(&DayNightSchedule::SolarLatitude { latitude_deg: -90.0 }),
        Ok(DayNightSchedule::SolarLatitude { latitude_deg: -89.9 })
    );

    assert_eq!(format_hhmm(0), "00:00");
    assert_eq!(format_hhmm(1439), "23:59");
    assert_eq!(format_hhmm(1440), "00:00");
    assert_eq!(format_hhmm(u16::MAX), "12:15");
}

#[test]
fn solar_window_and_utc_calendar_handle_hemispheres_clamping_and_extremes() {
    // Southern hemisphere polar summer & winter mirror the Arctic.
    let south_summer = compute_solar_window(-78.0, 355);
    assert_eq!(south_summer.polar_state, PolarState::PolarDay);
    let south_winter = compute_solar_window(-78.0, 172);
    assert_eq!(south_winter.polar_state, PolarState::PolarNight);

    // Non-finite latitudes and out-of-range DOYs clamp without panic or NaN.
    for lat in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -180.0, 180.0] {
        for doy in [0_u16, 1, 172, 366, u16::MAX] {
            let win = compute_solar_window(lat, doy);
            assert!(win.solar_noon_min < 1440);
            if let Some(sr) = win.sunrise_min {
                assert!(sr < 1440);
            }
            if let Some(ss) = win.sunset_min {
                assert!(ss < 1440);
            }
        }
    }

    // Full annual sweep across representative latitudes never violates bounds.
    for lat in [-89.9_f64, -66.6, -33.9, 0.0, 35.7, 66.6, 89.9] {
        for doy in (1..=366).step_by(5) {
            let win = compute_solar_window(lat, doy);
            assert!(win.solar_noon_min < 1440);
            assert_eq!(win.sunrise_min.is_some(), win.polar_state == PolarState::Normal);
            assert_eq!(win.sunset_min.is_some(), win.polar_state == PolarState::Normal);
        }
    }

    // Off, equal-minute FixedClock, and wrapped minute_of_day evaluations.
    assert_eq!(evaluate_schedule(&DayNightSchedule::Off, 720, 100).target_mode, None);
    assert_eq!(
        evaluate_schedule(
            &DayNightSchedule::FixedClock {
                day_start_min: 500,
                night_start_min: 500,
            },
            720,
            100
        )
        .target_mode,
        None
    );
    let fixed = DayNightSchedule::FixedClock {
        day_start_min: 420,
        night_start_min: 1140,
    };
    assert_eq!(
        evaluate_schedule(&fixed, 420 + 1440, 1).target_mode,
        Some(ColorMode::Light)
    );
    assert_eq!(
        evaluate_schedule(&fixed, 1140 + 1440, 1).target_mode,
        Some(ColorMode::Dark)
    );

    // UTC epoch, century non-leap (2100), 400-year leap (2000), and u64::MAX without overflow.
    assert_eq!(utc_minute_and_doy_from_unix(0), (0, 1));
    assert_eq!(utc_minute_and_doy_from_unix(86_399), (1439, 1));
    assert_eq!(utc_minute_and_doy_from_unix(86_400), (0, 2));
    assert_eq!(utc_minute_and_doy_from_unix(951_782_400), (0, 60)); // 2000-02-29
    assert_eq!(utc_minute_and_doy_from_unix(978_220_800), (0, 366)); // 2000-12-31
    assert_eq!(utc_minute_and_doy_from_unix(4_107_542_400), (0, 60)); // 2100-03-01 (non-leap)
    let (max_min, max_doy) = utc_minute_and_doy_from_unix(u64::MAX);
    assert!(max_min < 1440 && (1..=366).contains(&max_doy));
}

#[test]
fn decode_schedule_json_rejects_bidi_controls_unicode_ws_and_flags_parser_gaps() {
    // 17 Bidi / invisible format chars embedded in `kind` value or key delimiter are rejected.
    for ch in BIDI_CHARS {
        let in_kind = format!("{{\"kind\":\"of{ch}f\"}}");
        assert_eq!(decode_schedule_json(&in_kind), None, "accepted bidi U+{:04X}", ch as u32);
        let in_delim = format!("{{\"kind\"{ch}:\"off\"}}");
        assert_eq!(decode_schedule_json(&in_delim), None, "accepted bidi delim U+{:04X}", ch as u32);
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
        assert_eq!(decode_schedule_json(&payload), None, "accepted ctrl U+{:04X}", ch as u32);
    }

    // 18 Unicode whitespace chars are NOT legal JSON whitespace around `:`.
    for ch in UNICODE_WS_CHARS {
        let payload = format!("{{\"kind\"{ch}:\"off\"}}");
        assert_eq!(decode_schedule_json(&payload), None, "accepted ws U+{:04X}", ch as u32);
    }

    // Non-finite numeric literals are rejected.
    for bad in [
        "{\"kind\":\"solar_latitude\",\"latitude_deg\":NaN}",
        "{\"kind\":\"solar_latitude\",\"latitude_deg\":inf}",
        "{\"kind\":\"solar_latitude\",\"latitude_deg\":-inf}",
        "{\"kind\":\"solar_latitude\",\"latitude_deg\":90.5}",
    ] {
        assert_eq!(decode_schedule_json(bad), None, "accepted {bad}");
    }

    // Exact MAX_SCHEDULE_BYTES boundary succeeds; +1 byte is rejected.
    let prefix = "{\"kind\":\"off\",\"pad\":\"";
    let suffix = "\"}";
    let exact = format!("{prefix}{}{suffix}", "a".repeat(MAX_SCHEDULE_BYTES - prefix.len() - suffix.len()));
    assert_eq!(exact.len(), MAX_SCHEDULE_BYTES);
    assert_eq!(decode_schedule_json(&exact), Some(DayNightSchedule::Off));
    let over = format!("{exact} ");
    assert_eq!(over.len(), MAX_SCHEDULE_BYTES + 1);
    assert_eq!(decode_schedule_json(&over), None);

    // Duplicate keys follow JSON last-wins semantics.
    let dup_key =
        r#"{"kind":"off","kind":"fixed_clock","day_start_min":420,"night_start_min":1140}"#;
    assert_eq!(
        decode_schedule_json(dup_key),
        Some(DayNightSchedule::FixedClock {
            day_start_min: 420,
            night_start_min: 1140,
        })
    );
    let dup_key_override_off =
        r#"{"kind":"fixed_clock","day_start_min":420,"night_start_min":1140,"kind":"off"}"#;
    assert_eq!(
        decode_schedule_json(dup_key_override_off),
        Some(DayNightSchedule::Off)
    );
    let dup_num =
        r#"{"kind":"fixed_clock","day_start_min":420,"day_start_min":480,"night_start_min":1140}"#;
    assert_eq!(
        decode_schedule_json(dup_num),
        Some(DayNightSchedule::FixedClock {
            day_start_min: 480,
            night_start_min: 1140,
        })
    );
    // Key-like text inside a quoted string value or nested object must not override top-level keys.
    assert_eq!(
        decode_schedule_json(r#"{"kind":"off","pad":"\"kind\":\"fixed_clock\""}"#),
        Some(DayNightSchedule::Off)
    );
    assert_eq!(
        decode_schedule_json(
            r#"{"kind":"off","meta":{"kind":"fixed_clock","day_start_min":420,"night_start_min":1140}}"#
        ),
        Some(DayNightSchedule::Off)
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
        assert_eq!(decode_schedule_json(malformed), None, "accepted {malformed}");
    }
    // Escaped/quoted brace inside a string value still parses when outer framing is intact.
    assert_eq!(
        decode_schedule_json(r#"{"kind":"off","pad":"{}"}"#),
        Some(DayNightSchedule::Off)
    );
}

#[test]
fn save_and_load_enforce_permissions_parent_symlink_and_invalid_utf8_safety() {
    let dir = TempDir::new("perms");
    let nested = dir.path().join("state");
    let path = nested.join("sched.json");

    let sched = DayNightSchedule::FixedClock {
        day_start_min: 480,
        night_start_min: 1200,
    };
    save_day_night_schedule(&path, &sched).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::metadata(&nested).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(
        fs::read_dir(&nested).unwrap().count(),
        1,
        "no leftover temp files should remain after atomic save"
    );

    // Parent directory symlink is rejected before writing.
    let parent_link = dir.path().join("parent-link");
    std::os::unix::fs::symlink(&nested, &parent_link).unwrap();
    assert!(matches!(
        save_day_night_schedule(&parent_link.join("sched.json"), &sched),
        Err(DayNightScheduleError::SymlinkRejected(_))
    ));

    // Saving over an existing directory fails with Io error and leaves no temp files.
    let existing_dir = dir.path().join("as-dir");
    fs::create_dir_all(&existing_dir).unwrap();
    assert!(matches!(
        save_day_night_schedule(&existing_dir, &sched),
        Err(DayNightScheduleError::Io(_))
    ));

    // Invalid UTF-8 bytes in state file degrade cleanly to Off.
    let bad_utf8 = dir.path().join("bad-utf8.json");
    fs::write(&bad_utf8, [0xFF, 0xFE, 0x00, 0x80]).unwrap();
    assert_eq!(load_day_night_schedule(&bad_utf8), DayNightSchedule::Off);
}
