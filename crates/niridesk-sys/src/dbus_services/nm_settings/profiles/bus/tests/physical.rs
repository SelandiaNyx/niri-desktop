//! A private service simulates both kinds of direct link. It has no
//! destructive device method, Wi-Fi scan, secret store or connection
//! editor. Writes are recorded only for the exact active object or AP.

use super::super::super::tests::text;
use super::*;
use zbus::Variant;

const ETHERNET: &str = "802-3-ethernet";
const WIFI: &str = "802-11-wireless";
const RADIO: &str = "/org/freedesktop/NetworkManager/AccessPoint/17";
const OTHER: &str = "/org/freedesktop/NetworkManager/AccessPoint/16";

#[derive(Default)]
struct Changes {
    wifi: bool,
    revision: u64,
    missing: bool,
    transient: bool,
    replacement: bool,
    changed_ap: bool,
    dual: bool,
    submitted: usize,
}

#[derive(Clone)]
struct Fixture(Shared, Arc<Mutex<Changes>>);

impl Fixture {
    fn wifi(&self) -> bool {
        self.1.lock().unwrap().wifi
    }
    fn live(&self) -> bool {
        self.0.lock().unwrap().online
    }
    fn select(&self, wifi: bool) {
        let mut settings = map(if wifi { WIFI } else { ETHERNET });
        settings.remove("custom");
        if wifi {
            settings.get_mut(WIFI).unwrap().insert(
                "ssid".into(),
                Variant::from(b"Office".to_vec()).try_to_owned().unwrap(),
            );
            settings.insert(
                "802-11-wireless-security".into(),
                HashMap::from([("key-mgmt".into(), text("wpa-psk"))]),
            );
        }
        self.0.lock().unwrap().settings = settings;
        *self.1.lock().unwrap() = Changes {
            wifi,
            revision: 7,
            ..Default::default()
        };
    }
}

struct NetworkService(Fixture);
struct Nic(Fixture);
struct Active(Fixture);
struct Wireless(Fixture);
struct Wired;
struct Access(Fixture, bool);

