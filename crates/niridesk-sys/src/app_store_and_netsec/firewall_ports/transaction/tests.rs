//! Rule transactions with in-memory probes and authorization outcomes. Nothing
//! here executes a real firewall, opens a socket, or queries systemd.
use super::*;

fn daemon(active: bool) -> Arc<FirewallView> {
    let mut scopes = vec![];
    if active {
        scopes.push(
            probe_and_polkit::zone_from_keys(
                FirewallScope::Runtime("home".into()),
                vec!["53/udp".into(), "service:http".into()],
            )
            .unwrap(),
        );
    }
    scopes.push(
        probe_and_polkit::zone_from_keys(
            FirewallScope::Permanent("home".into()),
            vec!["2000-2010/tcp".into(), "80/tcp".into()],
        )
        .unwrap(),
    );
    Arc::new(FirewallView {
        backend: FirewallBackendKind::Firewalld,
        active,
        issue: None,
        scopes,
    })
}

fn dual() -> Arc<FirewallView> {
    let v4 = ufw::from_keys(
        FirewallScope::Ipv4,
        vec![
            "allow tcp 80 0.0.0.0/0 any 0.0.0.0/0 in comment=616263".into(),
            "deny udp 100:200 0.0.0.0/0 any 0.0.0.0/0 in".into(),
        ],
    )
    .unwrap();
    let v6 = ufw::from_keys(
        FirewallScope::Ipv6,
        vec![
            "allow tcp 80 ::/0 any ::/0 in".into(),
            "allow tcp 443 ::/0 any ::/0 in".into(),
        ],
    )
    .unwrap();
    Arc::new(FirewallView {
        backend: FirewallBackendKind::Ufw,
        active: true,
        issue: None,
        scopes: vec![v4, v6],
    })
}

#[test]
fn zone_lifetime_port_boundaries_and_service_are_pinned() {
    let view = daemon(true);
    let plan = view.plan_port(0, 3000, 3010, "tcp", true).unwrap();
    assert_eq!(
        plan.edit.argv,
        ["firewall-cmd", "--zone=home", "--add-port=3000-3010/tcp"]
    );
    assert_eq!(plan.before.scopes[1], plan.after.scopes[1]);
    let saved = view.plan_remove(1, 0).unwrap();
    assert_eq!(
        saved.edit.argv,
        [
            "firewall-cmd",
            "--permanent",
            "--zone=home",
            "--remove-port=2000-2010/tcp"
        ]
    );
    assert_eq!(saved.before.scopes[0], saved.after.scopes[0]);
    let offline = daemon(false)
        .plan_port(0, 65535, 65535, "udp", true)
        .unwrap();
    assert_eq!(
        offline.edit.argv,
        [
            "firewall-offline-cmd",
            "--zone=home",
            "--add-port=65535/udp"
        ]
    );
    let service = view.plan_remove(0, 1).unwrap();
    assert_eq!(
        service.edit.argv,
        ["firewall-cmd", "--zone=home", "--remove-service=http"]
    );
    assert_eq!(
        service.edit.inverse,
        ["firewall-cmd", "--zone=home", "--add-service=http"]
    );
    assert!(view.plan_port(0, 4000, 4010, "udp", false).is_err());
    for (first, last, proto) in [
        (0, 1, "tcp"),
        (1, 0, "udp"),
        (2, 1, "tcp"),
        (1, 1, "-tcp"),
        (1, 2, "tcp;id"),
    ] {
        assert_eq!(
            view.plan_port(0, first, last, proto, true).unwrap_err(),
            FirewallIssue::Invalid
        );
    }
    for (first, last) in [
        (2005, 2005),
        (1900, 2001),
        (1999, 1999),
        (2011, 2018),
        (80, 80),
    ] {
        assert_eq!(
            view.plan_port(1, first, last, "tcp", true).unwrap_err(),
            FirewallIssue::Protected
        );
    }
}

