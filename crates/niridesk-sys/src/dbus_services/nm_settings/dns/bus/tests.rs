//! Optional wire fixture. Only an explicitly named, private, non-default
//! Unix socket is accepted. No Session::system, connection manager, secret
//! service or host interfaces are touched. No activation method exists.

use super::super::super::types_and_encode::{NM_CONN_IFACE, NmSettingsMap};
use super::super::{
    DnsChange, DnsPreset, DnsScope,
    tests::map,
    transaction::{Manager, Observation, execute},
};
use super::*;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use zbus::OwnedVariant;

const ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/31";
const DEVICE: &str = "/org/freedesktop/NetworkManager/Devices/82";
const PROFILE: &str = "/org/freedesktop/NetworkManager/Settings/47";
const IP6: &str = "/org/freedesktop/NetworkManager/IP6Config/2";
const IP4: &str = "/org/freedesktop/NetworkManager/IP4Config/1";

fn path(s: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(s).unwrap()
}

struct Fake {
    live: (NmSettingsMap, u64),
    saved: (NmSettingsMap, u64),
    writes: Vec<DnsScope>,
}

type Shared = Arc<Mutex<Fake>>;
struct Network;

#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl Network {
    #[zbus(property)]
    fn version(&self) -> &str {
        "1.48.0"
    }

    #[zbus(property)]
    fn active_connections(&self) -> Vec<OwnedObjectPath> {
        vec![path(ACTIVE)]
    }

    fn get_permissions(&self) -> HashMap<String, String> {
        HashMap::from([
            (
                "org.freedesktop.NetworkManager.network-control".into(),
                "yes".into(),
            ),
            (
                "org.freedesktop.NetworkManager.settings.modify.system".into(),
                "yes".into(),
            ),
        ])
    }
}

struct Active;
#[zbus::interface(name = "org.freedesktop.NetworkManager.Connection.Active")]
impl Active {
    #[zbus(property)]
    fn id(&self) -> &str {
        "Shared name"
    }
    #[zbus(property)]
    fn uuid(&self) -> &str {
        "9ed9c604-af67-41ab-8f38-000000000001"
    }
    #[zbus(property, name = "Type")]
    fn kind(&self) -> &str {
        "802-3-ethernet"
    }
    #[zbus(property)]
    fn vpn(&self) -> bool {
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
    #[zbus(property)]
    fn connection(&self) -> OwnedObjectPath {
        path(PROFILE)
    }
}

struct Device(Shared);
#[zbus::interface(name = "org.freedesktop.NetworkManager.Device")]
impl Device {
    #[zbus(property)]
    fn active_connection(&self) -> OwnedObjectPath {
        path(ACTIVE)
    }
    #[zbus(property)]
    fn state(&self) -> u32 {
        100
    }
    #[zbus(property)]
    fn managed(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn device_type(&self) -> u32 {
        1
    }
    #[zbus(property)]
    fn interface(&self) -> &str {
        "synth0"
    }
    #[zbus(property, name = "Ip4Config")]
    fn ip4(&self) -> OwnedObjectPath {
        path(IP4)
    }
    #[zbus(property, name = "Ip6Config")]
    fn ip6(&self) -> OwnedObjectPath {
        path(IP6)
    }

    fn get_applied_connection(&self, flags: u32) -> (NmSettingsMap, u64) {
        assert_eq!(flags, 0);
        self.0.lock().unwrap().live.clone()
    }

    fn reapply(&self, settings: NmSettingsMap, version: u64, flags: u32) {
        let mut model = self.0.lock().unwrap();
        assert_eq!(flags, 0x1);
        assert_eq!(version, model.live.1);
        model.live = (settings, version + 1);
        model.writes.push(DnsScope::Live);
    }
}

struct Profile(Shared);
#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
impl Profile {
    #[zbus(property)]
    fn version_id(&self) -> u64 {
        self.0.lock().unwrap().saved.1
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
        self.0.lock().unwrap().saved.0.clone()
    }
    #[zbus(name = "Update2")]
    fn update(
        &self,
        settings: NmSettingsMap,
        flags: u32,
        args: HashMap<String, OwnedVariant>,
    ) -> HashMap<String, OwnedVariant> {
        let mut model = self.0.lock().unwrap();
        let version = u64::try_from(&args["version-id"]).unwrap();
        assert_eq!(args.len(), 1);
        assert_eq!(version, model.saved.1);
        assert_eq!(flags, 0x41);
        model.saved = (settings, version + 1);
        model.writes.push(DnsScope::Saved);
        HashMap::new()
    }
}

struct Addresses(Shared);
#[zbus::interface(name = "org.freedesktop.NetworkManager.IP4Config")]
impl Addresses {
    #[zbus(property)]
    fn nameserver_data(&self) -> Vec<HashMap<String, OwnedVariant>> {
        let profile = self.0.lock().unwrap();
        let ips = Vec::<String>::try_from(profile.live.0["ipv4"]["dns-data"].clone()).unwrap();
        ips.into_iter()
            .map(|ip| {
                HashMap::from([(
                    "address".into(),
                    zbus::Variant::from(ip).try_to_owned().unwrap(),
                )])
            })
            .collect()
    }
}

struct AddressesV6(Shared);
#[zbus::interface(name = "org.freedesktop.NetworkManager.IP6Config")]
impl AddressesV6 {
    #[zbus(property)]
    fn nameservers(&self) -> Vec<Vec<u8>> {
        let model = self.0.lock().unwrap();
        model.live.0["ipv6"]
            .get("dns")
            .map(|raw| Vec::<Vec<u8>>::try_from(raw.clone()).unwrap())
            .unwrap_or_default()
    }
}

/// The test harness is the only authority. Production seat checks would
/// inspect the host, so they never run in this fixture.
struct Client<'a>(Broker<'a>);
impl Manager for Client<'_> {
    async fn observe(&self, dev: &DnsDevice) -> Result<Observation, DnsIssue> {
        self.0.observe(dev).await
    }
    async fn write(&self, change: &DnsChange, map: &NmSettingsMap) -> Result<(), DnsIssue> {
        self.0.write(change, map).await
    }
}

