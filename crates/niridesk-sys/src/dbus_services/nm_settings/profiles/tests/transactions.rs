//! Exact target, local-session, outcome, and undo tests. Replies are
//! independently controlled from the observed settings and activation path.

use super::*;
use crate::dbus_services::nm_settings::profiles::transaction::{Manager, execute, review};
use std::cell::{Cell, RefCell};

struct Fake {
    profile: RefCell<Profile>,
    map: RefCell<NmSettingsMap>,
    writes: Cell<usize>,
    deny: Cell<Option<Issue>>,
    response: Cell<Option<Issue>>,
    alter: Cell<bool>,
    redirect: Cell<bool>,
    mutate: Cell<bool>,
    increment: Cell<u64>,
}

impl Fake {
    fn new(kind: &str) -> Self {
        let m = map(kind);
        Self {
            profile: RefCell::new(row(&m, kind, false)),
            map: RefCell::new(m),
            writes: Cell::new(0),
            deny: Cell::new(None),
            response: Cell::new(None),
            alter: Cell::new(false),
            redirect: Cell::new(false),
            mutate: Cell::new(true),
            increment: Cell::new(0),
        }
    }
    fn current(&self) -> Profile {
        self.profile.borrow().clone()
    }
}

impl Manager for Fake {
    async fn guard(&self) -> Result<(), Issue> {
        self.deny.get().map_or(Ok(()), Err)
    }
    async fn observe(&self, _: &Profile) -> Result<Observation, Issue> {
        Ok(Observation {
            profile: self.current(),
            settings: self.map.borrow().clone(),
        })
    }
    async fn tunnel(&self, state: &Observation, route: &Route) -> Result<TunnelProof, Issue> {
        TunnelProof::fixture(&state.profile, route)
    }
    async fn write(&self, change: &Change, map: &NmSettingsMap) -> Result<Option<String>, Issue> {
        self.writes.set(self.writes.get() + 1);
        let mut next = self.current();
        if self.mutate.get() {
            if let Action::Automatic(want) = change.action {
                assert_eq!(
                    bool::try_from(&map["connection"]["autoconnect"]).unwrap(),
                    want
                );
                next.identity.version += 1;
                next.summary.autoconnect = want;
                self.map.replace(map.clone());
                if self.alter.get() {
                    self.map
                        .borrow_mut()
                        .get_mut("custom")
                        .unwrap()
                        .remove("annotation");
                }
            } else {
                let live = change.action == Action::Connect;
                let revision = next.identity.version;
                next = row(map, &next.summary.conn_type, live);
                next.identity.version = revision + self.increment.get();
                if live && self.alter.get() {
                    self.map
                        .borrow_mut()
                        .get_mut("custom")
                        .unwrap()
                        .remove("annotation");
                }
                if !live && self.alter.get() {
                    Arc::make_mut(&mut next.network).devices.push(Device {
                        path: LINK.into(),
                        name: "private-test".into(),
                        kind: 1,
                        state: 30,
                        managed: true,
                        active: "/".into(),
                    });
                }
            }
            self.profile.replace(next);
        }
        if let Some(reason) = self.response.get() {
            return Err(reason);
        }
        Ok((change.action == Action::Connect).then(|| {
            if self.redirect.get() {
                BASE.into()
            } else {
                SESSION.into()
            }
        }))
    }
}

#[tokio::test]
async fn loss_of_the_session_does_not_prove_a_same_name_link_is_safe() {
    let fake = Fake::new("wireguard");
    let activate = review(&fake, &fake.current(), Action::Connect)
        .await
        .unwrap();
    let receipt = execute(&fake, activate).await.unwrap();
    let undo = review(&fake, &receipt.current, receipt.inverse)
        .await
        .unwrap();
    fake.alter.set(true);
    assert_eq!(execute(&fake, undo).await.err(), Some(Issue::Unverified));
    assert_eq!(fake.writes.get(), 2);
}

#[tokio::test]
async fn saved_edit_and_undo_preserve_unrelated_settings_and_do_not_activate() {
    for kind in ["802-11-wireless", "802-3-ethernet", "wireguard"] {
        let fake = Fake::new(kind);
        let original = fake.current();
        let original_map = fake.map.borrow().clone();
        let change = review(&fake, &original, Action::Automatic(true))
            .await
            .unwrap();
        assert!(!change.may_route_traffic());
        let receipt = execute(&fake, change).await.unwrap();
        assert!(receipt.current.summary.autoconnect);
        assert!(receipt.current.network == original.network);
        let undo = review(&fake, &receipt.current, receipt.inverse)
            .await
            .unwrap();
        let current = execute(&fake, undo).await.unwrap();
        assert!(!current.current.summary.autoconnect);
        assert_eq!(fake.map.borrow().clone(), original_map);
        assert_eq!(fake.writes.get(), 2);
    }
}

