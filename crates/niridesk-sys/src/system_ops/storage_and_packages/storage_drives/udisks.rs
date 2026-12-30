//! UDisks2 protocol for one verified filesystem. No GetManagedObjects
//! scans, cached properties, guessed object paths, raw diagnostics or
//! full-device ejection. Only an explicitly requested review can start
//! the service. Applying a review requires the same unique local owner.

use super::{
    RemovableQuery, StorageIssue,
    removable::{MediaAction, media_path},
};
use crate::dbus_services::passive::{Service, connect_local};
use StorageIssue::*;
use std::collections::HashMap;
use std::path::Path;
use zbus::{
    Connection, OwnedObjectPath, OwnedVariant, Proxy, Variant, fdo::DBusProxy, names::WellKnownName,
};

const SERVICE: &str = "org.freedesktop.UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const MANAGER: &str = "org.freedesktop.UDisks2.Manager";
const ROOT: &str = "/org/freedesktop/UDisks2/Manager";

type Result<T> = std::result::Result<T, StorageIssue>;
type Options<'a> = HashMap<&'a str, Variant<'a>>;

#[derive(PartialEq, Eq)]
pub(super) struct Evidence {
    owner: String,
    object: OwnedObjectPath,
    drive: OwnedObjectPath,
    uuid: String,
    pub label: String,
    pub kind: String,
    pub read_only: bool,
}

async fn service(conn: &Connection, activate: bool) -> Result<Service<'_>> {
    if let Ok(peer) = Service::existing(conn, SERVICE).await {
        return Ok(peer);
    }
    if !activate {
        return Err(Changed);
    }
    let name = WellKnownName::try_from(SERVICE).map_err(|_| Unavailable)?;
    let bus = DBusProxy::new(conn).await.map_err(|_| Unavailable)?;
    let _reply = bus
        .start_service_by_name(name, 0)
        .await
        .map_err(|_| Unavailable)?;
    Service::existing(conn, SERVICE)
        .await
        .map_err(|_| Unavailable)
}

/// Each Get retrieves one property, with a limit applied before value
/// decoding. This avoids retaining an entire device configuration.
async fn get<T: TryFrom<OwnedVariant>>(proxy: &Proxy<'_>, iface: &str, key: &str) -> Result<T> {
    let reply = proxy
        .call_method("Get", &(iface, key))
        .await
        .map_err(|_| Unavailable)?;
    let body = reply.body();
    if body.len() > 64 * 1024 {
        return Err(Unavailable);
    }
    let value: OwnedVariant = body.deserialize().map_err(|_| Unavailable)?;
    value.try_into().map_err(|_| Unavailable)
}

fn proper(path: &str, prefix: &str) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|s| !s.is_empty() && !s.contains('/'))
}

async fn resolve(manager: &Proxy<'_>, path: &str) -> Result<OwnedObjectPath> {
    let spec = HashMap::from([("path", Variant::from(path))]);
    let reply = manager
        .call_method("ResolveDevice", &(spec, Options::new()))
        .await
        .map_err(|_| Unavailable)?;
    let body = reply.body();
    if body.len() > 16384 {
        return Err(Unavailable);
    }
    let paths: Vec<OwnedObjectPath> = body.deserialize().map_err(|_| Unavailable)?;
    let [object] = paths.as_slice() else {
        return Err(Changed);
    };
    if !proper(object.as_str(), "/org/freedesktop/UDisks2/block_devices/") {
        return Err(Protected);
    }
    Ok(object.clone())
}

fn cstring(value: &[u8]) -> Result<&str> {
    let raw = value.strip_suffix(&[0]).ok_or(Changed)?;
    let text = std::str::from_utf8(raw).map_err(|_| Changed)?;
    if text.is_empty()
        || text
            .chars()
            .any(|c| c.is_control() || crate::text_sanitize::is_bidi_or_invisible_format(c))
    {
        return Err(Changed);
    }
    Ok(text)
}

fn mounted(paths: &[Vec<u8>], expected: Option<&Path>) -> Result<()> {
    match (paths, expected) {
        ([], None) => Ok(()),
        ([one], Some(target)) if media_path(target) && Path::new(cstring(one)?) == target => Ok(()),
        _ => Err(Protected),
    }
}

fn token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-:+".contains(&b))
}

async fn evidence(peer: &Service<'_>, conn: &Connection, q: &RemovableQuery) -> Result<Evidence> {
    let manager = peer.proxy(ROOT, MANAGER).await.map_err(|_| Unavailable)?;
    let owner = manager.destination().clone();
    let bus = DBusProxy::new(conn).await.map_err(|_| Unavailable)?;
    if bus
        .get_connection_unix_user(owner.clone())
        .await
        .map_err(|_| Unavailable)?
        != 0
    {
        return Err(Protected);
    }

    metadata(
        peer,
        &manager,
        &q.device(),
        q.pin.number(),
        q.pin.bytes(),
        q.expected.as_ref().map(|m| m.point.as_path()),
    )
    .await
}