#[test]
fn ufw_preserves_comments_order_and_opposite_family() {
    let view = dual();
    assert_eq!(
        view.plan_remove(0, 0).unwrap_err(),
        FirewallIssue::Protected
    );
    assert_eq!(
        view.plan_port(0, 80, 80, "tcp", false).unwrap_err(),
        FirewallIssue::Protected
    );
    assert_eq!(
        view.plan_port(0, 150, 250, "udp", true).unwrap_err(),
        FirewallIssue::Protected
    );
    let plan = view.plan_remove(1, 0).unwrap();
    assert_eq!(plan.before.scopes[0], plan.after.scopes[0]);
    assert_eq!(
        plan.edit.argv,
        [
            "ufw", "delete", "allow", "in", "proto", "tcp", "from", "::/0", "to", "any", "port",
            "80"
        ]
    );
    assert_eq!(
        plan.edit.inverse,
        [
            "ufw", "insert", "3", "allow", "in", "proto", "tcp", "from", "::/0", "to", "any",
            "port", "80"
        ]
    );
    let plan = view.plan_port(0, 1, 20, "udp", false).unwrap();
    assert_eq!(
        plan.edit.argv,
        [
            "ufw",
            "deny",
            "in",
            "proto",
            "udp",
            "from",
            "0.0.0.0/0",
            "to",
            "any",
            "port",
            "1:20"
        ]
    );
    assert_eq!(plan.before.scopes[1], plan.after.scopes[1]);
    assert_eq!(plan.after.scopes[0].keys[0], plan.before.scopes[0].keys[0]);
}

#[tokio::test]
async fn readback_unlocks_exact_inverse_and_rechecks_external_changes() {
    let before = daemon(true);
    let plan = before.plan_remove(0, 1).unwrap();
    let after = plan.after.clone();
    let mut snapshots = [before.clone(), after.clone()].into_iter();
    let undo = plan
        .execute(
            || std::future::ready((*snapshots.next().unwrap()).clone()),
            |argv| async move {
                assert_eq!(argv.last().unwrap(), "--remove-service=http");
                Ok(())
            },
        )
        .await
        .unwrap();
    assert!(!undo.matches(&before));
    assert!(undo.matches(&after));
    let mut changed = after.as_ref().clone();
    changed.scopes[0].scope = FirewallScope::Runtime("office".into());
    let stale = undo
        .clone()
        .execute(
            || std::future::ready(changed.clone()),
            |_| async { panic!("a stale view cannot authorize the inverse") },
        )
        .await
        .unwrap_err();
    assert_eq!(stale, FirewallIssue::Stale);
    let mut snapshots = [after, before.clone()].into_iter();
    let restored = undo
        .execute(
            || std::future::ready((*snapshots.next().unwrap()).clone()),
            |argv| async move {
                assert_eq!(argv.last().unwrap(), "--add-service=http");
                Ok(())
            },
        )
        .await
        .unwrap();
    assert!(restored.matches(&before));
}

#[tokio::test]
async fn failures_cannot_fabricate_success_or_trigger_a_second_write() {
    let view = dual();
    let plan = view.plan_remove(1, 0).unwrap();
    for issue in [
        FirewallIssue::Cancelled,
        FirewallIssue::Denied,
        FirewallIssue::RemoteAccess,
        FirewallIssue::Failed,
    ] {
        let actual = plan
            .clone()
            .execute(
                || std::future::ready((*view).clone()),
                |_| async { Err(issue) },
            )
            .await;
        assert_eq!(actual.unwrap_err(), issue);
    }
    let actual = plan
        .clone()
        .execute(|| std::future::ready((*view).clone()), |_| async { Ok(()) })
        .await;
    assert_eq!(actual.unwrap_err(), FirewallIssue::Unverified);
    let mut unreadable = (*view).clone();
    unreadable.issue = Some(FirewallIssue::Unreadable);
    let actual = plan
        .execute(
            || std::future::ready(unreadable.clone()),
            |_| async { panic!("no write") },
        )
        .await;
    assert_eq!(actual.unwrap_err(), FirewallIssue::Unreadable);
}
