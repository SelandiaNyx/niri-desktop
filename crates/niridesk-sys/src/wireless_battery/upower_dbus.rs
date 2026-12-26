//! UPower D-Bus (`org.freedesktop.UPower`) wireless peripheral battery probe.
//!
//! Queries peripheral batteries with a bounded 1.5s zero-spawn `zbus` timeout, skipping
//! `DisplayDevice`, `LinePower`, absent devices, and primary laptop batteries.
//! Does NOT mutate system state or handle BlueZ/sysfs/hidraw probes.

use std::collections::HashMap;

use tokio::time::timeout;
use zbus::{Connection, OwnedObjectPath, OwnedVariant, Proxy};

use super::types::{
    DBUS_PROBE_TIMEOUT, DBUS_PROPS_IFACE, MAX_BATTERY_PATH_CHARS, UPOWER_BUS_NAME,
    UPOWER_DEVICE_IFACE, UPOWER_MANAGER_IFACE, UPOWER_MANAGER_PATH, WirelessBatteryDevice,
    WirelessBatterySource, WirelessChargingState, WirelessDeviceKind, compose_vendor_model_name,
    extract_embedded_mac, infer_device_kind_from_text, sanitize_battery_text,
};

/// Upper bound on UPower D-Bus object paths inspected per refresh.
const MAX_UPOWER_DEVICES: usize = 256;

// ---------------------------------------------------------------------------

/// Map `org.freedesktop.UPower.Device.Type` (`UpDeviceKind`) to [`WirelessDeviceKind`].
///
/// Verified UPower enum values:
/// `2=Battery, 3=Ups, 4=Monitor, 5=Mouse, 6=Keyboard, 7=Pda, 8=Phone, 9=MediaPlayer, 10=Tablet,`
/// `11=Computer, 12=GamingInput, 13=Pen, 14=Touchpad, 15=Modem, 16=Network, 17=Headset,`
/// `18=Speakers, 19=Headphones, 20=Video, 21=OtherAudio, 22=RemoteControl, 23=Printer,`
/// `24=Scanner, 25=Camera, 26=Wearing, 27=Toy, 28=BluetoothGeneric`.
pub const fn map_upower_device_kind(up_type: u32) -> WirelessDeviceKind {
    match up_type {
        2 => WirelessDeviceKind::LaptopBattery,
        5 | 14 => WirelessDeviceKind::Mouse,
        6 => WirelessDeviceKind::Keyboard,
        7 | 8 => WirelessDeviceKind::Phone,
        10 | 13 => WirelessDeviceKind::Tablet,
        12 => WirelessDeviceKind::Gamepad,
        17 | 19 | 21 => WirelessDeviceKind::Headset,
        18 => WirelessDeviceKind::Speaker,
        26 => WirelessDeviceKind::Wearable,
        _ => WirelessDeviceKind::Other,
    }
}

/// Map `org.freedesktop.UPower.Device.State` (`UpDeviceState`) to [`WirelessChargingState`].
///
/// `1=Charging, 2=Discharging, 3=Empty(Discharging), 4=FullyCharged(Full),`
/// `5=PendingCharge(NotCharging), 6=PendingDischarge(Discharging)`.
pub const fn map_upower_charging_state(state: u32) -> WirelessChargingState {
    match state {
        1 => WirelessChargingState::Charging,
        2 | 3 | 6 => WirelessChargingState::Discharging,
        4 => WirelessChargingState::Full,
        5 => WirelessChargingState::NotCharging,
        _ => WirelessChargingState::Unknown,
    }
}

fn map_upower_battery_level_fallback(level: u32) -> Option<u8> {
    match level {
        3 => Some(20),  // Low
        4 => Some(5),   // Critical
        5 => Some(50),  // Normal
        6 => Some(75),  // High
        7 => Some(100), // Full
        _ => None,
    }
}

fn variant_str(props: &HashMap<String, OwnedVariant>, key: &str) -> String {
    props
        .get(key)
        .and_then(|v| {
            <&str>::try_from(v)
                .map(ToOwned::to_owned)
                .ok()
                .or_else(|| String::try_from(v.clone()).ok())
        })
        .unwrap_or_default()
}

fn variant_bool(props: &HashMap<String, OwnedVariant>, key: &str) -> bool {
    props
        .get(key)
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false)
}

fn variant_u32(props: &HashMap<String, OwnedVariant>, key: &str) -> u32 {
    props
        .get(key)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0)
}

fn variant_f64(props: &HashMap<String, OwnedVariant>, key: &str) -> Option<f64> {
    props.get(key).and_then(|v| f64::try_from(v).ok())
}

