//! Pure link and hotspot fixtures. A broken AP, concurrent edit or
//! unsupported controller never grants authority over a different device.

use super::super::{
    model::Network,
    policy,
    tests::{self, DEVICE, LINK, PROFILE, SESSION, access, map, text},
};
use super::*;
use std::{collections::HashMap, sync::Arc};
use zbus::Variant;

fn direct(kind: &str) -> NmSettingsMap {
    let mut m = map(kind);
    m.remove("custom");
    if kind == WIFI {
        m.get_mut(kind).unwrap().insert(
            "ssid".into(),
            Variant::from(b"Office".to_vec()).try_to_owned().unwrap(),
        );
    }
    m
}

fn wired() -> Network {
    let mut net = tests::network("vpn", false);
    net.devices[0].active = "/".into();
    net.devices[0].state = 30;
    net.primary = "/".into();
    net.active.clear();
    net
}

fn profile(m: &NmSettingsMap, n: Network) -> Profile {
    n.validate().unwrap();
    let id = super::super::model::Identity {
        bus: "session".into(),
        owner: ":1.2".into(),
        profile: PROFILE.into(),
        version: 19,
        interface: None,
    };
    policy::from_settings(id, Arc::new(n), &access(), false, m).unwrap()
}

#[test]
fn a_named_profile_targets_one_device_and_cannot_displace_a_live_interface() {
    let mut m = direct(ETHERNET);
    let mut vacant = wired();
    assert_eq!(
        profile(&m, vacant.clone()).restriction(Action::Connect),
        None
    );
    let mut other = vacant.devices[0].clone();
    other.path = LINK.into();
    other.name = "second".into();
    vacant.devices.push(other);
    assert_eq!(
        profile(&m, vacant.clone()).restriction(Action::Connect),
        Some(Issue::DeviceSelection)
    );
    m.get_mut("connection")
        .unwrap()
        .insert("interface-name".into(), text("second"));
    let only = profile(&m, vacant.clone());
    assert!(matches!(only.route(Action::Connect), Ok(Route::Direct(d)) if d.device == LINK));
    vacant.devices[1].managed = false;
    assert_eq!(
        profile(&m, vacant).restriction(Action::Connect),
        Some(Issue::DeviceSelection)
    );
    let active = tests::network("vpn", false);
    let mut own = direct(ETHERNET);
    assert_eq!(
        profile(&own, active.clone()).restriction(Action::Connect),
        Some(Issue::Occupied)
    );
    own.get_mut("connection")
        .unwrap()
        .insert("interface-name".into(), text("unavailable"));
    assert_eq!(
        profile(&own, active).restriction(Action::Connect),
        Some(Issue::DeviceSelection)
    );
}

#[test]
fn disconnect_cannot_take_down_a_vpn_base_or_managed_controller() {
    let mut active = tests::network("vpn", true);
    let mut m = direct(ETHERNET);
    m.get_mut("connection")
        .unwrap()
        .insert("uuid".into(), text(tests::BASE_ID));
    let named = |net: Network| {
        let identity = super::super::model::Identity {
            bus: "session".into(),
            owner: ":1.2".into(),
            profile: tests::BASE_PROFILE.into(),
            version: 4,
            interface: None,
        };
        policy::from_settings(identity, Arc::new(net), &access(), false, &m).unwrap()
    };
    assert_eq!(
        named(active.clone()).restriction(Action::Disconnect),
        Some(Issue::Protected)
    );
    active.active.pop();
    active.active[0].controller = SESSION.into();
    assert_eq!(
        named(active.clone()).restriction(Action::Disconnect),
        Some(Issue::Protected)
    );
    active.active[0].controller = "/".into();
    let current = named(active);
    assert!(
        matches!(current.route(Action::Disconnect),Ok(Route::Direct(d)) if d.device==DEVICE && d.primary)
    );
}

#[test]
fn sharing_hotspots_and_multi_interface_settings_are_not_startable() {
    let mut m = direct(ETHERNET);
    m.get_mut("ipv4")
        .unwrap()
        .insert("method".into(), text("shared"));
    let shared = profile(&m, wired());
    assert_eq!(shared.restriction(Action::Connect), Some(Issue::Complex));
    assert_eq!(
        shared.restriction(Action::Automatic(true)),
        Some(Issue::Complex)
    );
    let mut m = direct(WIFI);
    m.get_mut(WIFI).unwrap().insert("mode".into(), text("ap"));
    assert_eq!(
        profile(&m, wired()).restriction(Action::Connect),
        Some(Issue::Complex)
    );
    let mut m = direct(ETHERNET);
    m.insert("bridge-port".into(), HashMap::new());
    assert!(!simple(&m, ETHERNET));
}

#[test]
fn public_profile_diff_ignores_only_bookkeeping_and_future_autoconnect() {
    let m = direct(ETHERNET);
    let mut live = m.clone();
    let meta = live.get_mut("connection").unwrap();
    meta.insert("timestamp".into(), 88_u64.into());
    meta.insert("autoconnect".into(), true.into());
    assert!(same_applied(&m, &live));
    live.get_mut("ipv4")
        .unwrap()
        .insert("route-metric".into(), 777_i64.into());
    assert!(!same_applied(&m, &live));
    assert!(!same_applied(&live, &m));
}

