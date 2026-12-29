//! Local panel I/O only. Open the reviewed attribute without truncation,
//! verify its kernel identity before the first byte, and use logind's
//! session-relative SetBrightness method only on a permission denial.
//! Never elevate, change permissions, use a shell or try a different panel.

use super::{
    discovery::{Tree, number},
    types::*,
};
use crate::dbus_services::passive;
use BrightnessError::*;
use std::{
    fs::OpenOptions,
    io::{ErrorKind, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

pub(super) fn read(device: &BrightnessDevice) -> Result<Level> {
    let BrightnessBackend::SysfsBacklight {
        sysfs_dir, max_raw, ..
    } = &device.backend
    else {
        return Err(Unverified);
    };
    // "brightness" is the requested setting. actual_brightness can be
    // quantized or blanked by power management and is not a write receipt.
    let raw = number(&sysfs_dir.join("brightness"))?;
    Level::checked(raw, *max_raw)
}

async fn logind(
    tree: &Tree,
    device: &BrightnessDevice,
    name: &str,
    before: Level,
    value: u32,
    cancelled: &AtomicBool,
) -> Result<()> {
    let bus = passive::connect_local().await.map_err(|_| Permission)?;
    let service = passive::Service::existing(&bus, "org.freedesktop.login1")
        .await
        .map_err(|_| Permission)?;
    // Resolve relative to this connection. A user service may have no
    // session PID, and inherited XDG_SESSION_ID can describe another seat.
    let session = service
        .proxy(
            "/org/freedesktop/login1/session/auto",
            "org.freedesktop.login1.Session",
        )
        .await
        .map_err(|_| Permission)?;
    service.verify().await.map_err(|_| Permission)?;
    // This future runs on a blocking worker, not on GTK. Do not carry a
    // name-only authorization through the bus setup or session discovery.
    if BrightnessInventory::scan(tree).find(device.key)? != device {
        return Err(Changed);
    }
    verify_before_write(device, before, cancelled)?;
    session
        .call::<_, _, ()>("SetBrightness", &("backlight", name, value))
        .await
        .map_err(|_| Unconfirmed)?;
    service.verify().await.map_err(|_| Unconfirmed)
}

// An ACL lookup or a session-bus round trip may outlive the original
// slider gesture. Recheck the raw value at the last possible point.
fn verify_before_write(
    device: &BrightnessDevice,
    before: Level,
    cancelled: &AtomicBool,
) -> Result<()> {
    if read(device)? != before || cancelled.load(Ordering::Acquire) {
        return Err(Changed);
    }
    Ok(())
}

pub(super) fn set(
    tree: &Tree,
    device: &BrightnessDevice,
    before: Level,
    value: u64,
    cancelled: &AtomicBool,
) -> Result<()> {
    let (
        BrightnessBackend::SysfsBacklight {
            device_name,
            sysfs_dir,
            max_raw,
        },
        Link::Panel { attr },
    ) = (&device.backend, &device.link)
    else {
        return Err(Unverified);
    };
    if value > *max_raw {
        return Err(Changed);
    }
    let mut file = match OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(sysfs_dir.join("brightness"))
    {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            #[cfg(test)]
            if tree.simulated {
                return Err(Permission);
            }
            let value = u32::try_from(value).map_err(|_| Unverified)?;
            let handle = tokio::runtime::Handle::try_current().map_err(|_| Unavailable)?;
            // The total includes discovery, method dispatch and verification.
            return handle.block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(2),
                    logind(tree, device, device_name, before, value, cancelled),
                )
                .await
                .map_err(|_| Unconfirmed)?
            });
        }
        Err(_) => return Err(Changed),
    };
    let meta = file.metadata().map_err(|_| Changed)?;
    if !meta.is_file() || (meta.dev(), meta.ino()) != *attr {
        return Err(Changed);
    }
    verify_before_write(device, before, cancelled)?;
    #[cfg(test)]
    if tree.simulated {
        file.set_len(0).map_err(|_| Unreadable)?;
    }
    // sysfs consumes one write as one command. Do not replay a partial
    // payload as another request, including an accidental second zero.
    let payload = format!("{value}\n");
    if file.write(payload.as_bytes()).map_err(|_| Unconfirmed)? != payload.len() {
        return Err(Unconfirmed);
    }
    Ok(())
}