/// Convert raw UPower `org.freedesktop.UPower.Device` property values into a [`WirelessBatteryDevice`],
/// returning `None` for non-present devices, `LinePower` (`Type == 1`), or primary laptop batteries
/// (`PowerSupply == true && Type == 2`).
// Public pure mapper mirroring raw UPower D-Bus device properties for direct unit testing.
#[allow(clippy::too_many_arguments)]
pub fn upower_properties_to_device(
    object_path: &str,
    up_type: u32,
    is_present: bool,
    power_supply: bool,
    model: &str,
    vendor: &str,
    percentage: Option<f64>,
    state: u32,
    native_path: &str,
    serial: &str,
    battery_level: u32,
) -> Option<WirelessBatteryDevice> {
    if object_path.ends_with("/DisplayDevice") {
        return None;
    }
    // Skip Line Power (`Type == 1`), absent devices, and primary laptop batteries (`PowerSupply && Type == 2`).
    if !is_present || up_type == 1 || (power_supply && up_type == 2) {
        return None;
    }

    let path_tail = object_path.rsplit('/').next().unwrap_or(object_path);
    let name = compose_vendor_model_name(vendor, model, native_path, path_tail);
    let mut kind = map_upower_device_kind(up_type);
    if matches!(
        kind,
        WirelessDeviceKind::Other | WirelessDeviceKind::LaptopBattery
    ) {
        let inferred = infer_device_kind_from_text(&format!("{vendor} {model} {native_path}"));
        if inferred != WirelessDeviceKind::Other {
            kind = inferred;
        }
    }

    let percent = match percentage {
        Some(pct) if pct.is_finite() => {
            if pct <= 0.0 && state != 3 {
                map_upower_battery_level_fallback(battery_level)
                    .or_else(|| Some(pct.round().clamp(0.0, 100.0) as u8))
            } else {
                Some(pct.round().clamp(0.0, 100.0) as u8)
            }
        }
        _ => map_upower_battery_level_fallback(battery_level),
    };

    let mac_address = extract_embedded_mac(serial).or_else(|| extract_embedded_mac(native_path));
    let clean_dev_path = sanitize_battery_text(native_path, MAX_BATTERY_PATH_CHARS);
    let dev_path = if clean_dev_path.is_empty() {
        None
    } else {
        Some(clean_dev_path)
    };

    Some(WirelessBatteryDevice {
        id: format!("upower:{object_path}"),
        name,
        kind,
        source: WirelessBatterySource::UPower,
        percent,
        charging_state: map_upower_charging_state(state),
        needs_udev_permission: false,
        dev_path,
        vid_pid: None,
        mac_address,
    })
}

/// Probe peripheral batteries from `org.freedesktop.UPower` over the system D-Bus with a strict
/// 1.5s timeout and zero subprocess spawns. Returns `(upower_available, devices)`.
pub async fn probe_upower_peripheral_batteries() -> (bool, Vec<WirelessBatteryDevice>) {
    let fut = async {
        let conn = Connection::system().await.ok()?;
        let mgr = Proxy::new(
            &conn,
            UPOWER_BUS_NAME,
            UPOWER_MANAGER_PATH,
            UPOWER_MANAGER_IFACE,
        )
        .await
        .ok()?;
        let paths: Vec<OwnedObjectPath> = mgr.call("EnumerateDevices", &()).await.ok()?;

        let mut devices = Vec::new();
        for obj_path in paths.into_iter().take(MAX_UPOWER_DEVICES) {
            let path_str = obj_path.as_str();
            if path_str.ends_with("/DisplayDevice") {
                continue;
            }
            let Ok(props_proxy) =
                Proxy::new(&conn, UPOWER_BUS_NAME, path_str, DBUS_PROPS_IFACE).await
            else {
                continue;
            };
            let Ok(props) = props_proxy
                .call::<_, _, HashMap<String, OwnedVariant>>("GetAll", &(UPOWER_DEVICE_IFACE,))
                .await
            else {
                continue;
            };

            let up_type = variant_u32(&props, "Type");
            let is_present = variant_bool(&props, "IsPresent");
            let power_supply = variant_bool(&props, "PowerSupply");
            let model = variant_str(&props, "Model");
            let vendor = variant_str(&props, "Vendor");
            let percentage = variant_f64(&props, "Percentage");
            let state = variant_u32(&props, "State");
            let native_path = variant_str(&props, "NativePath");
            let serial = variant_str(&props, "Serial");
            let battery_level = variant_u32(&props, "BatteryLevel");

            if let Some(dev) = upower_properties_to_device(
                path_str,
                up_type,
                is_present,
                power_supply,
                &model,
                &vendor,
                percentage,
                state,
                &native_path,
                &serial,
                battery_level,
            ) {
                devices.push(dev);
            }
        }

        Some(devices)
    };

    match timeout(DBUS_PROBE_TIMEOUT, fut).await {
        Ok(Some(devices)) => (true, devices),
        _ => (false, Vec::new()),
    }
}

