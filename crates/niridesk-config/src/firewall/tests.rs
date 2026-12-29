//! In-memory service replies for choosing a firewalld zone and binding
//! mutations to its owner. These tests never run a firewall or contact a bus.

use super::{daemon::Zone, *};
use serde_json::{Value, json};

struct Peer {
    active: bool,
    owner: String,
    uid: u32,
    zones: Value,
    ports: Value,
    bindings: Value,
}

impl Default for Peer {
    fn default() -> Self {
        Self {
            active: true,
            owner: ":1.52".into(),
            uid: 0,
            zones: json!({"work":{"interfaces":["synthetic"],"sources":[]}}),
            ports: json!([["80", "tcp"]]),
            bindings: json!(["synthetic"]),
        }
    }
}

impl Monitor for Peer {
    fn actor(&self) -> u32 {
        1001
    }
    fn installed(&self, _: Tool) -> bool {
        true
    }
    fn policy(&self, name: Option<&str>) -> Result<SavedPolicy> {
        if let Some(name) = name {
            SavedPolicy::parse(
                name,
                r#"<zone><port port="443" protocol="tcp"/><service name="https"/></zone>"#,
            )
        } else {
            SavedPolicy::parse(
                "home",
                r#"<zone><port port="8080" protocol="tcp"/><service name="http"/><service name="dns"/></zone>"#,
            )
        }
    }
    fn read(&mut self, _: File) -> Result<String> {
        panic!("unexpected read")
    }
    fn query(&mut self, tool: Tool, args: &[&str]) -> Result<String> {
        if tool == Tool::Offline {
            assert!(!self.active);
            return Ok(match args {
                ["--get-default-zone"] => "home\n",
                ["--zone=home", "--list-ports"] => "8080/tcp\n",
                ["--zone=home", "--list-services"] => "http dns\n",
                _ => panic!("unexpected offline invocation"),
            }
            .into());
        }
        assert_eq!(tool, Tool::Busctl);
        assert_eq!(
            &args[..7],
            &[
                "--system",
                "--auto-start=no",
                "--allow-interactive-authorization=no",
                "--no-pager",
                "--timeout=2s",
                "--json=short",
                "call"
            ]
        );
        let saved = args[9] == "org.fedoraproject.FirewallD1.config.zone";
        let (signature, value) = match args[10] {
            "NameHasOwner" => ("b", json!(self.active)),
            "GetNameOwner" => ("s", json!(self.owner)),
            "GetConnectionUnixUser" => ("u", json!(self.uid)),
            "getActiveZones" => ("a{sa{sas}}", self.zones.clone()),
            "getDefaultZone" => ("s", json!("public")),
            "getZoneByName" => ("o", json!("/org/fedoraproject/FirewallD1/config/zone/3")),
            "getPorts" if saved => ("a(ss)", json!([["443", "tcp"]])),
            "getServices" if saved => ("as", json!(["https"])),
            "getInterfaces" if saved => ("as", self.bindings.clone()),
            "getSources" if saved => ("as", json!([])),
            "getPorts" => ("aas", self.ports.clone()),
            "getServices" => ("as", json!(["http"])),
            _ => panic!("unexpected D-Bus invocation"),
        };
        if args[7] != "org.freedesktop.DBus" {
            assert!(self.active);
            assert_eq!(args[7], self.owner);
        }
        Ok(json!({"type":signature,"data":[value]}).to_string())
    }
}

fn action(name: &str, permanent: bool, add: bool, key: &str) -> Action {
    Action::Zone {
        zone: name.into(),
        permanent,
        add,
        key: key.to_owned(),
    }
}

