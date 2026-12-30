//! Read the running service's cached WLAN objects, never a scan. Keep
//! exact device and AP paths beside (not encoded in) their display labels.
//! The selected path is re-read just before every command, including undo.

use super::*;
use crate::dbus_services::network_manager::is_valid_wifi_ssid;

fn fresh(last_seen: i32) -> bool {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Boottime).tv_sec;
    last_seen >= 0 && (0..=90).contains(&(now - i64::from(last_seen)))
}

impl Broker<'_> {
    pub(super) async fn radio(&self) -> Result<Radio, Issue> {
        let nm = self.proxy(NM_PATH, NM_IFACE).await?;
        let enabled: bool = nm.get_property("WirelessEnabled").await.map_err(failure)?;
        let hardware = nm
            .get_property("WirelessHardwareEnabled")
            .await
            .map_err(failure)?;
        let devices = nm.call("GetDevices", &()).await.map_err(failure)?;
        let mut adapters = Vec::new();
        for object in paths(devices, "Devices", MAX_NM_DEVICES)? {
            let dev = self.proxy(&object, NM_DEVICE_IFACE).await?;
            if dev
                .get_property::<u32>("DeviceType")
                .await
                .map_err(failure)?
                != 2
            {
                continue;
            }
            if adapters.len() >= MAX_RADIOS {
                return Err(Issue::Incomplete);
            }
            if !dev.get_property::<bool>("Real").await.map_err(failure)? {
                continue;
            }
            let interface: String = dev.get_property("Interface").await.map_err(failure)?;
            let udi: String = dev.get_property("Udi").await.map_err(failure)?;
            if !valid_interface(&interface)
                || udi.is_empty()
                || udi.len() > 4096
                || adapters
                    .iter()
                    .any(|a: &Adapter| a.interface == interface || a.udi == udi)
            {
                return Err(Issue::Incomplete);
            }
            let current = path(&self.proxy(&object, WIRELESS).await?, "ActiveAccessPoint").await?;
            let active = path(&dev, "ActiveConnection").await?;
            if active != "/" && !matches_path(&active, "ActiveConnection")
                || current != "/" && !matches_path(&current, "AccessPoint")
            {
                return Err(Issue::Incomplete);
            }
            adapters.push(Adapter {
                path: object.clone(),
                interface,
                udi,
                active,
                current,
                state: dev.get_property("State").await.map_err(failure)?,
                managed: dev.get_property("Managed").await.map_err(failure)?,
                auto: dev.get_property("Autoconnect").await.map_err(failure)?,
            });
        }
        self.verify().await?;
        Ok(Radio {
            bus: self.0.id.clone(),
            owner: self.0.owner.clone(),
            enabled,
            hardware,
            adapters,
        })
    }

    pub(super) async fn status(&self, radio: &Radio) -> Result<NetworkStatus, Issue> {
        let nm = self.proxy(NM_PATH, NM_IFACE).await?;
        let nm_state = nm.get_property("State").await.map_err(failure)?;
        if !matches!(nm_state, 10 | 20 | 30 | 40 | 50 | 60 | 70) {
            return Err(Issue::Incomplete);
        }
        let connectivity = nm.get_property("Connectivity").await.map_err(failure)?;
        let primary: String = nm
            .get_property("PrimaryConnectionType")
            .await
            .map_err(failure)?;
        let primary_connection_type = crate::dbus_services::sanitize_display_text(&primary, 64);
        // Do not guess among several active adapters. No SSID or AP
        // property grants authority to disconnect a device.
        let mut active = radio
            .adapters
            .iter()
            .filter(|d| radio.enabled && d.state == 100 && d.current != "/" && d.active != "/");
        let active_ssid = if let (Some(d), None) = (active.next(), active.next()) {
            let p = self.proxy(&d.current, AP).await?;
            let bytes: Vec<u8> = p.get_property("Ssid").await.map_err(failure)?;
            String::from_utf8(bytes)
                .ok()
                .filter(|s| valid_name(s) && s.len() <= 32)
        } else {
            None
        };
        // This legacy positive-only badge intentionally makes no claim
        // when NM cannot verify a tunnel. The dedicated card reports it.
        let active_vpn_names: Vec<_> = self
            .active_summaries()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|r| r.name)
            .collect();
        self.verify().await?;
        Ok(NetworkStatus {
            nm_state,
            connectivity,
            primary_connection_type,
            connected: nm_state >= 50,
            wifi_enabled: radio.enabled,
            wifi_hardware_enabled: radio.hardware,
            active_ssid,
            vpn_active: !active_vpn_names.is_empty(),
            active_vpn_names,
        })
    }

    pub(super) async fn row(
        &self,
        radio: Arc<Radio>,
        adapter: &Adapter,
        object: &str,
    ) -> Result<Option<Hotspot>, Issue> {
        let p = self
            .proxy(object, "org.freedesktop.DBus.Properties")
            .await?;
        let mut props: HashMap<String, OwnedVariant> =
            p.call("GetAll", &(AP,)).await.map_err(failure)?;
        let raw = props
            .remove("Ssid")
            .and_then(|v| Vec::<u8>::try_from(v).ok())
            .ok_or(Issue::Incomplete)?;
        if raw.is_empty() {
            return Ok(None);
        }
        let ssid = String::from_utf8(raw).map_err(|_| Issue::Incomplete)?;
        if !is_valid_wifi_ssid(&ssid) || !valid_name(&ssid) {
            return Err(Issue::Incomplete);
        }
        let number = |key: &str| {
            props
                .get(key)
                .and_then(|v| u32::try_from(v).ok())
                .ok_or(Issue::Incomplete)
        };
        if number("Mode")? != 2 {
            return Ok(None);
        }
        let flags = number("Flags")?;
        let wpa = number("WpaFlags")?;
        let rsn = number("RsnFlags")?;
        let frequency_mhz = number("Frequency")?;
        let security = classify_nm_wifi_security(flags, wpa, rsn);
        if matches!(
            security,
            WifiSecurity::Wpa2 | WifiSecurity::Wpa3 | WifiSecurity::Owe
        ) && flags & 1 == 0
        {
            return Err(Issue::WifiRestricted);
        }
        let bssid = advertised_mac(
            props
                .get("HwAddress")
                .and_then(|v| <&str>::try_from(v).ok())
                .ok_or(Issue::Incomplete)?,
        )?;
        let last_seen = props
            .get("LastSeen")
            .and_then(|v| i32::try_from(v).ok())
            .ok_or(Issue::Incomplete)?;
        let signal_percent = props
            .get("Strength")
            .and_then(|v| u8::try_from(v).ok())
            .map(crate::dbus_services::clamp_percent_u8)
            .ok_or(Issue::Incomplete)?;
        let active = adapter.current == object && adapter.active != "/" && adapter.state == 100;
        let view = WifiAccessPoint {
            ap_path: object.into(),
            device_path: adapter.path.clone(),
            ssid: ssid.clone(),
            signal_percent,
            security,
            frequency_mhz,
            active,
        };
        let ap = AccessPoint {
            path: object.into(),
            ssid,
            bssid,
            flags,
            wpa,
            rsn,
        };
        Ok(Some(Hotspot {
            view,
            radio,
            adapter: adapter.clone(),
            ap,
            fresh: fresh(last_seen),
        }))
    }

    async fn visible(&self, adapter: &Adapter) -> Result<Vec<String>, Issue> {
        let dev = self.proxy(&adapter.path, WIRELESS).await?;
        let list = dev.call("GetAllAccessPoints", &()).await.map_err(failure)?;
        paths(list, "AccessPoint", MAX_APS)
    }

    pub(super) async fn list_hotspots(&self, radio: &Radio) -> Result<(Vec<Hotspot>, bool), Issue> {
        let mut rows = Vec::new();
        let mut incomplete = false;
        if radio.enabled && radio.hardware {
            let shared = Arc::new(radio.clone());
            for d in &radio.adapters {
                let Ok(paths) = self.visible(d).await else {
                    incomplete = true;
                    continue;
                };
                for object in paths {
                    if rows.len() >= MAX_APS {
                        incomplete = true;
                        break;
                    }
                    match self.row(shared.clone(), d, &object).await {
                        Ok(Some(row)) => rows.push(row),
                        Ok(None) => {}
                        Err(_) => incomplete = true,
                    }
                }
                if d.current != "/" && !rows.iter().any(|r| r.view.active && r.adapter == *d) {
                    incomplete = true;
                }
            }
            if self.radio().await? != *radio {
                return Err(Issue::Changed);
            }
        }
        rows.sort_by(|a, b| {
            b.view
                .active
                .cmp(&a.view.active)
                .then(b.view.signal_percent.cmp(&a.view.signal_percent))
                .then(a.ap.ssid.cmp(&b.ap.ssid))
                .then(a.ap.bssid.cmp(&b.ap.bssid))
        });
        Ok((rows, incomplete))
    }

    pub(super) async fn hotspot(&self, target: &Hotspot) -> Result<(), Issue> {
        if let Some(reason) = target.restriction() {
            return Err(reason);
        }
        let radio = self.radio().await?;
        if *target.radio != radio
            || !self
                .visible(&target.adapter)
                .await?
                .contains(&target.ap.path)
        {
            return Err(Issue::Changed);
        }
        let row = self
            .row(Arc::new(radio), &target.adapter, &target.ap.path)
            .await?
            .ok_or(Issue::Changed)?;
        if !target.same(&row) {
            return Err(Issue::Changed);
        }
        if let Some(reason) = row.restriction() {
            return Err(reason);
        }
        self.verify().await
    }

    pub(super) async fn catalog(&self) -> Result<Catalog, Issue> {
        let radio = self.radio().await?;
        let status = self.status(&radio).await?;
        let (hotspots, incomplete) = self.list_hotspots(&radio).await?;
        Ok(Catalog {
            status,
            radio,
            hotspots,
            incomplete,
        })
    }
}
