//! Synthetic wire values. The opt-in D-Bus integration test is confined to
//! a private session and uses an unprivileged fixture name, never login1.

use super::*;

#[test]
fn missing_external_and_unknown_inhibitors_do_not_become_policy_defaults() {
    assert_eq!(
        Loaded::from_property(Key::External, Some("")),
        Loaded::InheritLid
    );
    for (key, raw) in [
        (Key::Lid, Some("")),
        (Key::External, None),
        (Key::Power, Some("vendor")),
        (Key::Docked, None),
        (Key::LongPress, Some("suspend ")),
    ] {
        assert_eq!(Loaded::from_property(key, raw), Loaded::Unknown);
    }
    for raw in [
        None,
        Some("handle-power-key:x"),
        Some("sleep::shutdown"),
        Some("handle-lid"),
    ] {
        assert!(Inhibitors::parse(raw).is_none());
    }
    assert_eq!(Inhibitors::parse(Some("")), Some(Inhibitors::default()));
    assert_eq!(
        Inhibitors::parse(Some("idle:handle-power-key:handle-lid-switch:sleep")),
        Some(Inhibitors {
            power: true,
            lid: true,
            sleep: true,
            shutdown: false
        })
    );
}

struct Fixture;
#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Fixture {
    #[zbus(property)]
    fn handle_power_key(&self) -> &str {
        "poweroff"
    }
    #[zbus(property)]
    fn handle_lid_switch(&self) -> &str {
        "lock"
    }
    #[zbus(property)]
    fn handle_lid_switch_external_power(&self) -> &str {
        ""
    }
    #[zbus(property)]
    fn handle_lid_switch_docked(&self) -> &str {
        "ignore"
    }
    #[zbus(property)]
    fn block_inhibited(&self) -> &str {
        "shutdown:handle-lid-switch"
    }
    #[zbus(property)]
    fn delay_inhibited(&self) -> &str {
        "sleep"
    }
}

const INIT_FIXTURE: &str = "org.niridesk.PrivateLoginManager";
const UNIT_PATH: &str = "/org/niridesk/PrivateLoginManager/unit";
struct Manager;
#[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
impl Manager {
    fn get_unit(&self, unit: &str) -> zbus::OwnedObjectPath {
        assert_eq!(unit, "systemd-logind.service");
        zbus::OwnedObjectPath::try_from(UNIT_PATH).unwrap()
    }
}
struct Unit;
#[zbus::interface(name = "org.freedesktop.systemd1.Unit")]
impl Unit {
    #[zbus(property)]
    fn id(&self) -> &str {
        "systemd-logind.service"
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
        "/usr/lib/systemd/system/systemd-logind.service"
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
struct Service;
#[zbus::interface(name = "org.freedesktop.systemd1.Service")]
impl Service {
    #[zbus(property, name = "MainPID")]
    fn main_pid(&self) -> u32 {
        std::process::id()
    }
}

#[tokio::test]
#[ignore = "requires isolated dbus-run-session and NIRIDESK_PRIVATE_LOGIN_TEST=1"]
async fn private_login_power_properties_require_the_expected_owner() {
    assert_eq!(
        std::env::var("NIRIDESK_PRIVATE_LOGIN_TEST").as_deref(),
        Ok("1")
    );
    let bus = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    assert!(bus.starts_with("unix:"));
    const NAME: &str = "org.niridesk.PrivateLoginFixture";
    tokio::time::timeout(Duration::from_secs(5), async {
        let conn = Connection::session().await.unwrap();
        let uid = niridesk_fs::effective_uid();
        assert!(read(&conn, NAME, uid).await.is_none());
        let owner = zbus::connection::Builder::address(bus.as_str())
            .serve_at(PATH, Fixture)
            .serve_at("/org/freedesktop/systemd1", Manager)
            .serve_at(UNIT_PATH, Unit)
            .serve_at(UNIT_PATH, Service)
            .build()
            .await
            .unwrap();
        owner.request_name(NAME).await.unwrap();
        owner.request_name(INIT_FIXTURE).await.unwrap();
        let bus = DBusProxy::new(&conn).await.unwrap();
        let pid = std::process::id();
        assert_eq!(
            unit::association(&conn, &bus, INIT_FIXTURE, uid, pid, pid).await,
            Some(true)
        );
        assert_eq!(
            unit::association(&conn, &bus, INIT_FIXTURE, uid, pid, pid + 1).await,
            Some(false)
        );
        assert!(
            unit::association(&conn, &bus, INIT_FIXTURE, uid, pid + 1, pid)
                .await
                .is_none()
        );
        assert!(read(&conn, NAME, uid ^ 1).await.is_none());
        let view = read(&conn, NAME, uid).await.unwrap();
        assert_eq!(view.action(Key::Lid), Loaded::Action(Action::Lock));
        assert_eq!(view.action(Key::External), Loaded::InheritLid);
        assert_eq!(view.action(Key::Power), Loaded::Action(Action::Poweroff));
        assert_eq!(view.action(Key::LongPress), Loaded::Unknown);
        assert_eq!(view.action(Key::Docked), Loaded::Action(Action::Ignore));
        assert!(!view.standard_unit());
        let block = view.block.unwrap();
        assert!(block.lid && block.shutdown && !block.power);
        assert!(view.weak.is_none() && view.delay.unwrap().sleep);
        owner.release_name(NAME).await.unwrap();
        assert!(read(&conn, NAME, uid).await.is_none());
    })
    .await
    .unwrap();
}
