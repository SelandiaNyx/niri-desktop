//! Deterministic profile fixtures. Every object is in memory and the
//! transaction fake cannot contact an interface, manager or login service.

use super::*;
use model::{Active, Device};
use policy::{Access, from_settings};
use std::collections::HashMap;
use zbus::{OwnedVariant, Variant};

mod transactions;

pub(super) const ID: &str = "88888888-7777-4666-8555-111111111111";
pub(super) const BASE_ID: &str = "99999999-7777-4666-8555-111111111111";
pub(super) const BASE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/9";
pub(super) const SESSION: &str = "/org/freedesktop/NetworkManager/ActiveConnection/10";
pub(super) const PROFILE: &str = "/org/freedesktop/NetworkManager/Settings/33";
pub(super) const BASE_PROFILE: &str = "/org/freedesktop/NetworkManager/Settings/34";
pub(super) const DEVICE: &str = "/org/freedesktop/NetworkManager/Devices/1";
pub(super) const LINK: &str = "/org/freedesktop/NetworkManager/Devices/2";

pub(super) fn text(v: &str) -> OwnedVariant {
    Variant::from(v).try_to_owned().unwrap()
}

pub(super) fn map(kind: &str) -> NmSettingsMap {
    let mut obj = HashMap::from([
        (
            "connection".into(),
            HashMap::from([
                ("type".into(), text(kind)),
                ("id".into(), text("Shared label")),
                ("uuid".into(), text(ID)),
                ("autoconnect".into(), false.into()),
            ]),
        ),
        (kind.into(), HashMap::new()),
        (
            "ipv4".into(),
            HashMap::from([("route-metric".into(), OwnedVariant::from(43_i64))]),
        ),
        (
            "custom".into(),
            HashMap::from([("annotation".into(), text("untouched"))]),
        ),
    ]);
    if kind == "vpn" {
        obj.get_mut(kind).unwrap().insert(
            "service-type".into(),
            text("org.freedesktop.NetworkManager.openvpn"),
        );
    }
    if kind == "wireguard" {
        obj.get_mut("connection")
            .unwrap()
            .insert("interface-name".into(), text("private-test"));
        obj.get_mut(kind)
            .unwrap()
            .insert("private-key-flags".into(), OwnedVariant::from(1u32));
    }
    obj
}

pub(super) fn access() -> Access {
    Access {
        actor: Some("fixture-user".into()),
        supported: true,
        rights: HashMap::from([
            (
                "org.freedesktop.NetworkManager.settings.modify.system".into(),
                "auth".into(),
            ),
            (
                "org.freedesktop.NetworkManager.network-control".into(),
                "yes".into(),
            ),
        ]),
    }
}

pub(super) fn network(kind: &str, live: bool) -> Network {
    let mut graph = Network {
        enabled: true,
        primary: BASE.into(),
        active: vec![Active {
            path: BASE.into(),
            profile: BASE_PROFILE.into(),
            uuid: BASE_ID.into(),
            kind: "802-3-ethernet".into(),
            name: "Shared label".into(),
            state: 2,
            devices: vec![DEVICE.into()],
            vpn: false,
            controller: "/".into(),
            specific: "/".into(),
            default4: true,
            default6: false,
        }],
        devices: vec![Device {
            path: DEVICE.into(),
            kind: 1,
            managed: true,
            state: 100,
            active: BASE.into(),
            name: "uplink".into(),
        }],
    };
    if live {
        let vpn = kind == "vpn";
        if !vpn {
            graph.devices.push(Device {
                path: LINK.into(),
                name: "private-test".into(),
                kind: 29,
                state: 100,
                managed: true,
                active: SESSION.into(),
            });
        }
        graph.active.push(Active {
            path: SESSION.into(),
            profile: PROFILE.into(),
            uuid: ID.into(),
            kind: kind.into(),
            name: "Shared label".into(),
            state: 2,
            devices: vec![if vpn { DEVICE } else { LINK }.into()],
            vpn,
            controller: "/".into(),
            specific: if vpn { BASE } else { "/" }.into(),
            default4: false,
            default6: false,
        });
    }
    graph.validate().unwrap();
    graph
}

fn id() -> Identity {
    Identity {
        bus: "unique bus".into(),
        owner: ":1.123".into(),
        profile: PROFILE.into(),
        version: 9,
        interface: None,
    }
}