// Typed protocol decoding is testable on a synthetic service without
// relaxing the local root-owner check used by either production entry.
async fn metadata(
    peer: &Service<'_>,
    manager: &Proxy<'_>,
    device: &str,
    number: u64,
    bytes: u64,
    mount: Option<&Path>,
) -> Result<Evidence> {
    let owner = manager.destination().to_string();
    let object = resolve(manager, device).await?;
    let props = peer
        .proxy(object.as_str(), "org.freedesktop.DBus.Properties")
        .await
        .map_err(|_| Unavailable)?;
    if get::<bool>(&props, BLOCK, "HintSystem").await?
        || get::<bool>(&props, BLOCK, "HintIgnore").await?
        || get::<String>(&props, BLOCK, "IdUsage").await? != "filesystem"
    {
        return Err(Protected);
    }
    let path: Vec<u8> = get(&props, BLOCK, "Device").await?;
    if cstring(&path)? != device
        || get::<u64>(&props, BLOCK, "DeviceNumber").await? != number
        || get::<u64>(&props, BLOCK, "Size").await? != bytes
    {
        return Err(Changed);
    }
    // UDisks may ignore supplied mount flags for fstab-managed entries.
    // Refuse any managed volume. Never request GetSecretConfiguration,
    // log configuration values, or move them into the review object.
    let configured: Vec<(String, HashMap<String, OwnedVariant>)> =
        get(&props, BLOCK, "Configuration").await?;
    if !configured.is_empty() {
        return Err(Protected);
    }
    let points: Vec<Vec<u8>> = get(&props, FILESYSTEM, "MountPoints").await?;
    mounted(&points, mount)?;
    let drive: OwnedObjectPath = get(&props, BLOCK, "Drive").await?;
    if !proper(drive.as_str(), "/org/freedesktop/UDisks2/drives/") {
        return Err(Protected);
    }
    let parent = peer
        .proxy(drive.as_str(), "org.freedesktop.DBus.Properties")
        .await
        .map_err(|_| Unavailable)?;
    if !(get::<bool>(&parent, DRIVE, "Removable").await?
        || get::<bool>(&parent, DRIVE, "MediaRemovable").await?
        || get::<String>(&parent, DRIVE, "ConnectionBus")
            .await?
            .eq_ignore_ascii_case("usb"))
    {
        return Err(Protected);
    }
    let uuid: String = get(&props, BLOCK, "IdUUID").await?;
    let kind: String = get(&props, BLOCK, "IdType").await?;
    let read_only: bool = get(&props, BLOCK, "ReadOnly").await?;
    if !token(&uuid) || !token(&kind) || kind == "swap" {
        return Err(Protected);
    }
    let label = super::super::systemd_journal::sanitize_single_line_text(
        &get::<String>(&props, BLOCK, "IdLabel").await?,
        96,
    );
    peer.verify().await.map_err(|_| Changed)?;
    drop(parent);
    drop(props);
    Ok(Evidence {
        owner,
        object,
        drive,
        uuid,
        label,
        kind,
        read_only,
    })
}

pub(super) async fn inspect(q: &RemovableQuery) -> Result<Evidence> {
    q.verify(Some(q.expected.clone())).await?;
    let conn = connect_local().await.map_err(|_| Unavailable)?;
    let peer = service(&conn, true).await?;
    let proof = evidence(&peer, &conn, q).await?;
    q.verify(Some(q.expected.clone())).await?;
    Ok(proof)
}

async fn send(fs: &Proxy<'_>, action: MediaAction) -> Result<Option<String>> {
    Ok(match action {
        MediaAction::Unmount => {
            fs.call::<_, _, ()>("Unmount", &(Options::new(),))
                .await
                .map_err(|_| Rejected)?;
            None
        }
        action => {
            let flags = if action == MediaAction::MountReadOnly {
                "ro,nosuid,nodev,noexec"
            } else {
                "rw,nosuid,nodev,noexec"
            };
            let options = HashMap::from([("options", Variant::from(flags))]);
            let path: String = fs.call("Mount", &(options,)).await.map_err(|_| Rejected)?;
            Some(path)
        }
    })
}

pub(super) async fn apply(q: &RemovableQuery, old: &Evidence, action: MediaAction) -> Result<()> {
    q.verify(Some(q.expected.clone())).await?;
    let conn = connect_local().await.map_err(|_| Unavailable)?;
    let peer = service(&conn, false).await?;
    if &evidence(&peer, &conn, q).await? != old {
        return Err(Changed);
    }
    let fs = peer
        .proxy(old.object.as_str(), FILESYSTEM)
        .await
        .map_err(|_| Unavailable)?;
    q.verify(Some(q.expected.clone())).await?;
    peer.verify().await.map_err(|_| Changed)?;
    let requested = send(&fs, action).await?;
    // Completion is observational. Never repeat, roll back another
    // program's mount, or claim that the whole disk can be unplugged.
    peer.verify().await.map_err(|_| Unconfirmed)?;
    let current = q.verify(None).await.map_err(|_| Unconfirmed)?;
    confirm(requested, current, action)
}

fn confirm(
    requested: Option<String>,
    current: Option<super::mounts::Mount>,
    action: MediaAction,
) -> Result<()> {
    match (requested, current) {
        (None, None) if action == MediaAction::Unmount => Ok(()),
        (Some(path), Some(row))
            if action != MediaAction::Unmount
                && row.restricted
                && Path::new(&path) == row.point
                && row.readonly == (action == MediaAction::MountReadOnly) =>
        {
            Ok(())
        }
        _ => Err(Unconfirmed),
    }
}

#[cfg(test)]
mod tests;
