//! Pure local window and calendar checks. Workers test storage separately.

use crate::tokens::ColorMode;

use super::{
    DayNightSchedule, DayNightScheduleError, PolarState, compute_solar_window, evaluate_schedule,
    format_hhmm, utc_minute_and_doy_from_unix, validate_schedule,
};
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
fn validate_schedule_and_format_hhmm_enforce_exact_boundaries() {
    assert_eq!(
        validate_schedule(&DayNightSchedule::Off),
        Ok(DayNightSchedule::Off)
    );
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
            matches!(
                validate_schedule(&invalid),
                Err(DayNightScheduleError::Invalid(_))
            ),
            "expected Invalid for {invalid:?}"
        );
    }

    // Valid ±90.0 latitudes clamp safely to ±89.9.
    assert_eq!(
        validate_schedule(&DayNightSchedule::SolarLatitude { latitude_deg: 90.0 }),
        Ok(DayNightSchedule::SolarLatitude { latitude_deg: 89.9 })
    );
    assert_eq!(
        validate_schedule(&DayNightSchedule::SolarLatitude {
            latitude_deg: -90.0
        }),
        Ok(DayNightSchedule::SolarLatitude {
            latitude_deg: -89.9
        })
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
            assert_eq!(
                win.sunrise_min.is_some(),
                win.polar_state == PolarState::Normal
            );
            assert_eq!(
                win.sunset_min.is_some(),
                win.polar_state == PolarState::Normal
            );
        }
    }

    // Off, equal-minute FixedClock, and wrapped minute_of_day evaluations.
    assert_eq!(
        evaluate_schedule(&DayNightSchedule::Off, 720, 100).target_mode,
        None
    );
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
