//! Unit tests for `day_night_schedule`: fixed-clock wrap-around, NOAA solar polar safety,
//! strict-absolute XDG path resolution, hardened JSON parsing, and zero-TOCTOU/non-blocking I/O.

use std::env;
use std::ffi::{CString, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::tokens::ColorMode;

use super::persistence::{MAX_SCHEDULE_BYTES, resolve_schedule_path_from};
use super::{
    DayNightSchedule, DayNightScheduleError, PolarState, compute_solar_window, evaluate_schedule,
    format_hhmm, load_day_night_schedule, save_day_night_schedule, utc_minute_and_doy_from_unix,
};

fn unique_test_dir(tag: &str) -> PathBuf {
    env::temp_dir().join(format!(
        "niridesk-schedule-{tag}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}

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
    let dir = unique_test_dir("roundtrip");
    let path = dir.join("sched.json");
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
    let link = dir.join("sched-link.json");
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

    let _ = fs::remove_dir_all(&dir);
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
    let dir = unique_test_dir("hardened");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sched.json");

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
    assert_eq!(load_day_night_schedule(&dir), DayNightSchedule::Off);

    // FIFO (non-regular) must not block thanks to O_NONBLOCK and degrades to Off.
    let fifo = dir.join("sched.fifo");
    let c_fifo = CString::new(fifo.as_os_str().as_bytes()).unwrap();
    // SAFETY: `c_fifo` is a valid NUL-terminated path inside our unique test directory.
    let rc = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
    assert_eq!(rc, 0, "mkfifo failed");
    assert_eq!(load_day_night_schedule(&fifo), DayNightSchedule::Off);

    let _ = fs::remove_dir_all(&dir);
}