#[test]
fn ufw_inverse_keeps_order_family_and_rejects_overlaps_and_comments() {
    let mut view = ufw::Ufw {
        enabled: true,
        ipv4: vec!["allow tcp 80 0.0.0.0/0 any 0.0.0.0/0 in".into()],
        ipv6: Some(vec![
            "allow tcp 80 ::/0 any ::/0 in".into(),
            "deny udp 81:99 ::/0 any ::/0 in comment=6578616d706c65".into(),
        ]),
        issue: None,
    };
    let before = view.clone();
    let rule = |port: &str, allow, add, insert| Action::Ufw {
        v6: true,
        port: Port::parse(port).unwrap(),
        allow,
        add,
        insert,
    };
    assert!(view.edit(&rule("81-99/udp", false, false, None)).is_err());
    assert!(view.edit(&rule("99/udp", true, true, None)).is_err());
    let remove = view.edit(&rule("80/tcp", true, false, None)).unwrap();
    assert_eq!(
        remove.arguments(),
        &[
            "delete", "allow", "in", "proto", "tcp", "from", "::/0", "to", "any", "port", "80"
        ]
    );
    assert!(view.edit(&rule("80/tcp", true, true, Some(1))).is_err());
    let restore = view.edit(&rule("80/tcp", true, true, Some(2))).unwrap();
    assert_eq!(
        restore.arguments(),
        &[
            "insert", "2", "allow", "in", "proto", "tcp", "from", "::/0", "to", "any", "port", "80"
        ]
    );
    assert!(before == view);
    let report = "Status: active\n\nTo Action From\n-- ------ ----\n[ 1] 80/tcp ALLOW IN Anywhere\n[ 2] 80/tcp (v6) ALLOW IN Anywhere (v6)\n[ 3] 81:99/udp (v6) DENY IN Anywhere (v6) # example\n";
    assert!(view.check_runtime(report).is_ok());
    for drift in [
        report.replace("DENY", "ALLOW"),
        report.replace("81:99/udp", "81:100/udp"),
        report.replace("(v6)", ""),
    ] {
        assert!(view.check_runtime(&drift).is_err());
    }
}

#[test]
fn stop_refuses_a_runtime_difference_or_a_temporary_binding() {
    let mut peer = Peer::default();
    let mut zone = Zone::read(&mut peer, true).unwrap();
    assert!(zone.live.is_none());
    zone.authorize(&mut peer).unwrap();
    assert_eq!(zone.verify_stop(&mut peer), Err(Issue::Protected));
    zone.live = Some(zone.saved.clone());
    assert!(zone.verify_stop(&mut peer).is_ok());
    peer.bindings = json!([]);
    assert_eq!(zone.verify_stop(&mut peer), Err(Issue::Protected));
    peer.bindings = json!(["different"]);
    assert_eq!(zone.verify_stop(&mut peer), Err(Issue::Protected));
}

#[test]
fn sole_active_zone_is_not_the_default_or_the_offline_configuration() {
    let mut peer = Peer::default();
    let mut zone = Zone::read(&mut peer, true).unwrap();
    assert!(zone.live.is_none());
    zone.authorize(&mut peer).unwrap();
    assert_eq!(zone.name, "work");
    assert!(!zone.stamp().unwrap().contains("synthetic"));
    let old = zone.clone();
    assert!(zone.edit(&action("work", false, true, "81/tcp")).is_err());
    let add = zone
        .edit(&action("work", false, true, "3000-3100/udp"))
        .unwrap();
    assert_eq!(add.tool(), Tool::Busctl);
    assert_eq!(
        &add.arguments()[7..],
        &[
            ":1.52",
            "/org/fedoraproject/FirewallD1",
            "org.fedoraproject.FirewallD1.zone",
            "addPort",
            "sssi",
            "work",
            "3000-3100",
            "udp",
            "0"
        ]
    );
    assert_eq!(zone.saved, old.saved);
    assert!(zone.edit(&action("work", false, true, "3100/udp")).is_err());
    let remove = zone
        .edit(&action("work", false, false, "3000-3100/udp"))
        .unwrap();
    assert_eq!(
        &remove.arguments()[10..],
        &["removePort", "sss", "work", "3000-3100", "udp"]
    );
    assert!(zone == old);
    let remove = zone
        .edit(&action("work", true, false, "service:https"))
        .unwrap();
    assert_eq!(
        &remove.arguments()[8..],
        &[
            "/org/fedoraproject/FirewallD1/config/zone/3",
            "org.fedoraproject.FirewallD1.config.zone",
            "removeService",
            "s",
            "https"
        ]
    );
    assert_eq!(zone.live, old.live);
    let add = zone
        .edit(&action("work", true, true, "service:https"))
        .unwrap();
    assert_eq!(&add.arguments()[10..], &["addService", "s", "https"]);
    assert!(zone == old);
    assert!(
        zone.edit(&action("public", false, true, "123/tcp"))
            .is_err()
    );
    peer.zones = json!({});
    assert_eq!(Zone::read(&mut peer, true).unwrap().name, "public");
    peer.active = false;
    let mut offline = Zone::read(&mut peer, false).unwrap();
    assert!(offline.live.is_none());
    assert!(
        offline
            .edit(&action("home", false, true, "53/tcp"))
            .is_err()
    );
    let cmd = offline.edit(&action("home", true, true, "53/tcp")).unwrap();
    assert_eq!(cmd.tool(), Tool::Offline);
    assert_eq!(cmd.arguments(), &["--zone=home", "--add-port=53/tcp"]);
}

