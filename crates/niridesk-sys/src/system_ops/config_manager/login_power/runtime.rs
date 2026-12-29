//! Observe an existing local login manager only on explicit inspection.
//! No auto-start, GetAll, per-session data, inhibitor identities, ACPI,
//! dock detection or hardware queries. Properties can vary across versions.

mod unit;
use super::{Action, Key};
use crate::dbus_services::passive;
use std::time::Duration;
use zbus::{Connection, OwnedVariant, Proxy, fdo::DBusProxy, proxy::MethodFlags};

const SERVICE: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Loaded {
    #[default]
    Unknown,
    InheritLid,
    Action(Action),
}

impl Loaded {
    fn from_property(key: Key, raw: Option<&str>) -> Self {
        match raw {
            Some("") if key == Key::External => Self::InheritLid,
            Some(v) => Action::parse(v).map_or(Self::Unknown, Self::Action),
            None => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Inhibitors {
    pub power: bool,
    pub lid: bool,
    pub sleep: bool,
    pub shutdown: bool,
}

impl Inhibitors {
    fn parse(value: Option<&str>) -> Option<Self> {
        let mut result = Self::default();
        let text = value?;
        if !text.is_empty() {
            for name in text.split(':') {
                match name {
                    "handle-power-key" => result.power = true,
                    "handle-lid-switch" => result.lid = true,
                    "sleep" => result.sleep = true,
                    "shutdown" => result.shutdown = true,
                    "idle"
                    | "handle-suspend-key"
                    | "handle-hibernate-key"
                    | "handle-reboot-key" => (),
                    _ => return None,
                }
            }
        }
        Some(result)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Runtime {
    loaded: [Loaded; 5],
    verified_unit: bool,
    pub block: Option<Inhibitors>,
    pub weak: Option<Inhibitors>,
    pub delay: Option<Inhibitors>,
}

impl Runtime {
    pub fn standard_unit(self) -> bool {
        self.verified_unit
    }
    pub fn action(self, key: Key) -> Loaded {
        self.loaded[key as usize]
    }
}

async fn property(proxy: &Proxy<'_>, name: &'static str) -> Option<String> {
    let value: OwnedVariant = proxy
        .call_with_flags("Get", MethodFlags::NO_AUTO_START, &(MANAGER, name))
        .await
        .ok()??;
    let value = String::try_from(value).ok()?;
    (value.len() <= 384).then_some(value)
}

async fn sample(proxy: &Proxy<'_>) -> Runtime {
    let mut view = Runtime::default();
    for key in Key::ALL {
        let raw = property(proxy, key.name()).await;
        view.loaded[key as usize] = Loaded::from_property(key, raw.as_deref());
    }
    view.block = Inhibitors::parse(property(proxy, "BlockInhibited").await.as_deref());
    view.weak = Inhibitors::parse(property(proxy, "BlockWeakInhibited").await.as_deref());
    view.delay = Inhibitors::parse(property(proxy, "DelayInhibited").await.as_deref());
    view
}

async fn read(connection: &Connection, name: &'static str, uid: u32) -> Option<Runtime> {
    let service = passive::Service::existing(connection, name).await.ok()?;
    let properties = service
        .proxy(PATH, "org.freedesktop.DBus.Properties")
        .await
        .ok()?;
    let bus = DBusProxy::new(connection).await.ok()?;
    if bus
        .get_connection_unix_user(properties.destination().clone())
        .await
        .ok()?
        != uid
    {
        return None;
    }
    // Do not present observations spanning a service restart, policy
    // reload, or inhibitor change as a single, coherent snapshot.
    let mut first = sample(&properties).await;
    let verified_unit = unit::verified(connection, &bus, &properties).await;
    let second = sample(&properties).await;
    service.verify().await.ok()?;
    if first != second || first == Runtime::default() {
        return None;
    }
    first.verified_unit = verified_unit;
    Some(first)
}

pub async fn running() -> Option<Runtime> {
    tokio::time::timeout(Duration::from_secs(3), async {
        let connection = passive::connect_local().await.ok()?;
        read(&connection, SERVICE, 0).await
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests;