#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl NetworkService {
    #[zbus(property)]
    fn version(&self) -> &str {
        "1.48.0"
    }
    #[zbus(property)]
    fn primary_connection(&self) -> OwnedObjectPath {
        path(if self.0.live() { SESSION } else { "/" })
    }
    #[zbus(property)]
    fn networking_enabled(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn active_connections(&self) -> Vec<OwnedObjectPath> {
        if self.0.live() {
            vec![path(SESSION)]
        } else {
            Vec::new()
        }
    }
    fn get_devices(&self) -> Vec<OwnedObjectPath> {
        vec![path(DEVICE)]
    }
    fn get_permissions(&self) -> HashMap<String, String> {
        access().rights
    }
    fn activate_connection(
        &self,
        profile: OwnedObjectPath,
        device: OwnedObjectPath,
        specific: OwnedObjectPath,
    ) -> OwnedObjectPath {
        assert_eq!(profile, path(PROFILE));
        assert_eq!(device, path(DEVICE));
        assert_eq!(specific, path("/")); // Both wired and unpinned Wi-Fi request the network.
        assert!(!self.0.live());
        let mut active = self.0.0.lock().unwrap();
        active.online = true;
        if self.0.wifi() {
            // NM advances VersionId as the system-owned Wi-Fi secret
            // becomes available. No secret is exposed on the public bus.
            active.version += 1;
        }
        drop(active);
        self.0.1.lock().unwrap().submitted += 1;
        path(SESSION)
    }
    fn deactivate_connection(&self, active: OwnedObjectPath) {
        assert_eq!(active, path(SESSION));
        assert!(self.0.live());
        self.0.0.lock().unwrap().online = false;
        self.0.1.lock().unwrap().submitted += 1;
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Device")]
impl Nic {
    #[zbus(property)]
    fn interface(&self) -> &str {
        "fixture-net"
    }
    #[zbus(property)]
    fn udi(&self) -> &str {
        if self.0.1.lock().unwrap().replacement {
            "fixture-2"
        } else {
            "fixture-1"
        }
    }
    #[zbus(property)]
    fn device_type(&self) -> u32 {
        if self.0.wifi() { 2 } else { 1 }
    }
    #[zbus(property)]
    fn managed(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn real(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn autoconnect(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn state(&self) -> u32 {
        if self.0.live() { 100 } else { 30 }
    }
    #[zbus(property)]
    fn active_connection(&self) -> OwnedObjectPath {
        path(if self.0.live() { SESSION } else { "/" })
    }
    #[zbus(property)]
    fn available_connections(&self) -> Vec<OwnedObjectPath> {
        if self.0.1.lock().unwrap().missing {
            Vec::new()
        } else {
            vec![path(PROFILE)]
        }
    }
    fn get_applied_connection(&self, flags: u32) -> (NmSettingsMap, u64) {
        assert!(self.0.live());
        assert_eq!(flags, 0);
        let mut public = self.0.0.lock().unwrap().settings.clone();
        let changes = self.0.1.lock().unwrap();
        if changes.transient {
            public
                .get_mut("ipv4")
                .unwrap()
                .insert("ignore-auto-dns".into(), true.into());
        }
        public
            .get_mut("connection")
            .unwrap()
            .insert("timestamp".into(), 99_u64.into());
        (public, changes.revision)
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Connection.Active")]
impl Active {
    #[zbus(property)]
    fn id(&self) -> &str {
        "Shared label"
    }
    #[zbus(property)]
    fn uuid(&self) -> &str {
        ID
    }
    #[zbus(property, name = "Type")]
    fn kind(&self) -> &str {
        if self.0.wifi() { WIFI } else { ETHERNET }
    }
    #[zbus(property)]
    fn connection(&self) -> OwnedObjectPath {
        path(PROFILE)
    }
    #[zbus(property)]
    fn vpn(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn controller(&self) -> OwnedObjectPath {
        path("/")
    }
    #[zbus(property)]
    fn specific_object(&self) -> OwnedObjectPath {
        path(if self.0.wifi() { RADIO } else { "/" })
    }
    #[zbus(property)]
    fn default(&self) -> bool {
        true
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
        vec![path(DEVICE)]
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Device.Wired")]
impl Wired {
    #[zbus(property)]
    fn carrier(&self) -> bool {
        true
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Device.Wireless")]
impl Wireless {
    #[zbus(property)]
    fn active_access_point(&self) -> OwnedObjectPath {
        path(if self.0.live() { RADIO } else { "/" })
    }
    fn get_all_access_points(&self) -> Vec<OwnedObjectPath> {
        if self.0.1.lock().unwrap().dual {
            vec![path(RADIO), path(OTHER)]
        } else {
            vec![path(RADIO)]
        }
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.AccessPoint")]
impl Access {
    #[zbus(property)]
    fn ssid(&self) -> Vec<u8> {
        b"Office".to_vec()
    }
    #[zbus(property)]
    fn hw_address(&self) -> &str {
        if self.1 {
            "02:00:00:00:00:03"
        } else if self.0.1.lock().unwrap().changed_ap {
            "02:00:00:00:00:02"
        } else {
            "02:00:00:00:00:01"
        }
    }
    #[zbus(property)]
    fn mode(&self) -> u32 {
        2
    }
    #[zbus(property)]
    fn flags(&self) -> u32 {
        1
    }
    #[zbus(property)]
    fn wpa_flags(&self) -> u32 {
        0
    }
    #[zbus(property)]
    fn rsn_flags(&self) -> u32 {
        0x100
    }
}

async fn scenario(client: &Client<'_>, model: &Fixture) {
    let wifi = model.wifi();
    let rows = client.0.inventory().await.unwrap();
    assert!(!rows.incomplete());
    let item = rows.profiles()[0].clone();
    assert!(item.is_physical() && !item.summary.is_vpn_or_tunnel);
    let mut plan = review(client, &item, Action::Connect).await.unwrap();
    assert_eq!(plan.via(), Some("fixture-net"));
    assert_eq!(plan.wireless_target(), None);
    assert_eq!(plan.roaming_network(), wifi.then_some(("Office", 1)));
    if wifi {
        plan.accept_roaming().unwrap();
    }
    model.1.lock().unwrap().replacement = true;
    assert_eq!(execute(client, plan).await.err(), Some(Issue::Changed));
    model.1.lock().unwrap().replacement = false;
    model.1.lock().unwrap().missing = true;
    assert_eq!(
        review(client, &item, Action::Connect).await.err(),
        Some(Issue::DeviceSelection)
    );
    model.1.lock().unwrap().missing = false;
    if wifi {
        let mut pending = review(client, &item, Action::Connect).await.unwrap();
        pending.accept_roaming().unwrap();
        model.1.lock().unwrap().changed_ap = true;
        assert_eq!(execute(client, pending).await.err(), Some(Issue::Changed));
        model.1.lock().unwrap().changed_ap = false;
        model.1.lock().unwrap().dual = true;
        let unselected = review(client, &item, Action::Connect).await.unwrap();
        assert_eq!(
            execute(client, unselected).await.err(),
            Some(Issue::AccessPoint)
        );
    }
    assert_eq!(model.1.lock().unwrap().submitted, 0);
    let mut plan = review(client, &item, Action::Connect).await.unwrap();
    if wifi {
        assert_eq!(plan.roaming_network(), Some(("Office", 2)));
        assert_eq!(plan.wireless_target(), None);
        plan.accept_roaming().unwrap();
    }
    let settings = model.0.lock().unwrap().settings.clone();
    let blocked = client
        .0
        .submit(&plan, &settings, async { Err(Issue::Remote) })
        .await;
    assert_eq!(blocked, Err(Issue::Remote));
    assert_eq!(model.1.lock().unwrap().submitted, 0);
    let receipt = execute(client, plan).await.unwrap();
    assert!(receipt.profile().summary.is_active);
    assert_eq!(receipt.revision_changed_on_connect(), wifi);
    let current = receipt.profile();
    model.1.lock().unwrap().transient = true;
    assert_eq!(
        review(client, current, Action::Disconnect).await.err(),
        Some(Issue::Volatile)
    );
    model.1.lock().unwrap().transient = false;
    let old = review(client, current, Action::Disconnect).await.unwrap();
    model.1.lock().unwrap().revision += 1;
    assert_eq!(execute(client, old).await.err(), Some(Issue::Changed));
    let revised = review(client, current, Action::Disconnect).await.unwrap();
    assert_eq!(
        receipt.require_same_link(revised).err(),
        Some(Issue::Changed)
    );
    assert_eq!(model.1.lock().unwrap().submitted, 1);
    let freshly_reviewed = review(client, current, Action::Disconnect).await.unwrap();
    assert!(freshly_reviewed.primary_disconnect());
    let off = execute(client, freshly_reviewed).await.unwrap();
    assert!(!off.profile().summary.is_active);
    let undo = review(client, off.profile(), Action::Connect)
        .await
        .unwrap();
    let mut undo = off.require_same_link(undo).unwrap();
    if wifi {
        assert!(!undo.roaming_accepted);
        undo.accept_roaming().unwrap();
    }
    let again = execute(client, undo).await.unwrap();
    let undo = review(client, again.profile(), Action::Disconnect)
        .await
        .unwrap();
    execute(client, again.require_same_link(undo).unwrap())
        .await
        .unwrap();
    assert_eq!(model.1.lock().unwrap().submitted, 4);
    assert!(!model.live());
}

#[tokio::test]
#[ignore = "requires the dedicated synthetic NM profiles Unix bus"]
async fn direct_links_pin_hardware_ap_applied_revision_and_undo() {
    let socket = private_address();
    let model = Fixture(
        Arc::new(Mutex::new(Model {
            settings: map(ETHERNET),
            version: 91,
            online: false,
            snapshots: 0,
            flags: Vec::new(),
            runtime: Vec::new(),
        })),
        Arc::new(Mutex::new(Changes::default())),
    );
    tokio::time::timeout(Duration::from_secs(35), async {
        let server = zbus::connection::Builder::address(socket.as_str())
            .serve_at(NM_PATH, NetworkService(model.clone()))
            .serve_at(NM_SETTINGS_PATH, Enumeration)
            .serve_at(PROFILE, Saved(model.0.clone()))
            .serve_at(SESSION, Active(model.clone()))
            .serve_at(DEVICE, Nic(model.clone()))
            .serve_at(DEVICE, Wired)
            .serve_at(DEVICE, Wireless(model.clone()))
            .serve_at(RADIO, Access(model.clone(), false))
            .serve_at(OTHER, Access(model.clone(), true))
            .build()
            .await
            .unwrap();
        server.request_name(NM_BUS).await.unwrap();
        let conn = zbus::connection::Builder::address(socket.as_str())
            .build()
            .await
            .unwrap();
        let client = fixture_client(&conn).await;
        for wifi in [false, true] {
            model.select(wifi);
            scenario(&client, &model).await;
        }
        server.release_name(NM_BUS).await.unwrap();
        eprintln!("DIRECT_LINKS_SYNTHETIC_DBUS_COMPLETED");
    })
    .await
    .unwrap();
}