fn row(map: &NmSettingsMap, kind: &str, live: bool) -> Profile {
    from_settings(id(), Arc::new(network(kind, live)), &access(), false, map).unwrap()
}

#[test]
fn legal_name_collisions_are_not_identity_and_uuid_conflicts_are_refused() {
    let mut graph = network("vpn", true);
    assert_eq!(graph.active[0].name, graph.active[1].name);
    assert_eq!(graph.activity(PROFILE, ID).unwrap().unwrap().path, SESSION);
    assert!(graph.activity(BASE_PROFILE, ID).is_err());
    assert!(graph.activity(PROFILE, BASE_ID).is_err());
    graph.active[1].uuid = BASE_ID.to_uppercase();
    assert_eq!(graph.validate(), Err(Issue::Incomplete));
    let mut graph = network("vpn", true);
    graph.active[1].profile = BASE_PROFILE.into();
    assert_eq!(graph.validate(), Err(Issue::Incomplete));
    graph.active[1].profile = PROFILE.into();
    graph.active[1].vpn = false;
    assert_eq!(graph.validate(), Err(Issue::Incomplete));
}

#[test]
fn ordinary_profiles_are_never_tunnels_vpn_plugins_have_no_auto_switch() {
    for kind in [
        "802-3-ethernet",
        "802-11-wireless",
        "tun",
        "ip-tunnel",
        "bridge",
        "loopback",
    ] {
        let item = row(&map(kind), kind, false);
        assert!(!item.summary.is_vpn_or_tunnel);
        assert!(item.restriction(Action::Connect).is_some());
        assert_eq!(
            item.restriction(Action::Automatic(true)).is_none(),
            matches!(kind, "802-3-ethernet" | "802-11-wireless")
        );
    }
    let item = row(&map("vpn"), "vpn", false);
    assert_eq!(
        item.restriction(Action::Automatic(true)),
        Some(Issue::VpnPolicy)
    );
    assert_eq!(item.restriction(Action::Connect), None);
}

#[test]
fn secret_keys_ambiguous_profiles_and_controller_links_are_never_echoed() {
    let mut settings = map("wireguard");
    assert_eq!(
        row(&settings, "wireguard", false).restriction(Action::Automatic(true)),
        None
    );
    for key in [
        "private-key",
        "preshared-key",
        "password",
        "PSK",
        "secrets",
        "wep-key2",
    ] {
        settings
            .get_mut("wireguard")
            .unwrap()
            .insert(key.into(), true.into());
        assert_eq!(
            row(&settings, "wireguard", false).blocked,
            Some(Issue::Complex)
        );
        assert_eq!(policy::patch(&mut settings, true), Err(Issue::Complex));
        settings.get_mut("wireguard").unwrap().remove(key);
    }
    let peers = vec![HashMap::from([
        ("public-key", text("metadata")),
        ("preshared-key", true.into()),
    ])];
    settings
        .get_mut("wireguard")
        .unwrap()
        .insert("peers".into(), Variant::from(peers).try_to_owned().unwrap());
    assert_eq!(policy::patch(&mut settings, true), Err(Issue::Complex));
    for key in [
        "controller",
        "port-type",
        "master",
        "slave-type",
        "multi-connect",
        "secondaries",
    ] {
        let mut map = map("802-3-ethernet");
        map.get_mut("connection")
            .unwrap()
            .insert(key.into(), text("other"));
        assert_eq!(
            row(&map, "802-3-ethernet", false).blocked,
            Some(Issue::Complex)
        );
    }
}

#[test]
fn permissions_unsaved_profiles_and_unsupported_revisions_are_visible_but_blocked() {
    let map = map("wireguard");
    let net = Arc::new(network("wireguard", false));
    let mut rights = access();
    let transient = from_settings(id(), net.clone(), &rights, true, &map).unwrap();
    assert_eq!(transient.restriction(Action::Connect), Some(Issue::Unsaved));
    rights.rights.clear();
    let denied = from_settings(id(), net.clone(), &rights, false, &map).unwrap();
    assert_eq!(denied.restriction(Action::Connect), Some(Issue::Permission));
    assert_eq!(
        denied.restriction(Action::Automatic(true)),
        Some(Issue::Permission)
    );
    rights.supported = false;
    let old = from_settings(id(), net, &rights, false, &map).unwrap();
    assert_eq!(
        old.restriction(Action::Automatic(true)),
        Some(Issue::Unsupported)
    );
}