#[tokio::test]
async fn changing_name_path_owner_version_uplink_or_session_after_confirmation_blocks_submission() {
    for step in 0..9 {
        let fake = Fake::new("wireguard");
        let action = review(&fake, &fake.current(), Action::Connect)
            .await
            .unwrap();
        {
            let mut p = fake.profile.borrow_mut();
            match step {
                0 => p.identity.version += 1,
                1 => p.identity.profile = BASE_PROFILE.into(),
                2 => p.identity.bus = "another bus".into(),
                3 => p.identity.owner = ":1.99".into(),
                4 => p.summary.uuid = BASE_ID.into(),
                5 => p.summary.name = "other".into(),
                6 => Arc::make_mut(&mut p.network).devices[0].name = "moved".into(),
                7 => fake.deny.set(Some(Issue::Remote)),
                _ => fake.deny.set(Some(Issue::Session)),
            }
        }
        assert!(execute(&fake, action).await.is_err());
        assert_eq!(fake.writes.get(), 0);
    }
}

#[tokio::test]
async fn no_inverse_if_an_external_edit_overtakes_a_write_or_its_undo() {
    let fake = Fake::new("wireguard");
    let change = review(&fake, &fake.current(), Action::Automatic(true))
        .await
        .unwrap();
    let receipt = execute(&fake, change).await.unwrap();
    let undo = review(&fake, &receipt.current, receipt.inverse)
        .await
        .unwrap();
    fake.profile.borrow_mut().identity.version += 1;
    assert_eq!(execute(&fake, undo).await.err(), Some(Issue::Changed));
    assert_eq!(fake.writes.get(), 1);
    assert!(fake.current().summary.autoconnect);
}

#[tokio::test]
async fn late_unknown_wrong_readback_and_cancel_are_not_acknowledged_or_retried() {
    for (mutate, response, alter, expected) in [
        (false, None, false, Issue::Unverified),
        (true, None, true, Issue::Unverified),
        (true, Some(Issue::Timeout), false, Issue::Unverified),
        (false, Some(Issue::Timeout), false, Issue::Unverified),
        (false, Some(Issue::Cancelled), false, Issue::Cancelled),
        (false, Some(Issue::Permission), false, Issue::Permission),
    ] {
        let fake = Fake::new("802-3-ethernet");
        fake.mutate.set(mutate);
        fake.response.set(response);
        fake.alter.set(alter);
        let change = review(&fake, &fake.current(), Action::Automatic(true))
            .await
            .unwrap();
        assert_eq!(execute(&fake, change).await.err(), Some(expected));
        assert_eq!(fake.writes.get(), 1);
    }
}

#[tokio::test]
async fn activation_and_disconnect_require_the_returned_object_and_support_precise_reversal() {
    for kind in ["vpn", "wireguard"] {
        let fake = Fake::new(kind);
        let change = review(&fake, &fake.current(), Action::Connect)
            .await
            .unwrap();
        assert!(change.may_route_traffic());
        assert_eq!(change.via(), Some("uplink"));
        let result = execute(&fake, change).await.unwrap();
        assert!(result.current.summary.is_active);
        let undo = review(&fake, &result.current, result.inverse)
            .await
            .unwrap();
        assert!(matches!(&undo.route,Route::Tunnel{current:Some(path),..} if path==SESSION));
        let after = execute(&fake, undo).await.unwrap();
        assert!(!after.current.summary.is_active);
        assert_eq!(fake.writes.get(), 2);
        fake.redirect.set(true);
        let wrong = review(&fake, &after.current, after.inverse).await.unwrap();
        assert_eq!(execute(&fake, wrong).await.err(), Some(Issue::Unverified));
        assert_eq!(fake.writes.get(), 3);
    }
}

#[tokio::test]
async fn only_the_verified_wireguard_activation_can_advance_a_revision() {
    for (kind, bump, alter, ok) in [
        ("wireguard", 0, false, true),
        ("wireguard", 1, false, true),
        ("wireguard", 1, true, false),
        ("wireguard", 2, false, false),
        ("vpn", 1, false, false),
    ] {
        let fake = Fake::new(kind);
        let before = fake.current();
        let change = review(&fake, &before, Action::Connect).await.unwrap();
        fake.increment.set(bump);
        fake.alter.set(alter);
        let receipt = execute(&fake, change).await;
        assert_eq!(receipt.is_ok(), ok);
        assert_eq!(fake.writes.get(), 1);
        if let Ok(receipt) = receipt {
            assert_eq!(receipt.revision_changed_on_connect(), bump != 0);
            assert_eq!(
                receipt.current.identity.version,
                before.identity.version + bump
            );
            fake.profile.borrow_mut().identity.version += 1;
            assert!(
                review(&fake, &receipt.current, receipt.inverse)
                    .await
                    .is_err()
            );
            assert_eq!(fake.writes.get(), 1);
        }
    }
}
