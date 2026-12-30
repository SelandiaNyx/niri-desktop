//! Capture the exact, currently available device and AP. This probe only
//! runs for the selected profile on review, commit and read-back. It never
//! scans, touches another NIC's power state or requests credentials.

use super::super::{super::types_and_encode::NM_DEVICE_IFACE, physical::same_applied};
use super::{
    AccessPoint, Binding, Broker, Direct, Issue, MAX_NM_SAVED_CONNECTIONS, NmSettingsMap, Profile,
    Wifi, failure,
    network::{path, paths},
};

const WIRED: &str = "org.freedesktop.NetworkManager.Device.Wired";
const WIFI: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const AP: &str = "org.freedesktop.NetworkManager.AccessPoint";
const MAX_APS: usize = 256;

impl Broker<'_> {
    async fn wireless(
        &self,
        link: &Direct,
        settings: &NmSettingsMap,
    ) -> Result<Vec<AccessPoint>, Issue> {
        let want = Wifi::saved(settings)?;
        let dev = self.proxy(&link.device, WIFI).await?;
        let current = path(&dev, "ActiveAccessPoint").await?;
        let list = dev.call("GetAllAccessPoints", &()).await.map_err(failure)?;
        let mut selected = Vec::<AccessPoint>::new();
        // Check the SSID byte-for-byte before reading other attributes.
        // An AP in the same ESS may move or disappear. This phase never
        // chooses one by strength or list order.
        for object in paths(list, "AccessPoint", MAX_APS)? {
            let p = self.proxy(&object, AP).await?;
            let ssid: Vec<u8> = p.get_property("Ssid").await.map_err(failure)?;
            if !want.matching(&ssid) {
                continue;
            }
            let mac: String = p.get_property("HwAddress").await.map_err(failure)?;
            let candidate = want.candidate(
                object.clone(),
                &mac,
                p.get_property("Flags").await.map_err(failure)?,
                p.get_property("WpaFlags").await.map_err(failure)?,
                p.get_property("RsnFlags").await.map_err(failure)?,
                p.get_property("Mode").await.map_err(failure)?,
            )?;
            if let Some(ap) = candidate {
                if selected.len() >= 32 || selected.iter().any(|p| p.bssid == ap.bssid) {
                    return Err(Issue::AccessPoint);
                }
                selected.push(ap);
            }
        }
        if selected.is_empty() {
            return Err(Issue::AccessPoint);
        }
        if link.current.is_some() {
            selected.retain(|ap| ap.path == current);
            if selected.len() != 1 {
                return Err(Issue::Changed);
            }
        } else if current != "/" {
            return Err(Issue::Occupied);
        }
        if current != path(&dev, "ActiveAccessPoint").await? {
            return Err(Issue::Changed);
        }
        selected.sort_unstable_by(|a, b| a.bssid.cmp(&b.bssid));
        Ok(selected)
    }

    pub(in super::super) async fn binding(
        &self,
        target: &Profile,
        link: &Direct,
        settings: &NmSettingsMap,
    ) -> Result<Binding, Issue> {
        let dev = self.proxy(&link.device, NM_DEVICE_IFACE).await?;
        let udi: String = dev.get_property("Udi").await.map_err(failure)?;
        let expected = link.current.as_deref().unwrap_or("/");
        if udi.is_empty()
            || udi.len() > 4096
            || !dev.get_property::<bool>("Real").await.map_err(failure)?
            || !dev.get_property::<bool>("Managed").await.map_err(failure)?
            || !dev
                .get_property::<bool>("Autoconnect")
                .await
                .map_err(failure)?
            || dev
                .get_property::<String>("Interface")
                .await
                .map_err(failure)?
                != link.via
            || path(&dev, "ActiveConnection").await? != expected
        {
            return Err(Issue::DeviceSelection);
        }
        let available = paths(
            dev.get_property("AvailableConnections")
                .await
                .map_err(failure)?,
            "Settings",
            MAX_NM_SAVED_CONNECTIONS,
        )?;
        if !available.contains(&target.identity.profile) {
            return Err(Issue::DeviceSelection);
        }
        let wifi = if link.wireless {
            let ap = self.wireless(link, settings).await?;
            if let Some(active) = target
                .network
                .activity(&target.identity.profile, &target.summary.uuid)?
                && active.specific != "/"
                && !ap.iter().any(|a| active.specific == a.path)
            {
                return Err(Issue::Changed);
            }
            ap
        } else {
            let wire = self.proxy(&link.device, WIRED).await?;
            if !wire
                .get_property::<bool>("Carrier")
                .await
                .map_err(failure)?
            {
                return Err(Issue::DeviceSelection);
            }
            Vec::new()
        };
        let applied = if link.current.is_some() {
            // NM serializes this method without agent secrets. Never
            // retain the returned map after the live/saved comparison.
            let (live, revision): (NmSettingsMap, u64) = dev
                .call("GetAppliedConnection", &(0_u32,))
                .await
                .map_err(failure)?;
            if revision == 0 || !same_applied(settings, &live) {
                return Err(Issue::Volatile);
            }
            Some(revision)
        } else {
            None
        };
        if path(&dev, "ActiveConnection").await? != expected
            || dev.get_property::<String>("Udi").await.map_err(failure)? != udi
        {
            return Err(Issue::Changed);
        }
        self.verify().await?;
        Ok(Binding {
            device: link.device.clone(),
            udi,
            available,
            applied,
            wifi,
            roaming: link.wireless
                && settings
                    .get("802-11-wireless")
                    .is_some_and(|s| !s.contains_key("bssid")),
        })
    }
}