#[test]
fn refuse_ambiguous_zones_rebound_connections_and_untrusted_or_replaced_owners() {
    let mut peer = Peer::default();
    let zone = Zone::read(&mut peer, true).unwrap();
    peer.zones = json!({"work":{"interfaces":["second"]}});
    assert_eq!(zone.verify(&mut peer), Err(Issue::Stale));
    for zones in [
        json!({"a":{},"b":{}}),
        json!({"x":{"interfaces":[]}}),
        json!({"x":{"interfaces":[null]}}),
        json!({"--foo":{"sources":["entry"]}}),
    ] {
        peer.zones = zones;
        assert!(Zone::read(&mut peer, true).is_err())
    }
    let mut peer = Peer {
        owner: ":1.53".into(),
        ..Peer::default()
    };
    assert_eq!(zone.verify(&mut peer), Err(Issue::Stale));
    peer.uid = 1001;
    assert!(Zone::read(&mut peer, true).is_err());
    peer.uid = 0;
    assert!(Zone::read(&mut peer, false).is_err());
    for ports in [
        json!([["1", "tcp"], ["1", "tcp"]]),
        json!([["65536", "udp"]]),
        json!([["3", "sctp"]]),
        json!([["443", "tcp", null]]),
    ] {
        peer.ports = ports;
        assert!(
            Zone::read(&mut peer, true)
                .unwrap()
                .authorize(&mut peer)
                .is_err()
        )
    }
}

#[test]
fn bounded_wire_has_no_opaque_command_or_index_only_deletion() {
    let version = crate::proof::content("fixture", Some("synthetic"));
    let port = Port::parse("100-120/tcp").unwrap();
    let rule = |add, insert| Action::Ufw {
        v6: true,
        allow: false,
        add,
        port,
        insert,
    };
    for change in [
        rule(true, Some(3)),
        rule(false, None),
        Action::EnableUfw(false),
        action("work", true, false, "service:dns"),
        action("home", false, true, "65535/udp"),
    ] {
        let request = Request::new(1001, change, &version).unwrap();
        assert_eq!(Request::parse(&request.arguments()), Some(request.clone()));
        for (index, invalid) in [
            (0, "service-v1"),
            (1, "reload"),
            (2, "--help"),
            (3, "80/tcp\n"),
            (4, "unbound"),
            (5, "0.0.bogus"),
            (1, "remove-deny-2"),
        ] {
            let mut args = request.arguments();
            args[index] = invalid.into();
            assert!(Request::parse(&args).is_none())
        }
    }
    for change in [
        rule(true, Some(0)),
        rule(false, Some(1)),
        rule(true, Some(2049)),
        action("--work", true, true, "service:https"),
        action("work", true, true, "service:../x"),
    ] {
        assert_eq!(Request::new(1001, change, &version), Err(Issue::Invalid))
    }
    for key in [
        "1-1/tcp",
        "0/tcp",
        "3-1/tcp",
        "01/tcp",
        "65536/udp",
        "+5/udp",
        "53/TCP",
        "1/tcp extra",
    ] {
        assert!(Port::parse(key).is_none())
    }
}
