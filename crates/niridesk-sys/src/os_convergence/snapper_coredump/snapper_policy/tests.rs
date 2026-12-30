//! Native reply shapes, limits and timer units. Synthetic messages only.
//! No dependency on a live D-Bus, installed binaries, or Btrfs volume.
use super::*;
use Field::*;

fn sample(name: &str, path: &str) -> (String, String, BTreeMap<String, String>) {
    let mut raw = BTreeMap::from([
        ("SUBVOLUME".into(), path.to_owned()),
        ("FSTYPE".into(), "btrfs".into()),
        ("ALLOW_USERS".into(), "do-not-copy".into()),
        ("CUSTOM_OPTION".into(), "preserve".into()),
    ]);
    for field in Field::ALL {
        let value = match field.kind() {
            Kind::Switch => "yes",
            Kind::Seconds => "3600",
            Kind::Count => "2-10",
        };
        raw.insert(field.key().into(), value.into());
    }
    (name.to_owned(), path.to_owned(), raw)
}

pub(super) fn fixture(name: &str, volume: &str) -> State {
    let config = SnapperConfig {
        name: name.to_owned(),
        subvolume: volume.to_owned(),
    };
    read::select(&config, vec![sample(name, volume)]).unwrap()
}

#[test]
fn native_list_reply_selects_only_the_exact_configuration_and_volume() {
    let config = SnapperConfig {
        name: "work".into(),
        subvolume: "/盘\\one".into(),
    };
    let selected = sample("work", r"/\xe7\x9b\x98\\one");
    let rows = vec![sample("root", "/"), selected.clone()];
    let wire = zbus::Message::method_call("/org/opensuse/Snapper", "ListConfigs")
        .build(&(rows,))
        .unwrap();
    assert_eq!(wire.body().signature().to_string(), "a(ssa{ss})");
    let input: read::ConfigList = wire.body().deserialize().unwrap();
    let result = read::select(&config, input).unwrap();
    assert_eq!(result.values.len(), 15);
    assert_eq!(result.values[&Hourly], "2-10");
    assert_eq!(result.values[&EmptyAge], "3600");
    let mut bad = selected.clone();
    bad.2.insert("SUBVOLUME".into(), "/other".into());
    for rows in [
        vec![],
        vec![sample("work", "/other")],
        vec![bad],
        vec![selected.clone(), selected],
    ] {
        assert!(matches!(read::select(&config, rows), Err(Issue::Changed)));
    }
}

#[test]
fn absent_and_extended_settings_are_not_normalized_or_added() {
    let mut row = sample("one", "/");
    row.2.remove(Quarterly.key());
    row.2.insert(NumberAge.key().into(), "60min".into());
    let config = SnapperConfig {
        name: "one".into(),
        subvolume: "/".into(),
    };
    let first = read::select(&config, vec![row.clone()]).unwrap();
    assert!(!first.values.contains_key(&Quarterly));
    assert!(!first.values.contains_key(&NumberAge));
    row.2.insert("CUSTOM_OPTION".into(), "else".into());
    assert_ne!(
        first.version().unwrap(),
        read::select(&config, vec![row.clone()])
            .unwrap()
            .version()
            .unwrap()
    );
    row.2.insert("FSTYPE".into(), "ext4".into());
    assert!(matches!(
        read::select(&config, vec![row]),
        Err(Issue::Unsupported)
    ));
}

#[test]
fn bounded_native_range_preserves_minima_and_forbids_argument_injection() {
    for valid in ["0", "100", "0-5", "5-5", "123-456"] {
        assert!(Regular.accepts(valid));
    }
    for invalid in [
        "",
        " 1",
        "1\n",
        "0=12",
        "1-0",
        "-1",
        "+3",
        "00",
        "1--4",
        "3-",
        "4294967296",
        "2,3",
        "--cleanup",
        "1 TIMELINE_CREATE=no",
    ] {
        assert!(!Regular.accepts(invalid));
        assert!(!Automatic.accepts(invalid));
    }
    assert!(!TimelineAge.accepts("1-2"));
    assert!(TimelineAge.accepts("0"));
    assert!(Automatic.accepts("yes") && Automatic.accepts("no"));
    assert!(!PruneEmpty.accepts("true"));
    assert!(
        Field::ALL
            .iter()
            .filter(|f| f.kind() == Kind::Count)
            .count()
            == 8
    );
}

#[test]
fn system_calendar_is_independent_of_retention_buckets() {
    let hourly = ("OnCalendar".to_owned(), "*-*-* *:00:00".to_owned(), 0);
    let custom = ("OnCalendar".to_owned(), "Tue *-*-* 01:23:00".to_owned(), 0);
    let boot = ("OnBootUSec".to_owned(), 600_000_000, 0);
    let active = ("OnUnitActiveUSec".to_owned(), 3_600_000_000, 0);
    assert_eq!(
        timers::cadence(std::slice::from_ref(&hourly), &[]),
        Cadence::Hourly
    );
    assert_eq!(
        timers::cadence(&[custom], &[]),
        Cadence::Calendar(niridesk_config::snapper_time::Schedule::Weekly {
            weekday: niridesk_config::snapper_time::Weekday::Tuesday,
            hour: 1,
            minute: 23,
        })
    );
    assert_eq!(
        timers::cadence(&[("OnCalendar".into(), "daily UTC".into(), 0)], &[]),
        Cadence::Custom
    );
    assert_eq!(
        timers::cadence(&[hourly], std::slice::from_ref(&active)),
        Cadence::Custom
    );
    assert_eq!(
        timers::cadence(&[], &[boot, active]),
        Cadence::IntervalMinutes(60)
    );
    assert_eq!(timers::cadence(&[], &[]), Cadence::Custom);
}
