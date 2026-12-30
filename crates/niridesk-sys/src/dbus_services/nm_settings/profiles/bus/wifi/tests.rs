//! Fixture-only radio and volatile session tests. No system bus or account
//! lookup is available. No durable profile, device command, fallback RPC
//! or GetSecrets call to any real profile is available to this fixture.

use super::super::tests::{fixture_client, private_address};
use super::*;

mod challenge;
mod fixture;
use fixture::{Model, Shared};

const FIXTURE_PASS: &str = "synthetic-passphrase";

struct Actor(&'static str);
impl Gate for Actor {
    async fn local(&self) -> Result<String, Issue> {
        if self.0.is_empty() {
            Err(Issue::Remote)
        } else {
            Ok(self.0.into())
        }
    }
}
const USER: Actor = Actor("fixture-user");

// A remote login may start during the multi-object preflight. Checking
// once at the beginning does not protect the final dispatch.
#[derive(Default)]
struct RemoteAfterFirstCheck(std::cell::Cell<bool>);
impl Gate for RemoteAfterFirstCheck {
    async fn local(&self) -> Result<String, Issue> {
        if self.0.replace(true) {
            Err(Issue::Remote)
        } else {
            USER.local().await
        }
    }
}

fn secret() -> Option<Passphrase> {
    Some(Passphrase::new(FIXTURE_PASS).unwrap())
}

#[test]
fn password_rules_distinguish_open_personal_and_sae() {
    use WifiSecurity::*;
    for value in ["", "x\n", "x\u{0}"] {
        assert!(Passphrase::new(value).is_err());
    }
    for auth in [Open, Owe] {
        assert!(wire::acceptable(auth, None));
        assert!(!wire::acceptable(auth, secret().as_ref()));
    }
    for auth in [Enterprise, Unsupported, Wpa, Wep] {
        assert!(!wire::acceptable(auth, None));
        assert!(!wire::acceptable(auth, secret().as_ref()));
    }
    let short = Passphrase::new("abc").unwrap();
    assert!(!wire::acceptable(Wpa2, Some(&short)));
    assert!(wire::acceptable(Wpa3, Some(&short)));
    assert!(wire::acceptable(Wpa2, secret().as_ref()));
    let invalid = Passphrase::new(&"g".repeat(64)).unwrap();
    assert!(!wire::acceptable(Wpa2, Some(&invalid)));
    let raw = Passphrase::new(&"0".repeat(64)).unwrap();
    assert!(wire::acceptable(Wpa2, Some(&raw)));
}

#[test]
fn enterprise_owe_and_wpa_one_are_never_offered_as_plain_or_personal() {
    for (wpa, rsn, want) in [
        (0x100, 0, WifiSecurity::Wpa),
        (0, 0x800, WifiSecurity::Owe),
        (0, 0x1000, WifiSecurity::Unsupported),
        (0, 0x2000, WifiSecurity::Enterprise),
        (0x200, 0x400, WifiSecurity::Enterprise),
        (0x100, 0x500, WifiSecurity::Wpa3),
        (0, 0x900, WifiSecurity::Unsupported),
        (0, 0x4100, WifiSecurity::Unsupported),
        (0x800, 0x100, WifiSecurity::Unsupported),
    ] {
        assert_eq!(classify_nm_wifi_security(1, wpa, rsn), want);
    }
}

async fn fresh(broker: &Broker<'_>) -> Join {
    let rows = broker.catalog().await.unwrap();
    let Review::Fresh(join) = rows.hotspots[0].prepare(broker, &USER).await.unwrap() else {
        panic!("new network expected");
    };
    *join
}

async fn radio(broker: &Broker<'_>, model: &Shared) {
    let snapshot = broker.catalog().await.unwrap();
    assert_eq!(
        snapshot.hotspots[0].restriction(),
        Some(Issue::NeedsRefresh)
    );
    assert_eq!(model.lock().unwrap().scans, 0);
    snapshot.radio.scan_with(broker).await.unwrap();
    assert_eq!(model.lock().unwrap().scans, 1);
    let off = snapshot.radio.prepare(broker, &USER).await.unwrap();
    assert_eq!(
        off.execute(broker, &Actor("")).await.err(),
        Some(Issue::Remote)
    );
    let off = snapshot.radio.prepare(broker, &USER).await.unwrap();
    let receipt = off.execute(broker, &USER).await.unwrap();
    let current = broker.radio().await.unwrap();
    assert!(!current.enabled());
    assert!(receipt.can_undo(&current));
    assert_eq!(current.scan_with(broker).await, Err(Issue::WifiOff));
    let on = current.prepare(broker, &USER).await.unwrap();
    assert!(on.execute(broker, &USER).await.unwrap().enabled());
}

async fn success(broker: &Broker<'_>, model: &Shared) {
    assert_eq!(
        fresh(broker).await.execute(broker, &USER, None).await.err(),
        Some(Issue::BadPassphrase)
    );
    let targeted = fresh(broker).await;
    assert!(targeted.requires_passphrase());
    model.lock().unwrap().wrong_ap = true;
    assert_eq!(
        targeted.execute(broker, &USER, secret()).await.err(),
        Some(Issue::Changed)
    );
    model.lock().unwrap().wrong_ap = false;
    assert_eq!(
        fresh(broker)
            .await
            .execute(broker, &Actor(""), secret())
            .await
            .err(),
        Some(Issue::Remote)
    );
    let late = fresh(broker).await;
    assert_eq!(
        late.execute(broker, &RemoteAfterFirstCheck::default(), secret())
            .await
            .err(),
        Some(Issue::Remote)
    );
    let changed = fresh(broker).await;
    assert_eq!(
        changed
            .execute(broker, &Actor("a-different-user"), secret())
            .await
            .err(),
        Some(Issue::Changed)
    );
    let revoked = fresh(broker).await;
    model.lock().unwrap().denied = true;
    assert_eq!(
        revoked.execute(broker, &USER, secret()).await.err(),
        Some(Issue::Permission)
    );
    model.lock().unwrap().denied = false;
    assert_eq!(model.lock().unwrap().additions, 0);
    // One pending sample, followed by a state change during reread.
    model.lock().unwrap().preparing = 3;
    let receipt = fresh(broker)
        .await
        .execute(broker, &USER, secret())
        .await
        .unwrap();
    assert!(receipt.hotspot().summary().active);
    assert_eq!(model.lock().unwrap().answered, 1);
    let catalog = broker.catalog().await.unwrap();
    assert_eq!(catalog.radio.toggle_restriction(), Some(Issue::Occupied));
    assert_eq!(
        catalog.hotspots[0]
            .prepare(broker, &Actor("someone-else"))
            .await
            .err(),
        Some(Issue::Protected)
    );
    let Review::Leave(leave) = receipt.hotspot().prepare(broker, &USER).await.unwrap() else {
        panic!("temporary")
    };
    model.lock().unwrap().applied += 1;
    assert_eq!(leave.execute(broker, &USER).await, Err(Issue::Changed));
    assert!(model.lock().unwrap().active);
    let Review::Leave(latest) = catalog.hotspots[0].prepare(broker, &USER).await.unwrap() else {
        panic!("temporary")
    };
    assert_eq!(
        latest
            .execute(broker, &RemoteAfterFirstCheck::default())
            .await,
        Err(Issue::Remote)
    );
    assert_eq!(model.lock().unwrap().removals, 0);
    let Review::Leave(latest) = catalog.hotspots[0].prepare(broker, &USER).await.unwrap() else {
        panic!("temporary")
    };
    {
        let mut state = model.lock().unwrap();
        state.lag_membership = true;
        state.settling = 4;
    }
    latest.execute(broker, &USER).await.unwrap();
    let state = model.lock().unwrap();
    assert!(state.stored.is_none());
    assert_eq!((state.additions, state.removals), (1, 1));
}

fn reset(model: &Shared) {
    *model.lock().unwrap() = Model {
        enabled: true,
        version: 28,
        applied: 62,
        ..Default::default()
    };
}

async fn uncertain(broker: &Broker<'_>, model: &Shared) {
    for case in 0..10 {
        reset(model);
        let plan = fresh(broker).await;
        {
            let mut state = model.lock().unwrap();
            match case {
                0 => state.public = true,
                1 => state.inherited = true,
                2 => state.unpinned = true,
                3 => state.bad_interface = true,
                4 => state.no_rsn = true,
                9 => state.lost_reply = true,
                n => state.defect = n - 4,
            }
        }
        assert_eq!(
            plan.execute(broker, &USER, secret()).await.err(),
            Some(Issue::Unverified)
        );
        assert_eq!(model.lock().unwrap().additions, 1);
        assert_eq!(model.lock().unwrap().removals, 0);
        assert_eq!(model.lock().unwrap().answered, 0);
        assert!(model.lock().unwrap().registered.is_none());
    }
    // A later system-saved copy with the same SSID must take the saved
    // path. It cannot expose the new-passphrase flow or be auto-deleted.
    {
        let mut state = model.lock().unwrap();
        state.active = false;
        state.lost_reply = false;
        state.inherited = true;
        state.version += 1;
    }
    let next = broker.catalog().await.unwrap();
    assert!(matches!(
        next.hotspots[0].prepare(broker, &USER).await,
        Ok(Review::Saved(_))
    ));
    // A visible AP is only a hint for an unpinned profile. The saved
    // card owns that broader action and must not ask for new credentials.
    {
        let mut state = model.lock().unwrap();
        state
            .stored
            .as_mut()
            .unwrap()
            .get_mut(WIFI)
            .unwrap()
            .remove("bssid");
        state.version += 1;
    }
    assert_eq!(
        next.hotspots[0].prepare(broker, &USER).await.err(),
        Some(Issue::SavedChoice)
    );
    assert_eq!(model.lock().unwrap().additions, 1);
}

async fn auth_modes(broker: &Broker<'_>, model: &Shared) {
    for rsn in [0, 0x800, 0x400, 0x500] {
        reset(model);
        model.lock().unwrap().rsn = Some(rsn);
        let plan = fresh(broker).await;
        let password = matches!(rsn, 0x400 | 0x500);
        assert_eq!(plan.requires_passphrase(), password);
        let receipt = plan
            .execute(broker, &USER, if password { secret() } else { None })
            .await
            .unwrap();
        let Review::Leave(leave) = receipt.hotspot().prepare(broker, &USER).await.unwrap() else {
            panic!("temporary")
        };
        leave.execute(broker, &USER).await.unwrap();
        let state = model.lock().unwrap();
        assert_eq!((state.additions, state.removals), (1, 1));
        assert!(state.stored.is_none());
        assert_eq!(state.answered, u32::from(password));
        assert!(state.registered.is_none() && state.challenge.is_none());
    }
}

#[tokio::test]
#[ignore = "requires the dedicated synthetic NM profiles Unix bus"]
async fn volatile_only_first_activation_and_authenticated_disconnect() {
    let socket = private_address();
    let model = Arc::new(std::sync::Mutex::new(Model::default()));
    reset(&model);
    model.lock().unwrap().stale = true;
    timeout(Duration::from_secs(30), async {
        let server = fixture::serve(&socket, &model).await;
        server.request_name(NM_IFACE).await.unwrap();
        let conn = zbus::connection::Builder::address(socket.as_str())
            .build()
            .await
            .unwrap();
        let client = fixture_client(&conn).await;
        let broker = &client.0;
        radio(broker, &model).await;
        success(broker, &model).await;
        uncertain(broker, &model).await;
        auth_modes(broker, &model).await;
        reset(&model);
        let pending = fresh(broker).await;
        server.release_name(NM_IFACE).await.unwrap();
        let replacement = fixture::serve(&socket, &model).await;
        replacement.request_name(NM_IFACE).await.unwrap();
        assert!(broker.catalog().await.is_err());
        let new_client = fixture_client(&conn).await;
        assert!(
            pending
                .execute(&new_client.0, &USER, secret())
                .await
                .is_err()
        );
        assert_eq!(model.lock().unwrap().additions, 0);
        replacement.release_name(NM_IFACE).await.unwrap();
        eprintln!("WIFI_SYNTHETIC_DBUS_COMPLETED");
    })
    .await
    .unwrap();
}
