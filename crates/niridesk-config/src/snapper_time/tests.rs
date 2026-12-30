//! Exhaustive local-time choices and malformed drop-ins. No manager or clock.
use super::*;
use crate::SystemTarget::SnapperTimeline as Target;

#[test]
fn snapper_time_is_closed_over_the_four_supported_modes() {
    let assert_roundtrip = |schedule: Schedule| {
        let body = schedule.render().unwrap();
        assert_eq!(inspect(Some(&body)), Some(schedule));
        assert!(body.len() <= Target.limit());
        if schedule != Schedule::Default {
            Target.validate(None, Some(&body)).unwrap();
            Target.validate(Some(&body), None).unwrap();
            Target.validate(Some(&body), Some(INHERIT)).unwrap();
            Target.validate(Some(INHERIT), Some(&body)).unwrap();
            assert_eq!(
                body.lines()
                    .filter(|l| l.starts_with("OnCalendar="))
                    .count(),
                2
            );
        } else {
            assert!(!body.contains("OnCalendar"));
            assert!(Target.validate(None, Some(&body)).is_err());
        }
    };
    assert_roundtrip(Schedule::Default);
    for minute in 0..60 {
        assert_roundtrip(Schedule::Hourly { minute });
        for hour in 0..24 {
            assert_roundtrip(Schedule::Daily { hour, minute });
            for weekday in Weekday::ALL {
                assert_roundtrip(Schedule::Weekly {
                    weekday,
                    hour,
                    minute,
                });
            }
        }
    }
    assert!(Schedule::Hourly { minute: 60 }.render().is_none());
    assert!(
        Schedule::Daily {
            hour: 24,
            minute: 0
        }
        .render()
        .is_none()
    );
    assert!(
        Schedule::Weekly {
            weekday: Weekday::Monday,
            hour: 3,
            minute: 60
        }
        .render()
        .is_none()
    );
}

#[test]
fn reject_noncanonical_foreign_or_composite_fragments_in_both_directions() {
    let sample = Schedule::Weekly {
        weekday: Weekday::Sunday,
        hour: 3,
        minute: 7,
    }
    .render()
    .unwrap();
    assert!(sample.ends_with("OnCalendar=Sun *-*-* 03:07:00\n"));
    for invalid in [
        String::new(),
        sample.replace(HEADER, ""),
        sample.replace(RESET, "[Timer]\nOnCalendar="),
        sample.replace("Sun", "Sat,Sun"),
        sample.replace("Sun", "sun"),
        sample.replace("03:07", "24:07"),
        sample.replace("03:07", "03:60"),
        sample.replace("03:07", "3:7"),
        sample.replace("03:07:00", "03:07:10"),
        sample.replace("03:07:00", "03:07:00 UTC"),
        sample.clone() + "# custom\n",
        sample.clone() + "Unit=snapper-cleanup.service\n",
        sample.clone() + "[Service]\nExecStart=/usr/bin/true\n",
        sample.clone() + "OnBootSec=1\n",
        sample.clone() + "OnCalendar=yearly\n",
        sample.replace('\n', "\r\n"),
        INHERIT.to_owned() + "OnCalendar=daily\n",
    ] {
        assert!(inspect(Some(&invalid)).is_none());
        assert!(Target.validate(Some(&invalid), Some(&sample)).is_err());
        assert!(Target.validate(Some(&sample), Some(&invalid)).is_err());
        assert!(Target.validate(Some(&invalid), None).is_err());
    }
}
