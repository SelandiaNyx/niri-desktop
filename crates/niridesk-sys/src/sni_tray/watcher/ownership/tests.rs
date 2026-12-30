//! Exercise sender, alias, and pending-registration isolation without a session bus.
//! The live watcher tests cover actual credentials and exporter/registrar disconnects.

use super::super::registry::WatcherRegistry;
use super::*;

const NAME: &str = "org.example.Tray";
const OTHER: &str = "org.example.Other";
const OLD: &str = ":1.47";
const NEW: &str = ":1.48";

fn address(name: &str, path: &str, owner: &str) -> Arc<SniServiceAddress> {
    Arc::new(SniServiceAddress {
        bus_name: name.to_owned(),
        object_path: path.to_owned(),
        registered_id: format!("{name}{path}"),
        unique_owner: Some(owner.to_owned()),
    })
}

#[test]
fn delegation_requires_a_complete_identical_process_identity() {
    let cred = |uid, pid| {
        ConnectionCredentials::default()
            .set_unix_user_id(uid)
            .set_process_id(pid)
    };
    let exporter = cred(1000, 89);
    assert_eq!(common_process(&cred(1000, 89), &exporter), Some((1000, 89)));
    for other in [
        cred(1001, 89),
        cred(1000, 90),
        ConnectionCredentials::default().set_process_id(89),
        ConnectionCredentials::default().set_unix_user_id(1000),
        ConnectionCredentials::default(),
    ] {
        assert!(common_process(&other, &exporter).is_none());
        assert!(common_process(&exporter, &other).is_none());
    }
    assert!(common_process(&cred(0, 0), &cred(0, 0)).is_none());
}

#[test]
fn delayed_transfer_preserves_new_owner_and_unrelated_objects() {
    let mut registry = WatcherRegistry::default();
    for entry in [
        address(NAME, "/First", OLD),
        address(NAME, "/Second", OLD),
        address(OTHER, "/First", OLD),
        address(OLD, "/Item", OLD),
        address(NAME, "/First", NEW),
    ] {
        registry.insert_item((*entry).clone()).unwrap();
    }
    registry.insert_host(NAME.to_owned()).unwrap();
    assert_eq!(
        registry.departed(NAME, OLD, false),
        [format!("{NAME}/Second")]
    );
    assert!(registry.hosts.contains(NAME));
    assert_eq!(registry.items[0].unique_owner.as_deref(), Some(NEW));
    assert_eq!(
        registry.departed(OLD, OLD, true),
        [format!("{OTHER}/First"), format!("{OLD}/Item")]
    );
    assert_eq!(registry.registered_ids(), [format!("{NAME}/First")]);
    assert_eq!(
        registry.departed(NAME, NEW, true),
        [format!("{NAME}/First")]
    );
    assert!(registry.hosts.is_empty());
}

#[test]
fn crossed_registration_replies_cannot_commit_an_old_owner() {
    let mut pending = Pending::default();
    let old = address(NAME, "/First", OLD);
    let sibling = address(NAME, "/Second", OLD);
    let unrelated = address(OTHER, "/First", OLD);
    let new = address(NAME, "/First", NEW);
    let late = address(NAME, "/Later", NEW);
    for entry in [&old, &sibling, &unrelated, &new, &late] {
        pending.begin(entry).unwrap();
    }
    pending.finish(&new).unwrap();
    assert!(pending.finish(&old).is_err());
    assert!(pending.finish(&sibling).is_err());
    pending.finish(&unrelated).unwrap();
    pending.finish(&late).unwrap();
    assert!(pending.finish(&new).is_err());
}

#[test]
fn disconnects_revoke_only_matching_registrations() {
    let mut pending = Pending::default();
    let old = address(NAME, "/Item", OLD);
    let owned = address(OTHER, "/Item", OLD);
    let direct = address(OLD, "/Other", OLD);
    let new = address(NAME, "/Item", NEW);
    for entry in [&old, &owned, &direct, &new] {
        pending.begin(entry).unwrap();
    }
    pending.departed(NAME, OLD);
    assert!(pending.finish(&old).is_err());
    pending.finish(&owned).unwrap();
    pending.departed(OLD, OLD);
    assert!(pending.finish(&direct).is_err());
    pending.finish(&new).unwrap();
}

#[test]
fn cancelled_checks_do_not_exhaust_the_reservation_limit() {
    let mut pending = Pending::default();
    let held = (0..MAX_WATCHER_ITEMS)
        .map(|_| address(NAME, "/Item", OLD))
        .collect::<Vec<_>>();
    for entry in &held {
        pending.begin(entry).unwrap();
    }
    let later = address(NAME, "/Item", NEW);
    assert!(matches!(
        pending.begin(&later),
        Err(Error::LimitsExceeded(_))
    ));
    drop(held);
    pending.begin(&later).unwrap();
    pending.finish(&later).unwrap();
    assert!(pending.0.is_empty());
}
