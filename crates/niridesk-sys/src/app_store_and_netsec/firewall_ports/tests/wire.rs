//! Optional wire-format check for firewalld observation. Only an explicit
//! isolated fixture bus may be used. All manager records are synthetic.
//! There are no write handlers, service controls or real firewall clients.

use niridesk_config::firewall::{self, Action, File, Inspection, Issue, Monitor, Rules, Tool};
use std::{collections::HashMap, process::Command, time::Duration};

const ROOT: &str = "/org/fedoraproject/FirewallD1";
const CONFIG: &str = "/org/fedoraproject/FirewallD1/config";
const OBJECT: &str = "/org/fedoraproject/FirewallD1/config/zone/2";
const NAME: &str = "org.fedoraproject.FirewallD1";

struct Live;
#[zbus::interface(name = "org.fedoraproject.FirewallD1.zone")]
impl Live {
    #[zbus(name = "getActiveZones")]
    fn bindings(&self) -> HashMap<String, HashMap<String, Vec<String>>> {
        HashMap::from([(
            "synthetic".into(),
            HashMap::from([
                ("interfaces".into(), vec!["iface".into()]),
                ("sources".into(), vec![]),
            ]),
        )])
    }
    #[zbus(name = "getPorts")]
    fn ports(&self, zone: &str) -> Vec<Vec<String>> {
        assert_eq!(zone, "synthetic");
        vec![vec!["4500".into(), "udp".into()]]
    }
    #[zbus(name = "getServices")]
    fn services(&self, zone: &str) -> Vec<String> {
        assert_eq!(zone, "synthetic");
        vec!["dhcpv6-client".into()]
    }
}

struct Config;
#[zbus::interface(name = "org.fedoraproject.FirewallD1.config")]
impl Config {
    #[zbus(name = "getZoneByName")]
    fn zone(&self, zone: &str) -> zbus::OwnedObjectPath {
        assert_eq!(zone, "synthetic");
        OBJECT.try_into().unwrap()
    }
}

struct Saved;
#[zbus::interface(name = "org.fedoraproject.FirewallD1.config.zone")]
impl Saved {
    #[zbus(name = "getPorts")]
    fn ports(&self) -> Vec<(String, String)> {
        vec![("3200-3210".into(), "tcp".into())]
    }
    #[zbus(name = "getServices")]
    fn services(&self) -> Vec<String> {
        vec!["https".into()]
    }
}

struct Client {
    socket: String,
    pretend_root: bool,
}

impl Monitor for Client {
    fn actor(&self) -> u32 {
        1001
    }
    fn installed(&self, tool: Tool) -> bool {
        tool == Tool::Daemon
    }
    fn policy(&self, name: Option<&str>) -> firewall::Result<firewall::SavedPolicy> {
        assert_eq!(name, Some("synthetic"));
        firewall::SavedPolicy::parse(
            "synthetic",
            r#"<zone><port port="3200-3210" protocol="tcp"/><service name="https"/></zone>"#,
        )
    }
    fn read(&mut self, _: File) -> firewall::Result<String> {
        panic!("unexpected I/O")
    }
    fn query(&mut self, tool: Tool, args: &[&str]) -> firewall::Result<String> {
        if tool == Tool::Systemctl {
            assert_eq!(args[0], "show");
            return Ok(args[5..].iter().map(|name|if *name=="firewalld.service" {
                format!("Id={name}\nLoadState=loaded\nActiveState=active\nUnitFileState=enabled\nJob=\nStateChangeTimestampMonotonic=123\nInvocationID=00ffeedd1122334400ffeedd11223344\n")
            }else{
                format!("Id={name}\nLoadState=not-found\nActiveState=inactive\nUnitFileState=\nJob=\n")
            }).collect::<Vec<_>>().join("\n"));
        }
        assert_eq!(tool, Tool::Busctl);
        assert_eq!(args[0], "--system");
        assert_eq!(args[1], "--auto-start=no");
        assert_eq!(args[6], "call");
        assert!(matches!(
            args[10],
            "GetConnectionUnixUser"
                | "GetNameOwner"
                | "NameHasOwner"
                | "getActiveZones"
                | "getZoneByName"
                | "getPorts"
                | "getServices"
        ));
        if self.pretend_root && args[10] == "GetConnectionUnixUser" {
            // Only this synthetic run bypasses the user-owned fixture.
            return Ok(r#"{"type":"u","data":[0]}"#.into());
        }
        let mut child = Command::new("/usr/bin/busctl");
        child
            .env_clear()
            .current_dir("/")
            .env("LC_ALL", "C")
            .arg(format!("--address={}", self.socket))
            .args(&args[1..]);
        let result = crate::polkit::run_command_output_bounded_sync(
            child,
            Duration::from_secs(3),
            64 * 1024,
            "firewall fixture",
        )
        .unwrap();
        assert!(
            result.status.success() && result.stderr.is_empty(),
            "fixture method {}",
            args[10]
        );
        Ok(String::from_utf8(result.stdout).unwrap())
    }
}

#[tokio::test]
#[ignore = "requires the dedicated synthetic firewall Unix bus"]
async fn isolated_zone_replies_preserve_both_scopes_and_unique_owner() {
    let socket = std::env::var("NIRIDESK_FW_FIXTURE_BUS").unwrap();
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap();
    assert!(runtime.starts_with('/'));
    assert_eq!(socket, format!("unix:path={runtime}/fw-fixture/bus"));
    assert!(!socket.contains([';', ',']));
    for key in ["DBUS_SESSION_BUS_ADDRESS", "DBUS_SYSTEM_BUS_ADDRESS"] {
        assert_ne!(std::env::var(key).ok().as_ref(), Some(&socket))
    }
    tokio::time::timeout(Duration::from_secs(12), async {
        let server = zbus::connection::Builder::address(socket.as_str())
            .serve_at(ROOT, Live)
            .serve_at(CONFIG, Config)
            .serve_at(OBJECT, Saved)
            .build()
            .await
            .unwrap();
        server.request_name(NAME).await.unwrap();
        let owner = server.unique_name().unwrap().to_string();
        tokio::task::spawn_blocking(move || {
            let mut client = Client {
                socket,
                pretend_root: false,
            };
            let state = firewall::managers(&mut client).unwrap();
            assert!(matches!(
                Inspection::read(&mut client, state.clone()),
                Err(Issue::Protected)
            ));
            client.pretend_root = true;
            let mut result = Inspection::read(&mut client, state).unwrap();
            assert!(matches!(&result.rules,Rules::Firewalld(z) if z.live.is_none()));
            result.verify_runtime(&mut client).unwrap();
            let Rules::Firewalld(zone) = &result.rules else {
                panic!("expected a zone")
            };
            assert_eq!(zone.name, "synthetic");
            assert_eq!(
                zone.live.as_ref().unwrap(),
                &["4500/udp", "service:dhcpv6-client"]
            );
            assert_eq!(zone.saved, ["3200-3210/tcp", "service:https"]);
            let (recipe, _) = result
                .action(&Action::Zone {
                    zone: "synthetic".into(),
                    permanent: false,
                    add: true,
                    key: "14000/tcp".into(),
                })
                .unwrap();
            assert_eq!(&recipe.arguments()[7], &owner);
            assert_eq!(&recipe.arguments()[10], "addPort");
            // The recipe is deliberately not executed.
        })
        .await
        .unwrap();
        drop(server);
    })
    .await
    .unwrap();
    eprintln!("FIREWALL_SYNTHETIC_DBUS_COMPLETED");
}
