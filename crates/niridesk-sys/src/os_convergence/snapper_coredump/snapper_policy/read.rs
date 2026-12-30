//! Snapper's native ListConfigs reply is a(ssa{ss}). Unlike GetConfig and
//! ListSnapshots, it is available to users without snapshot ACL membership.
//! Discard unrelated configurations and never display or journal raw maps.
//! Only the explicit load/review path can wake the system's Snapper service.

use std::{collections::BTreeMap, time::Duration};

use niridesk_config::proof;
use zbus::{Connection, fdo::DBusProxy, names::BusName};

use super::super::is_safe_snapper_config_name;
use super::{Field, Issue, SnapperConfig, State, Values};

const NAME: &str = "org.opensuse.Snapper";
const PATH: &str = "/org/opensuse/Snapper";
const SYSTEM: &str = "unix:path=/run/dbus/system_bus_socket";
pub(super) type ConfigList = Vec<(String, String, BTreeMap<String, String>)>;

pub(super) async fn connect() -> Result<Connection, Issue> {
    if std::env::var_os("DBUS_SYSTEM_BUS_ADDRESS")
        .is_some_and(|v| v != SYSTEM && v != "unix:path=/var/run/dbus/system_bus_socket")
    {
        return Err(Issue::Unavailable);
    }
    zbus::connection::Builder::address(SYSTEM)
        .build()
        .await
        .map_err(|_| Issue::Unavailable)
}

// Snapper's DBusMessage.cc transports byte strings as ASCII. Encode the
// already checked CLI volume instead of decoding arbitrary identifiers.
fn wire_path(path: &str) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut result = String::new();
    for b in path.bytes() {
        match b {
            b'\\' => result.push_str("\\\\"),
            128..=255 => {
                result.push_str("\\x");
                result.push(HEX[usize::from(b >> 4)] as char);
                result.push(HEX[usize::from(b & 15)] as char);
            }
            _ => result.push(b as char),
        }
    }
    result
}

pub(super) fn select(config: &SnapperConfig, rows: ConfigList) -> Result<State, Issue> {
    if !is_safe_snapper_config_name(config.name()) || rows.len() > 128 {
        return Err(Issue::Unsupported);
    }
    let mut matching = rows
        .into_iter()
        .filter(|(name, _, _)| name == config.name());
    let (_, volume, mut raw) = matching.next().ok_or(Issue::Changed)?;
    if matching.next().is_some()
        || volume != wire_path(config.subvolume())
        || raw.get("SUBVOLUME") != Some(&volume)
    {
        return Err(Issue::Changed);
    }
    if raw.get("FSTYPE").map(String::as_str) != Some("btrfs") || raw.len() > 512 {
        return Err(Issue::Unsupported);
    }
    let mut values = Values::new();
    for field in Field::ALL {
        if let Some(value) = raw.remove(field.key()) {
            if field.accepts(&value) {
                values.insert(field, value);
            } else {
                // Keep a commitment to malformed/extended settings, too.
                raw.insert(field.key().to_owned(), value);
            }
        }
    }
    if values.is_empty() {
        return Err(Issue::Unsupported);
    }
    let bytes = serde_json::to_vec(&raw).map_err(|_| Issue::Unsupported)?;
    Ok(State {
        config: config.clone(),
        values,
        rest: proof::content_bytes("snapper-policy-other", Some(&bytes)),
    })
}

async fn list(connection: &Connection) -> Result<ConfigList, Issue> {
    let reply = connection
        .call_method(Some(NAME), PATH, Some(NAME), "ListConfigs", &())
        .await
        .map_err(|_| Issue::Unavailable)?;
    let bus = DBusProxy::new(connection)
        .await
        .map_err(|_| Issue::Unavailable)?;
    let owner = bus
        .get_name_owner(BusName::try_from(NAME).map_err(|_| Issue::Unavailable)?)
        .await
        .map_err(|_| Issue::Unavailable)?;
    if reply.header().sender().map(|s| s.as_str()) != Some(owner.as_str())
        || bus
            .get_connection_unix_user((&owner).into())
            .await
            .map_err(|_| Issue::Unavailable)?
            != 0
        || reply.body().len() > 2 * 1024 * 1024
    {
        return Err(Issue::Unavailable);
    }
    reply.body().deserialize().map_err(|_| Issue::Unsupported)
}

pub(super) async fn current(config: &SnapperConfig) -> Result<State, Issue> {
    tokio::time::timeout(Duration::from_secs(6), async {
        let connection = connect().await?;
        select(config, list(&connection).await?)
    })
    .await
    .map_err(|_| Issue::Unavailable)?
}
