//! Session-bus-only NM simulator. Only AddAndActivateConnection2 with
//! exact volatile persistence, ACL and BSSID is accepted. The synthetic
//! PSK must never be present in this request or the public snapshot.

use super::super::super::super::tests::{ID, text};
use super::*;

#[derive(Default)]
pub(super) struct Model {
    pub registered: Option<String>,
    pub challenge: Option<tokio::task::JoinHandle<bool>>,
    pub answered: u32,
    pub defect: u8,
    pub enabled: bool,
    pub active: bool,
    pub stored: Option<NmSettingsMap>,
    pub version: u64,
    pub applied: u64,
    pub additions: u32,
    pub removals: u32,
    pub scans: i64,
    pub inherited: bool,
    pub wrong_ap: bool,
    pub lost_reply: bool,
    pub public: bool,
    pub stale: bool,
    pub unpinned: bool,
    pub preparing: u8,
    pub denied: bool,
    pub bad_interface: bool,
    pub no_rsn: bool,
    pub rsn: Option<u32>,
    pub settling: u8,
    pub lag_membership: bool,
}
pub(super) type Shared = Arc<std::sync::Mutex<Model>>;

fn object(value: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(value).unwrap()
}

const DEVICE: &str = "/org/freedesktop/NetworkManager/Devices/1";
const HOTSPOT: &str = "/org/freedesktop/NetworkManager/AccessPoint/28";
const PROFILE: &str = "/org/freedesktop/NetworkManager/Settings/33";
const ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/10";

struct Root(Shared);
struct Settings(Shared);
struct Saved(Shared);
struct Live(Shared);
struct Device(Shared);
struct Wireless(Shared);
struct Point(Shared);