#[test]
fn access_points_must_match_ssid_security_and_any_pinned_bssid() {
    let mut m = direct(WIFI);
    let mac = "02:00:00:00:00:01";
    let open = Wifi::saved(&m).unwrap();
    assert!(!open.matching(b"Office "));
    assert!(open.matching(b"Office"));
    assert!(
        open.candidate("a".into(), mac, 0, 0, 0, 2)
            .unwrap()
            .is_some()
    );
    assert!(open.candidate("a".into(), mac, 1, 0, 0, 2).is_err());
    m.get_mut(WIFI).unwrap().insert(
        "bssid".into(),
        Variant::from(vec![2u8, 0, 0, 0, 0, 1])
            .try_to_owned()
            .unwrap(),
    );
    m.insert(
        "802-11-wireless-security".into(),
        HashMap::from([("key-mgmt".into(), text("sae"))]),
    );
    let sae = Wifi::saved(&m).unwrap();
    assert!(
        sae.candidate("a".into(), mac, 1, 0, 0x400, 2)
            .unwrap()
            .is_some()
    );
    assert!(sae.candidate("a".into(), mac, 1, 0, 0x100, 2).is_err());
    assert!(sae.candidate("a".into(), mac, 0, 0, 0, 2).is_err());
    assert!(
        sae.candidate("a".into(), "02:00:00:00:00:02", 1, 0, 0x400, 2)
            .unwrap()
            .is_none()
    );
    assert!(
        sae.candidate("a".into(), "FF:FF:FF:FF:FF:FF", 1, 0, 0x400, 2)
            .is_err()
    );
    m.get_mut(WIFI)
        .unwrap()
        .insert("hidden".into(), true.into());
    assert!(Wifi::saved(&m).is_err());
}

#[test]
fn carrier_settling_only_allows_readback_for_the_same_unoccupied_device() {
    let mut network = wired();
    let mut link = Direct {
        device: network.devices[0].path.clone(),
        via: network.devices[0].name.clone(),
        wireless: false,
        primary: false,
        current: Some(SESSION.into()),
    };
    for code in [20, 110] {
        network.devices[0].state = code;
        assert!(link.settling(&network.devices));
    }
    let device = network.devices[0].clone();
    let invalid = [
        Device {
            state: 30,
            ..device.clone()
        },
        Device {
            state: 100,
            ..device.clone()
        },
        Device {
            path: LINK.into(),
            ..device.clone()
        },
        Device {
            name: "new".into(),
            ..device.clone()
        },
        Device {
            managed: false,
            ..device.clone()
        },
        Device {
            kind: 2,
            ..device.clone()
        },
        Device {
            active: SESSION.into(),
            ..device
        },
    ];
    for candidate in invalid {
        assert!(!link.settling(&[candidate]));
    }
    link.current = None;
    assert!(!link.settling(&network.devices));
}

#[test]
fn association_metadata_never_masks_a_profile_or_security_change() {
    let saved = direct(WIFI);
    let mut current = saved.clone();
    current
        .get_mut("connection")
        .unwrap()
        .insert("timestamp".into(), 7_u64.into());
    current.get_mut(WIFI).unwrap().insert(
        "seen-bssids".into(),
        Variant::from(vec!["02:00:00:00:00:01"])
            .try_to_owned()
            .unwrap(),
    );
    assert!(policy::same_runtime_profile(&saved, &current));
    assert!(policy::same_runtime_profile(&current, &saved));
    for field in ["bssid", "ssid", "cloned-mac-address"] {
        let mut changed = current.clone();
        changed
            .get_mut(WIFI)
            .unwrap()
            .insert(field.into(), text("changed"));
        assert!(!policy::same_runtime_profile(&saved, &changed));
        assert!(!policy::same_runtime_profile(&changed, &saved));
    }
    current.insert("802-11-wireless-security".into(), HashMap::new());
    assert!(!policy::same_runtime_profile(&current, &saved));
}

#[test]
fn network_level_consent_still_requires_a_reviewed_peer_at_readback() {
    let open = Wifi::saved(&direct(WIFI)).unwrap();
    let radio = |path: &str, mac| {
        open.candidate(path.into(), mac, 0, 0, 0, 2)
            .unwrap()
            .unwrap()
    };
    let first = radio("/first", "02:00:00:00:00:01");
    let second = radio("/second", "02:00:00:00:00:02");
    let mut idle = Binding {
        device: "/wlan".into(),
        udi: "device".into(),
        available: vec!["profile".into()],
        applied: None,
        wifi: vec![first, second.clone()],
        roaming: true,
    };
    assert_eq!(idle.specific(), Ok("/"));
    let mut active = Binding {
        applied: Some(7),
        wifi: vec![second.clone()],
        ..idle.clone()
    };
    assert!(active.inverse_of(&idle));
    assert!(idle.inverse_of(&active));
    active.wifi[0].rsn = 0x100;
    assert!(!active.inverse_of(&idle));
    active.wifi[0] = radio("/second", "02:00:00:00:00:03");
    assert!(!active.inverse_of(&idle));
    active.wifi[0] = second.clone();
    idle.wifi = vec![second];
    assert_eq!(idle.specific(), Ok("/"));
    idle.roaming = false;
    assert_eq!(idle.specific(), Ok("/second"));
    assert!(!active.inverse_of(&idle));
    active.roaming = false;
    assert!(active.inverse_of(&idle));
}
