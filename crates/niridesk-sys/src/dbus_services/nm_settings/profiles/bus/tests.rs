//! Private wire fixture. It cannot use a system/session address or
//! run the host login/network guards. No secret or Delete method is
//! exported, so a client asking for either cannot pass this protocol.

use super::super::super::types_and_encode::NM_BUS;
use super::super::{
    Action, Change, Route, TunnelProof,
    tests::{BASE, BASE_ID, BASE_PROFILE, DEVICE, ID, LINK, PROFILE, SESSION, access, map},
    transaction::{Manager, execute, review},
};
use super::*;
use crate::dbus_services::passive::Service;
use std::{collections::HashMap, sync::Mutex};
use zbus::{OwnedVariant, fdo::DBusProxy};

mod physical;
mod tunnels;
use tunnels::Fixture;

fn path(value: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(value).unwrap()
}

struct Model {
    settings: NmSettingsMap,
    version: u64,
    online: bool,
    snapshots: usize,
    flags: Vec<u32>,
    runtime: Vec<bool>,
}
type Shared = Arc<Mutex<Model>>;
struct Root(Fixture);
struct Saved(Shared);
struct Enumeration;
struct Activity(bool, bool);
struct Adapter(bool, Fixture);

#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl Root {
    #[zbus(property)]
    fn version(&self) -> &str {
        "1.48.0"
    }
    #[zbus(property)]
    fn primary_connection(&self) -> OwnedObjectPath {
        path(BASE)
    }
    #[zbus(property)]
    fn networking_enabled(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn active_connections(&self) -> Vec<OwnedObjectPath> {
        let mut active = vec![path(BASE)];
        if self.0.online() {
            active.push(path(SESSION))
        }
        active
    }
    fn get_devices(&self) -> Vec<OwnedObjectPath> {
        let mut devices = vec![path(DEVICE)];
        if !self.0.plugin() && (self.0.online() || self.0.idle()) {
            devices.push(path(LINK))
        }
        devices
    }
    fn get_permissions(&self) -> HashMap<String, String> {
        self.0.rights()
    }
    fn activate_connection(
        &self,
        profile: OwnedObjectPath,
        device: OwnedObjectPath,
        specific: OwnedObjectPath,
    ) -> OwnedObjectPath {
        assert_eq!(profile.as_str(), PROFILE);
        assert_eq!(device.as_str(), if self.0.idle() { LINK } else { "/" });
        assert_eq!(specific.as_str(), if self.0.plugin() { BASE } else { "/" });
        let mut state = self.0.0.lock().unwrap();
        assert!(!state.online);
        state.runtime.push(true);
        state.online = true;
        path(SESSION)
    }
    fn deactivate_connection(&self, active: OwnedObjectPath) {
        assert_eq!(active.as_str(), SESSION);
        let mut state = self.0.0.lock().unwrap();
        assert!(state.online);
        state.runtime.push(false);
        state.online = false;
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings")]
impl Enumeration {
    fn list_connections(&self) -> Vec<OwnedObjectPath> {
        vec![path(PROFILE)]
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
impl Saved {
    #[zbus(property)]
    fn version_id(&self) -> u64 {
        self.0.lock().unwrap().version
    }
    #[zbus(property)]
    fn unsaved(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn flags(&self) -> u32 {
        0
    }
    fn get_settings(&self) -> NmSettingsMap {
        let mut state = self.0.lock().unwrap();
        state.snapshots += 1;
        state.settings.clone()
    }
    #[zbus(name = "Update2")]
    fn update(
        &self,
        map: NmSettingsMap,
        flags: u32,
        args: HashMap<String, OwnedVariant>,
    ) -> HashMap<String, OwnedVariant> {
        let mut state = self.0.lock().unwrap();
        assert_eq!(args.len(), 1);
        assert_eq!(u64::try_from(&args["version-id"]).unwrap(), state.version);
        let changed = bool::try_from(&map["connection"]["autoconnect"]).unwrap();
        assert_eq!(flags, if changed && !state.online { 0x61 } else { 0x41 });
        assert!(super::super::policy::unchanged_except_auto(
            &state.settings,
            &map
        ));
        state.settings = map;
        state.version += 1;
        state.flags.push(flags);
        HashMap::new()
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Connection.Active")]
impl Activity {
    #[zbus(property)]
    fn id(&self) -> &str {
        "Shared label"
    }
    #[zbus(property)]
    fn uuid(&self) -> &str {
        if self.0 { ID } else { BASE_ID }
    }
    #[zbus(property, name = "Type")]
    fn kind(&self) -> &str {
        if self.0 && self.1 {
            "vpn"
        } else if self.0 {
            "wireguard"
        } else {
            "802-3-ethernet"
        }
    }
    #[zbus(property)]
    fn connection(&self) -> OwnedObjectPath {
        path(if self.0 { PROFILE } else { BASE_PROFILE })
    }
    #[zbus(property)]
    fn vpn(&self) -> bool {
        self.0 && self.1
    }
    #[zbus(property)]
    fn controller(&self) -> OwnedObjectPath {
        path("/")
    }
    #[zbus(property)]
    fn specific_object(&self) -> OwnedObjectPath {
        path(if self.0 && self.1 { BASE } else { "/" })
    }
    #[zbus(property)]
    fn default(&self) -> bool {
        !self.0
    }
    #[zbus(property, name = "Default6")]
    fn default6(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn state(&self) -> u32 {
        2
    }
    #[zbus(property)]
    fn devices(&self) -> Vec<OwnedObjectPath> {
        vec![path(if self.0 && !self.1 { LINK } else { DEVICE })]
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Device")]
impl Adapter {
    #[zbus(property)]
    fn udi(&self) -> &str {
        self.1.udi(self.0)
    }
    #[zbus(property)]
    fn real(&self) -> bool {
        true
    }
    fn get_applied_connection(&self, flags: u32) -> (NmSettingsMap, u64) {
        assert!(self.0 && !self.1.plugin() && self.1.online());
        assert_eq!(flags, 0);
        self.1.applied()
    }
    #[zbus(property)]
    fn interface(&self) -> &str {
        if self.0 { "private-test" } else { "uplink" }
    }
    #[zbus(property)]
    fn device_type(&self) -> u32 {
        if self.0 { 29 } else { 1 }
    }
    #[zbus(property)]
    fn state(&self) -> u32 {
        if self.0 && !self.1.online() { 30 } else { 100 }
    }
    #[zbus(property)]
    fn managed(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn active_connection(&self) -> OwnedObjectPath {
        path(if !self.0 {
            BASE
        } else if self.1.online() {
            SESSION
        } else {
            "/"
        })
    }
}

pub(super) struct Client<'a>(pub(super) Broker<'a>);
impl Manager for Client<'_> {
    async fn guard(&self) -> Result<(), Issue> {
        Ok(())
    }
    async fn observe(&self, target: &Profile) -> Result<Observation, Issue> {
        self.0.selected(target).await
    }
    async fn link(&self, state: &Observation, route: &Direct) -> Result<Binding, Issue> {
        self.0.binding(&state.profile, route, &state.settings).await
    }
    async fn tunnel(&self, state: &Observation, route: &Route) -> Result<TunnelProof, Issue> {
        self.0
            .tunnel_proof(&state.profile, route, &state.settings)
            .await
    }
    async fn write(&self, change: &Change, map: &NmSettingsMap) -> Result<Option<String>, Issue> {
        self.0.submit(change, map, self.guard()).await
    }
}

pub(super) fn private_address() -> String {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap();
    let socket = std::env::var("NIRIDESK_PROFILES_FIXTURE_BUS").unwrap();
    assert!(runtime.starts_with('/'));
    assert_eq!(socket, format!("unix:path={runtime}/profiles-fixture/bus"));
    assert!(!socket.contains([';', ',']));
    for name in ["DBUS_SYSTEM_BUS_ADDRESS", "DBUS_SESSION_BUS_ADDRESS"] {
        assert_ne!(std::env::var(name).ok().as_ref(), Some(&socket));
    }
    socket
}

pub(super) async fn fixture_client(conn: &Connection) -> Client<'_> {
    // A user-owned simulator cannot pass the production root check.
    assert!(matches!(Broker::open(conn).await, Err(Issue::Unavailable)));
    let service = Service::existing(conn, NM_BUS).await.unwrap();
    let owner = service
        .proxy(NM_PATH, NM_IFACE)
        .await
        .unwrap()
        .destination()
        .to_string();
    let id = DBusProxy::new(conn)
        .await
        .unwrap()
        .get_id()
        .await
        .unwrap()
        .to_string();
    Client(Broker(Server { service, id, owner }, || {
        Ok("fixture-user".into())
    }))
}

#[tokio::test]
#[ignore = "requires the dedicated synthetic NM profiles Unix bus"]
async fn private_bus_binds_policy_activation_and_inverse_without_secrets() {
    let socket = private_address();
    let model = Arc::new(Mutex::new(Model {
        settings: map("wireguard"),
        version: 91,
        online: false,
        snapshots: 0,
        flags: Vec::new(),
        runtime: Vec::new(),
    }));
    tokio::time::timeout(Duration::from_secs(18), async {
        let fixture = Fixture::new(model.clone());
        let server = fixture.serve(&socket).await;
        let conn = zbus::connection::Builder::address(socket.as_str())
            .build()
            .await
            .unwrap();
        let client = fixture_client(&conn).await;
        let active = client.0.network().await.unwrap();
        assert_eq!(active.active.len(), 1);
        assert!(client.0.active_summaries().await.unwrap().is_empty());
        assert_eq!(model.lock().unwrap().snapshots, 0);
        let rows = client.0.inventory().await.unwrap();
        assert!(!rows.incomplete());
        let mut item = rows.profiles()[0].clone();
        for action in [Action::Automatic(true), Action::Connect] {
            let plan = review(&client, &item, action).await.unwrap();
            let receipt = execute(&client, plan).await.unwrap();
            let active = client.0.active_summaries().await.unwrap();
            assert_eq!(active.len(), usize::from(action == Action::Connect));
            let undo = review(&client, &receipt.current, receipt.inverse)
                .await
                .unwrap();
            item = execute(&client, undo).await.unwrap().current;
            assert!(!item.summary.is_active && !item.summary.autoconnect);
        }
        let stale = review(&client, &item, Action::Connect).await.unwrap();
        model.lock().unwrap().version += 1;
        assert_eq!(execute(&client, stale).await.err(), Some(Issue::Changed));
        let fresh = client.0.inventory().await.unwrap().profiles()[0].clone();
        let final_action = review(&client, &fresh, Action::Automatic(true))
            .await
            .unwrap();
        server.release_name(NM_BUS).await.unwrap();
        assert!(execute(&client, final_action).await.is_err());
        let final_state = model.lock().unwrap();
        assert_eq!(final_state.flags, vec![0x61u32, 0x41]);
        assert_eq!(final_state.runtime, vec![true, false]);
        assert!(!final_state.online);
        eprintln!("PROFILES_SYNTHETIC_DBUS_COMPLETED");
    })
    .await
    .unwrap();
}

#[test]
fn disappearing_dbus_object_is_distinct_from_a_dead_bus_or_permission_failure() {
    use zbus::fdo::Error as Fdo;
    for (reason, expected) in [
        (Fdo::UnknownObject(String::new()), Issue::Changed),
        (Fdo::NameHasNoOwner(String::new()), Issue::Changed),
        (Fdo::AuthFailed(String::new()), Issue::Permission),
        (Fdo::AccessDenied(String::new()), Issue::Permission),
        (Fdo::ServiceUnknown(String::new()), Issue::Unavailable),
        (Fdo::NoReply(String::new()), Issue::Timeout),
        (Fdo::UnknownMethod(String::new()), Issue::Unsupported),
    ] {
        assert_eq!(super::failure(zbus::Error::FDO(Box::new(reason))), expected);
    }
}