#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl Root {
    #[zbus(property)]
    fn version(&self) -> &str {
        "1.48.0"
    }
    #[zbus(property)]
    fn networking_enabled(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn wireless_enabled(&self) -> bool {
        self.0.lock().unwrap().enabled
    }
    #[zbus(property)]
    fn set_wireless_enabled(&self, enabled: bool) {
        let mut m = self.0.lock().unwrap();
        assert!(!m.active);
        m.enabled = enabled;
    }
    #[zbus(property)]
    fn wireless_hardware_enabled(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn state(&self) -> u32 {
        if self.0.lock().unwrap().active {
            70
        } else {
            20
        }
    }
    #[zbus(property)]
    fn connectivity(&self) -> u32 {
        1
    }
    #[zbus(property)]
    fn primary_connection_type(&self) -> &str {
        if self.0.lock().unwrap().active {
            WIFI
        } else {
            ""
        }
    }
    #[zbus(property)]
    fn primary_connection(&self) -> OwnedObjectPath {
        object(if self.0.lock().unwrap().active {
            ACTIVE
        } else {
            "/"
        })
    }
    #[zbus(property)]
    fn active_connections(&self) -> Vec<OwnedObjectPath> {
        let mut state = self.0.lock().unwrap();
        if state.active || (state.removals > 0 && std::mem::take(&mut state.lag_membership)) {
            vec![object(ACTIVE)]
        } else {
            Vec::new()
        }
    }
    fn get_devices(&self) -> Vec<OwnedObjectPath> {
        vec![object(DEVICE)]
    }
    fn get_permissions(&self) -> HashMap<String, String> {
        if self.0.lock().unwrap().denied {
            return HashMap::new();
        }
        [
            "network-control",
            "settings.modify.own",
            "enable-disable-wifi",
        ]
        .into_iter()
        .map(|key| {
            (
                format!("org.freedesktop.NetworkManager.{key}"),
                "yes".into(),
            )
        })
        .collect()
    }
    #[zbus(name = "AddAndActivateConnection2")]
    fn activate(
        &self,
        mut settings: NmSettingsMap,
        device: OwnedObjectPath,
        ap: OwnedObjectPath,
        options: HashMap<String, OwnedVariant>,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<(
        OwnedObjectPath,
        OwnedObjectPath,
        HashMap<String, OwnedVariant>,
    )> {
        assert_eq!(device, object(DEVICE));
        assert_eq!(ap, object(HOTSPOT));
        assert_eq!(options.len(), 1);
        assert_eq!(<&str>::try_from(&options["persist"]).unwrap(), "volatile");
        let mut m = self.0.lock().unwrap();
        assert!(m.enabled && !m.active && m.stored.is_none());
        let wireless = settings.get_mut(WIFI).unwrap();
        assert_eq!(
            Vec::<u8>::try_from(wireless["bssid"].clone()).unwrap(),
            [2, 0, 0, 0, 0, 1]
        );
        if m.unpinned {
            wireless.remove("bssid");
        }
        assert!(Vec::<u8>::try_from(wireless["ssid"].clone()).unwrap() == b"Fixture AP");
        let auth = settings.get_mut(SECURITY);
        if let Some(auth) = auth {
            let method = <&str>::try_from(&auth["key-mgmt"]).unwrap();
            let rsn = m.rsn.unwrap_or(0x100);
            assert_eq!(
                method,
                match rsn {
                    0x800 => "owe",
                    0x400 | 0x500 => "sae",
                    0x100 => "wpa-psk",
                    _ => panic!("unexpected security family"),
                }
            );
            if method == "owe" {
                assert!(!auth.contains_key("psk"));
                assert!(!auth.contains_key("psk-flags"));
            } else {
                assert!(!auth.contains_key("psk"));
                assert_eq!(u32::try_from(&auth["psk-flags"]).unwrap(), 2);
            }
            assert!(Vec::<String>::try_from(auth["proto"].clone()).unwrap() == ["rsn"]);
            if m.no_rsn {
                auth.remove("proto");
            }
        } else {
            assert_eq!(m.rsn, Some(0));
        }
        let fields = settings.get_mut("connection").unwrap();
        assert!(!bool::try_from(&fields["autoconnect"]).unwrap());
        assert_eq!(
            <&str>::try_from(&fields["interface-name"]).unwrap(),
            "test-wifi"
        );
        if m.bad_interface {
            fields.remove("interface-name");
        }
        let acl = Vec::<String>::try_from(fields["permissions"].clone()).unwrap();
        assert_eq!(acl, vec!["user:fixture-user:"]);
        if m.public {
            fields.remove("permissions");
        }
        fields.insert("uuid".into(), text(ID));
        m.stored = Some(settings);
        m.additions += 1;
        m.active = true;
        if m.lost_reply {
            // Even an unhelpful secret-bearing service error must stay out of reports.
            return Err(zbus::fdo::Error::Failed(FIXTURE_PASS.into()));
        }
        super::challenge::request(&mut m, conn, header.sender().unwrap().as_str(), PROFILE);
        Ok((object(PROFILE), object(ACTIVE), HashMap::new()))
    }

    fn deactivate_connection(&self, object_path: OwnedObjectPath) {
        assert_eq!(object_path, object(ACTIVE));
        let mut m = self.0.lock().unwrap();
        assert!(m.active && !m.inherited && !m.public);
        m.removals += 1;
        m.active = false;
        m.stored = None;
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings")]
impl Settings {
    fn list_connections(&self) -> Vec<OwnedObjectPath> {
        if self.0.lock().unwrap().stored.is_some() {
            vec![object(PROFILE)]
        } else {
            Vec::new()
        }
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
impl Saved {
    #[zbus(property)]
    fn flags(&self) -> u32 {
        if self.0.lock().unwrap().inherited {
            0
        } else {
            5
        }
    }
    #[zbus(property)]
    fn unsaved(&self) -> bool {
        !self.0.lock().unwrap().inherited
    }
    #[zbus(property)]
    fn filename(&self) -> &str {
        if self.0.lock().unwrap().inherited {
            "/fixture/saved"
        } else {
            ""
        }
    }
    #[zbus(property)]
    fn version_id(&self) -> u64 {
        self.0.lock().unwrap().version
    }
    fn get_settings(&self) -> NmSettingsMap {
        self.0.lock().unwrap().stored.clone().unwrap()
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Connection.Active")]
impl Live {
    #[zbus(property)]
    fn id(&self) -> &str {
        "Fixture AP"
    }
    #[zbus(property)]
    fn uuid(&self) -> &str {
        ID
    }
    #[zbus(property, name = "Type")]
    fn kind(&self) -> &str {
        WIFI
    }
    #[zbus(property)]
    fn connection(&self) -> OwnedObjectPath {
        object(PROFILE)
    }
    #[zbus(property)]
    fn controller(&self) -> OwnedObjectPath {
        object("/")
    }
    #[zbus(property)]
    fn specific_object(&self) -> OwnedObjectPath {
        object(HOTSPOT)
    }
    #[zbus(property)]
    fn vpn(&self) -> bool {
        false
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
        let mut m = self.0.lock().unwrap();
        if m.active && m.preparing > 0 {
            m.preparing -= 1;
            1
        } else {
            2
        }
    }
    #[zbus(property)]
    fn devices(&self) -> Vec<OwnedObjectPath> {
        vec![object(DEVICE)]
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Device")]
impl Device {
    #[zbus(property)]
    fn interface(&self) -> &str {
        "test-wifi"
    }
    #[zbus(property)]
    fn udi(&self) -> &str {
        "simulated-NIC"
    }
    #[zbus(property)]
    fn state(&self) -> u32 {
        let mut m = self.0.lock().unwrap();
        if m.removals > 0 && m.settling > 0 {
            m.settling -= 1;
            return 20;
        }
        if m.active && m.preparing > 0 {
            50
        } else if m.active {
            100
        } else if m.enabled {
            30
        } else {
            20
        }
    }
    #[zbus(property)]
    fn real(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn managed(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn autoconnect(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn device_type(&self) -> u32 {
        2
    }
    #[zbus(property)]
    fn active_connection(&self) -> OwnedObjectPath {
        object(if self.0.lock().unwrap().active {
            ACTIVE
        } else {
            "/"
        })
    }
    #[zbus(property)]
    fn available_connections(&self) -> Vec<OwnedObjectPath> {
        if self.0.lock().unwrap().stored.is_some() {
            vec![object(PROFILE)]
        } else {
            Vec::new()
        }
    }
    fn get_applied_connection(&self, flags: u32) -> (NmSettingsMap, u64) {
        assert_eq!(flags, 0);
        let m = self.0.lock().unwrap();
        (m.stored.clone().unwrap(), m.applied)
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Device.Wireless")]
impl Wireless {
    #[zbus(property)]
    fn active_access_point(&self) -> OwnedObjectPath {
        object(if self.0.lock().unwrap().active {
            HOTSPOT
        } else {
            "/"
        })
    }
    #[zbus(property)]
    fn last_scan(&self) -> i64 {
        self.0.lock().unwrap().scans
    }
    fn request_scan(&self, opts: HashMap<String, OwnedVariant>) {
        assert!(opts.is_empty());
        let mut m = self.0.lock().unwrap();
        m.scans += 1;
        m.stale = false;
    }
    fn get_all_access_points(&self) -> Vec<OwnedObjectPath> {
        vec![object(HOTSPOT)]
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.AccessPoint")]
impl Point {
    #[zbus(property)]
    fn ssid(&self) -> Vec<u8> {
        b"Fixture AP".to_vec()
    }
    #[zbus(property)]
    fn hw_address(&self) -> &str {
        if self.0.lock().unwrap().wrong_ap {
            "02:00:00:00:00:02"
        } else {
            "02:00:00:00:00:01"
        }
    }
    #[zbus(property)]
    fn flags(&self) -> u32 {
        u32::from(self.0.lock().unwrap().rsn != Some(0))
    }
    #[zbus(property)]
    fn wpa_flags(&self) -> u32 {
        0
    }
    #[zbus(property)]
    fn rsn_flags(&self) -> u32 {
        self.0.lock().unwrap().rsn.unwrap_or(0x100)
    }
    #[zbus(property)]
    fn last_seen(&self) -> i32 {
        if self.0.lock().unwrap().stale {
            -1
        } else {
            rustix::time::clock_gettime(rustix::time::ClockId::Boottime).tv_sec as i32
        }
    }
    #[zbus(property)]
    fn mode(&self) -> u32 {
        2
    }
    #[zbus(property)]
    fn strength(&self) -> u8 {
        68
    }
    #[zbus(property)]
    fn frequency(&self) -> u32 {
        2412
    }
}

pub(super) async fn serve(socket: &str, model: &Shared) -> Connection {
    zbus::connection::Builder::address(socket)
        .serve_at(NM_PATH, Root(model.clone()))
        .serve_at(agent::REGISTRY, super::challenge::Registry(model.clone()))
        .serve_at(
            super::super::super::NM_SETTINGS_PATH,
            Settings(model.clone()),
        )
        .serve_at(PROFILE, Saved(model.clone()))
        .serve_at(ACTIVE, Live(model.clone()))
        .serve_at(DEVICE, Device(model.clone()))
        .serve_at(DEVICE, Wireless(model.clone()))
        .serve_at(HOTSPOT, Point(model.clone()))
        .build()
        .await
        .unwrap()
}
