//! Pure fixtures for manager takeover, stale authorization, cross-domain
//! isolation and exact wire shapes. No service or device is contacted.

use super::*;
use bus::{Query, unpack};

#[derive(Default)]
struct Fixture {
    rows: Vec<Unit>,
    owned: Option<&'static str>,
    manager_calls: usize,
    replaced: bool,
    lost: bool,
}

impl Probe for Fixture {
    fn id(&mut self) -> Result<String> {
        Ok("a".repeat(32))
    }
    fn manager(&mut self) -> Result<String> {
        self.manager_calls += 1;
        Ok(if self.replaced && self.manager_calls > 1 {
            ":1.8"
        } else {
            ":1.1"
        }
        .into())
    }
    fn units(&mut self, _: Domain) -> Result<Vec<Unit>> {
        if self.lost {
            return Err(Issue::Unavailable);
        }
        Ok(std::mem::take(&mut self.rows))
    }
    fn owned(&mut self, name: &'static str) -> Result<bool> {
        Ok(self.owned == Some(name))
    }
}

fn row(name: &str, active: &str) -> Unit {
    Unit(
        name.into(),
        "ignored".into(),
        "loaded".into(),
        active.into(),
        "dead".into(),
        "".into(),
        "/org/freedesktop/systemd1/unit/test".into(),
        0,
        "".into(),
        "/".into(),
    )
}

fn view(rows: Vec<Unit>) -> Result<String> {
    check(
        Domain::Platform,
        "tool",
        &mut Fixture {
            rows,
            ..Fixture::default()
        },
    )
}

#[test]
fn reviewed_managers_block_even_during_transition_or_a_job() {
    for unit in COMMON.iter().chain(PLATFORM) {
        for state in [
            "activating",
            "active",
            "reloading",
            "deactivating",
            "failed",
            "unknown",
        ] {
            assert_eq!(view(vec![row(unit, state)]), Err(Issue::Manager(unit)));
        }
        let mut pending = row(unit, "inactive");
        pending.7 = 42;
        assert_eq!(view(vec![pending]), Err(Issue::Manager(unit)));
    }
    for owner in PPD {
        let mut service = Fixture {
            owned: Some(owner),
            rows: vec![row("tuned.service", "active")],
            ..Fixture::default()
        };
        assert_eq!(check(Domain::Cpu, "tool", &mut service), Err(Issue::Ppd));
    }
    let mut direct = Fixture {
        owned: Some("com.redhat.tuned"),
        ..Fixture::default()
    };
    assert_eq!(
        check(Domain::Cpu, "tool", &mut direct),
        Err(Issue::Manager("tuned.service"))
    );
}

#[test]
fn revision_is_stable_but_bound_to_tool_domain_and_inactive_evidence() {
    let quiet = view(vec![]).unwrap();
    assert!(proof::is_token(&quiet));
    assert_ne!(
        quiet,
        check(Domain::Cpu, "tool", &mut Fixture::default()).unwrap()
    );
    assert_ne!(
        quiet,
        check(Domain::Platform, "new", &mut Fixture::default()).unwrap()
    );
    let first = || row("tlp.service", "inactive");
    let second = || row("tuned.service", "inactive");
    assert_ne!(quiet, view(vec![first()]).unwrap());
    assert_eq!(view(vec![first(), second()]), view(vec![second(), first()]));
    assert_eq!(view(vec![first(), first()]), Err(Issue::Unavailable));
    assert_eq!(
        view(vec![row("unrelated.service", "active")]),
        Err(Issue::Unavailable)
    );
    for mut bad in [
        Fixture {
            replaced: true,
            ..Fixture::default()
        },
        Fixture {
            lost: true,
            ..Fixture::default()
        },
    ] {
        assert_eq!(
            check(Domain::Platform, "tool", &mut bad),
            Err(Issue::Unavailable)
        );
    }
}

#[test]
fn queries_are_closed_nonactivating_and_never_list_all_units() {
    for domain in [Domain::Cpu, Domain::Platform] {
        for query in [
            Query::Id,
            Query::Owner,
            Query::Owned(PPD[0]),
            Query::Units(domain),
        ] {
            let cmd = query.command();
            assert_eq!(cmd.get_program(), bus::TOOL);
            assert_eq!(cmd.get_envs().count(), 3);
            let args: Vec<_> = cmd.get_args().filter_map(|s| s.to_str()).collect();
            for flag in [
                "--system",
                "--auto-start=no",
                "--allow-interactive-authorization=no",
                "--json=short",
                "--timeout=1s",
            ] {
                assert!(args.contains(&flag));
            }
            if let Some(index) = args.iter().position(|s| *s == "ListUnitsByPatterns") {
                assert_eq!(&args[index + 1..index + 3], ["asas", "0"]);
                assert_eq!(args[index + 3], domain.units().len().to_string());
                assert_eq!(&args[index + 4..], domain.units());
                assert_eq!(args.contains(&"cpupower.service"), domain == Domain::Cpu);
                assert_eq!(args.contains(&"asusd.service"), domain == Domain::Platform);
                assert!(!args.iter().any(|arg| arg.contains('*')));
            }
        }
    }
}

#[test]
fn typed_json_rejects_unknown_truncation_and_missing_arguments() {
    let signature = "a(ssssssouso)";
    let rows: Vec<Unit> = unpack(r#"{"type":"a(ssssssouso)","data":[[["tlp.service","TLP","loaded","inactive","dead","","/org/freedesktop/systemd1/unit/test",0,"","/"]]]}"#,signature).unwrap();
    assert!(view(rows).is_ok());
    assert_eq!(
        unpack::<bool>(r#"{"type":"b","data":[false]}"#, "b"),
        Ok(false)
    );
    for bad in [
        r#"{"type":"b","data":[]}"#,
        r#"{"type":"s","data":[false]}"#,
        r#"{"type":"b","data":[false,false]}"#,
        r#"{"type":"b","data":[0]}"#,
        r#"{"type":"b","data":[false],"error":true}"#,
        r#"{"type":"b","data":["#,
    ] {
        assert_eq!(unpack::<bool>(bad, "b"), Err(Issue::Unavailable));
    }
}