#[tokio::test]
#[ignore = "requires the dedicated synthetic DNS Unix bus"]
async fn private_bus_preserves_versions_and_never_reads_secrets_or_reconnects() {
    let socket = std::env::var("NIRIDESK_DNS_FIXTURE_BUS").unwrap();
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap();
    assert!(runtime.starts_with('/'));
    assert_eq!(socket, format!("unix:path={runtime}/dns-fixture/bus"));
    assert_ne!(
        std::env::var("DBUS_SYSTEM_BUS_ADDRESS").ok().as_ref(),
        Some(&socket)
    );
    assert_ne!(
        std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().as_ref(),
        Some(&socket)
    );
    assert!(!socket.contains([';', ',']));
    assert_eq!(
        NM_CONN_IFACE,
        "org.freedesktop.NetworkManager.Settings.Connection"
    );
    let model = Arc::new(Mutex::new(Fake {
        live: (map(), 31),
        saved: (map(), 52),
        writes: Vec::new(),
    }));
    tokio::time::timeout(Duration::from_secs(10), async {
        let server = zbus::connection::Builder::address(socket.as_str())
            .serve_at(NM_PATH, Network)
            .serve_at(ACTIVE, Active)
            .serve_at(PROFILE, Profile(model.clone()))
            .serve_at(DEVICE, Device(model.clone()))
            .serve_at(IP4, Addresses(model.clone()))
            .serve_at(IP6, AddressesV6(model.clone()))
            .build()
            .await
            .unwrap();
        server.request_name(NM_BUS).await.unwrap();
        let connection = zbus::connection::Builder::address(socket.as_str())
            .build()
            .await
            .unwrap();
        // A user-owned manager cannot pass production verification.
        assert!(matches!(
            Broker::open(&connection).await,
            Err(DnsIssue::Unavailable)
        ));
        let service = Service::existing(&connection, NM_BUS).await.unwrap();
        let id = DBusProxy::new(&connection)
            .await
            .unwrap()
            .get_id()
            .await
            .unwrap()
            .to_string();
        let owner = service
            .proxy(NM_PATH, NM_IFACE)
            .await
            .unwrap()
            .destination()
            .to_string();
        let broker = Broker { service, id, owner };
        let selected = broker.list().await.unwrap().pop().unwrap();
        let client = Client(broker);
        for scope in DnsScope::ALL {
            let before = client.observe(&selected).await.unwrap().review;
            let change = before.plan(scope, DnsPreset::Quad9).unwrap();
            let done = execute(&client, change).await.unwrap();
            assert!(done.effective_matches);
            let undo = done.undo.unwrap();
            let restored = execute(&client, undo).await.unwrap();
            assert!(restored.observed.policy(scope) == before.policy(scope));
        }
        assert_eq!(
            model.lock().unwrap().writes,
            [
                DnsScope::Live,
                DnsScope::Live,
                DnsScope::Saved,
                DnsScope::Saved
            ]
        );
        let last = client
            .observe(&selected)
            .await
            .unwrap()
            .review
            .plan(DnsScope::Saved, DnsPreset::Google)
            .unwrap();
        server.release_name(NM_BUS).await.unwrap();
        assert!(execute(&client, last).await.is_err());
        assert_eq!(model.lock().unwrap().writes.len(), 4);
        eprintln!("DNS_SYNTHETIC_DBUS_COMPLETED");
    })
    .await
    .unwrap();
}