#[test]
fn active_path_is_required_and_a_managed_nic_cannot_be_reused_for_a_tunnel() {
    let mut profile = row(&map("wireguard"), "wireguard", true);
    assert_eq!(profile.restriction(Action::Disconnect), None);
    Arc::make_mut(&mut profile.network).devices[1].managed = false;
    assert_eq!(
        profile.restriction(Action::Disconnect),
        Some(Issue::DeviceSelection)
    );
    let mut profile = row(&map("wireguard"), "wireguard", false);
    profile.identity.interface = Some("uplink".into());
    assert_eq!(
        profile.restriction(Action::Automatic(true)),
        Some(Issue::DeviceSelection)
    );
    assert_eq!(
        profile.restriction(Action::Connect),
        Some(Issue::DeviceSelection)
    );
    profile.identity.interface = None;
    assert_eq!(
        profile.restriction(Action::Automatic(true)),
        Some(Issue::DeviceSelection)
    );
    let mut profile = row(&map("vpn"), "vpn", true);
    Arc::make_mut(&mut profile.network).active[1].specific = "/".into();
    assert_eq!(
        profile.restriction(Action::Disconnect),
        Some(Issue::Protected)
    );
    Arc::make_mut(&mut profile.network).active[1].state = 3;
    assert_eq!(
        profile.restriction(Action::Disconnect),
        Some(Issue::Transition)
    );
}

#[test]
fn restricted_profiles_require_actual_membership_and_the_matching_modify_permission() {
    const OWN: &str = "org.freedesktop.NetworkManager.settings.modify.own";
    let net = Arc::new(network("wireguard", false));
    let profile = |rights: &Access, entries: Vec<&str>| {
        let mut settings = map("wireguard");
        settings.get_mut("connection").unwrap().insert(
            "permissions".into(),
            Variant::from(entries).try_to_owned().unwrap(),
        );
        from_settings(id(), net.clone(), rights, false, &settings)
    };
    let mut rights = access();
    let automatic = Action::Automatic(true);
    // A system permission cannot grant access to another user's profile.
    for acl in [vec!["user:foreign:"], vec!["user:foreign:", "user:other:"]] {
        assert_eq!(profile(&rights, acl).err(), Some(Issue::Permission));
    }
    for acl in [
        vec!["user:fixture-user:", "user:fixture-user"],
        vec!["user:fixture-user:", "group:foreign:"],
        vec!["user:fixture-user:extra"],
        vec!["user::"],
        vec!["user:fixture-user:\n"],
    ] {
        assert_eq!(profile(&rights, acl).err(), Some(Issue::Incomplete));
    }
    let mine = profile(&rights, vec!["user:fixture-user:"]).unwrap();
    assert!(!mine.shared());
    assert_eq!(mine.restriction(automatic), Some(Issue::Permission));
    assert_eq!(mine.restriction(Action::Connect), None);
    let shared = vec!["user:foreign:", "user:fixture-user:"];
    let several = profile(&rights, shared.clone()).unwrap();
    assert!(several.shared());
    assert_eq!(several.restriction(automatic), None);
    rights.rights.clear();
    rights.rights.insert(OWN.into(), "auth".into());
    let mine = profile(&rights, vec!["user:fixture-user"]).unwrap();
    assert_eq!(mine.restriction(automatic), None);
    for users in [Vec::new(), shared] {
        assert_eq!(
            profile(&rights, users).unwrap().restriction(automatic),
            Some(Issue::Permission)
        );
    }
    rights.actor = None;
    assert_eq!(
        profile(&rights, vec!["user:fixture-user:"]).err(),
        Some(Issue::Session)
    );
    assert_eq!(
        profile(&rights, vec![]).unwrap().restriction(automatic),
        Some(Issue::Session)
    );
}

#[test]
fn wireguard_requires_its_own_netdev_without_plugin_or_base_specific_object() {
    let mut profile = row(&map("wireguard"), "wireguard", true);
    Arc::make_mut(&mut profile.network).active[1].specific = BASE.into();
    assert_eq!(
        profile.restriction(Action::Disconnect),
        Some(Issue::DeviceSelection)
    );
    Arc::make_mut(&mut profile.network).active[1].specific = "/".into();
    Arc::make_mut(&mut profile.network).active[1].vpn = true;
    assert_eq!(
        profile.restriction(Action::Disconnect),
        Some(Issue::DeviceSelection)
    );
}
