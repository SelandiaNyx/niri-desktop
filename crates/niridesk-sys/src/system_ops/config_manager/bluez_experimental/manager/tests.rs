//! Captured systemd property shapes with synthetic values. The optional
//! wire test addresses a fake manager on a fresh private session bus only.

use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const PROGRAM: &str = "/usr/lib/bluetooth/bluetoothd";
const OBJECT: &str = "/org/niridesk/fixture/unit/bluetooth";
const NAME: &str = "org.niridesk.PrivateManagerFixture";

fn start() -> Vec<Command> {
    vec![(
        PROGRAM.into(),
        vec![PROGRAM.into()],
        false,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
    )]
}

fn expected(pid: Option<u32>) -> Service {
    Service {
        pid,
        command: PROGRAM,
        installation: "synthetic".into(),
    }
}

fn unit() -> Unit {
    Unit {
        name: UNIT.into(),
        loaded: "loaded".into(),
        active: "active".into(),
        fragment: VENDOR.into(),
        overrides: vec![],
        reload: false,
        main: 34,
        start: start(),
    }
}

#[test]
fn standard_stopped_and_running_have_distinct_required_proofs() {
    let live = expected(Some(34));
    let stopped = expected(None);
    assert!(matches(&stopped, None));
    assert!(!matches(&live, None));
    let mut data = unit();
    assert!(matches(&live, Some(&data)));
    assert!(!matches(&stopped, Some(&data)));
    data.active = "inactive".into();
    assert!(!matches(&stopped, Some(&data)));
    data.main = 0;
    assert!(matches(&stopped, Some(&data)));
    assert!(!matches(&live, Some(&data)));
    for data in [
        Unit {
            loaded: "masked".into(),
            ..unit()
        },
        Unit {
            fragment: "/etc/systemd/system/bluetooth.service".into(),
            ..unit()
        },
        Unit {
            overrides: vec!["local.conf".into()],
            ..unit()
        },
        Unit {
            reload: true,
            ..unit()
        },
        Unit {
            active: "activating".into(),
            ..unit()
        },
        Unit { main: 42, ..unit() },
        Unit {
            start: vec![],
            ..unit()
        },
        Unit {
            start: [start(), start()].concat(),
            ..unit()
        },
    ] {
        assert!(!matches(&live, Some(&data)));
    }
    for arg in ["--configfile=/other", "-E", "--experimental", "-f", ""] {
        let mut data = unit();
        data.start[0].1.push(arg.into());
        assert!(!matches(&live, Some(&data)));
    }
    let vendor = "/usr/lib/systemd/system".to_owned();
    assert!(!standard_search(&[]));
    assert!(standard_search(&[
        "/etc/systemd/system".into(),
        vendor.clone()
    ]));
    assert!(!standard_search(&["/other".into(), vendor]));
}

struct Manager(Arc<AtomicBool>);
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.systemd1")]
enum LookupError {
    NoSuchUnit(String),
}

#[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
impl Manager {
    #[zbus(property)]
    fn unit_path(&self) -> Vec<String> {
        vec!["/usr/lib/systemd/system".into()]
    }
    fn get_unit(&self, name: &str) -> Result<OwnedObjectPath, LookupError> {
        assert_eq!(name, UNIT);
        if self.0.load(Ordering::Acquire) {
            Ok(OwnedObjectPath::try_from(OBJECT).unwrap())
        } else {
            Err(LookupError::NoSuchUnit("unloaded".into()))
        }
    }
}

struct Properties;
#[zbus::interface(name = "org.freedesktop.systemd1.Unit")]
impl Properties {
    #[zbus(property)]
    fn id(&self) -> &str {
        UNIT
    }
    #[zbus(property)]
    fn load_state(&self) -> &str {
        "loaded"
    }
    #[zbus(property)]
    fn active_state(&self) -> &str {
        "active"
    }
    #[zbus(property)]
    fn fragment_path(&self) -> &str {
        VENDOR
    }
    #[zbus(property)]
    fn drop_in_paths(&self) -> Vec<String> {
        vec![]
    }
    #[zbus(property)]
    fn need_daemon_reload(&self) -> bool {
        false
    }
}

struct ServiceProperties;
#[zbus::interface(name = "org.freedesktop.systemd1.Service")]
impl ServiceProperties {
    #[zbus(property, name = "MainPID")]
    fn main_pid(&self) -> u32 {
        34
    }
    #[zbus(property)]
    fn exec_start(&self) -> Vec<Command> {
        start()
    }
}

#[tokio::test]
#[ignore = "requires isolated dbus-run-session and NIRIDESK_PRIVATE_PERIPHERAL_TEST=1"]
async fn private_bluez_manager_getunit_and_exact_execstart_wire() {
    assert_eq!(
        std::env::var("NIRIDESK_PRIVATE_PERIPHERAL_TEST").as_deref(),
        Ok("1")
    );
    let bus = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    assert!(bus.starts_with("unix:"));
    let active = Arc::new(AtomicBool::new(false));
    tokio::time::timeout(Duration::from_secs(4), async {
        let server = zbus::connection::Builder::address(bus.as_str())
            .serve_at(MANAGER_PATH, Manager(active.clone()))
            .serve_at(OBJECT, Properties)
            .serve_at(OBJECT, ServiceProperties)
            .build()
            .await
            .unwrap();
        server.request_name(NAME).await.unwrap();
        let conn = zbus::Connection::session().await.unwrap();
        let manager = passive::Service::existing(&conn, NAME).await.unwrap();
        assert!(loaded(&manager).await.unwrap().is_none());
        active.store(true, Ordering::Release);
        let unit = loaded(&manager).await.unwrap().unwrap();
        assert!(matches(&expected(Some(34)), Some(&unit)));
        assert!(!matches(&expected(None), Some(&unit)));
        manager.verify().await.unwrap();
    })
    .await
    .unwrap();
}
