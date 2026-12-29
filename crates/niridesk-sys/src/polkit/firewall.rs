//! No-dialog preflight for firewalld's two public zone queries. The
//! server performs its own CheckAuthorization with interaction enabled
//! even for callers which forbade interactive D-Bus replies. On a
//! restricted installation, refuse a challenge before sending the read.
//! This function never requests a policy needed to view or edit rules.

use crate::dbus_services::passive::{Service, connect_local};
use niridesk_config::firewall::{Issue, Result};
use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};
use zbus::{Connection, Variant, fdo::DBusProxy};

const ACTION: &str = "org.fedoraproject.FirewallD1.info";
const NAME: &str = "org.fedoraproject.FirewallD1";
const PATH: &str = "/org/fedoraproject/FirewallD1";
const ZONE: &str = "org.fedoraproject.FirewallD1.zone";
const AUTH: &str = "org.freedesktop.PolicyKit1";
const AUTH_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const AUTH_IFACE: &str = "org.freedesktop.PolicyKit1.Authority";
const NO: Issue = Issue::Protected;
type Check<'a> = (
    (&'a str, HashMap<&'a str, Variant<'a>>),
    &'a str,
    HashMap<&'a str, &'a str>,
    u32,
    &'a str,
);
type Answer = (bool, bool, HashMap<String, String>);

fn request(subject: &str) -> Check<'_> {
    (
        (
            "system-bus-name",
            HashMap::from([("name", Variant::from(subject))]),
        ),
        ACTION,
        HashMap::new(),
        0,
        "",
    )
}

async fn check(conn: &Connection) -> Result<()> {
    let authority = Service::existing(conn, AUTH).await.map_err(|_| NO)?;
    let proxy = authority
        .proxy(AUTH_PATH, AUTH_IFACE)
        .await
        .map_err(|_| NO)?;
    let subject = conn.unique_name().ok_or(NO)?;
    let (allowed, challenge, details): Answer = proxy
        .call("CheckAuthorization", &request(subject.as_str()))
        .await
        .map_err(|_| NO)?;
    authority.verify().await.map_err(|_| NO)?;
    if !allowed || challenge || details.contains_key("polkit.dismissed") {
        return Err(NO);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Query {
    Default,
    Active,
}

impl Query {
    fn parse(path: &str, interface: &str, method: &str) -> Result<Self> {
        match (path, interface, method) {
            (PATH, NAME, "getDefaultZone") => Ok(Self::Default),
            (PATH, ZONE, "getActiveZones") => Ok(Self::Active),
            _ => Err(NO),
        }
    }

    async fn read(self, owner: &str) -> Result<String> {
        let conn = connect_local().await.map_err(|_| NO)?;
        let peer = Service::existing(&conn, NAME).await.map_err(|_| NO)?;
        let (interface, method) = match self {
            Self::Active => (ZONE, "getActiveZones"),
            Self::Default => (NAME, "getDefaultZone"),
        };
        let proxy = peer.proxy(PATH, interface).await.map_err(|_| NO)?;
        let id = proxy.destination().clone();
        let bus = DBusProxy::new(&conn).await.map_err(|_| NO)?;
        if id.as_str() != owner || bus.get_connection_unix_user(id).await.map_err(|_| NO)? != 0 {
            return Err(Issue::Stale);
        }
        check(&conn).await?;
        let reply = proxy.call_method(method, &()).await.map_err(|_| NO)?;
        peer.verify().await.map_err(|_| Issue::Stale)?;
        let body = reply.body();
        if body.len() > 256 * 1024 {
            return Err(NO);
        }
        // Keep the shared parser and evidence byte-compatible with busctl
        // in the root helper. The user and root never share a bus address.
        let value = match self {
            Self::Active => {
                let zones: BTreeMap<String, BTreeMap<String, Vec<String>>> =
                    body.deserialize().map_err(|_| NO)?;
                serde_json::json!({"type":"a{sa{sas}}","data":[zones]})
            }
            Self::Default => {
                let zone: String = body.deserialize().map_err(|_| NO)?;
                serde_json::json!({"type":"s","data":[zone]})
            }
        };
        let output = value.to_string();
        if output.len() > 256 * 1024 {
            return Err(NO);
        }
        Ok(output)
    }
}

/// Only the existing spawn_blocking firewall worker calls this adapter.
/// Keep the caller's total observation budget, including D-Bus setup.
pub(crate) fn read_public(args: &[&str], budget: Duration) -> Result<String> {
    let [_, _, _, _, _, _, "call", owner, path, interface, method] = args else {
        return Err(NO);
    };
    let query = Query::parse(path, interface, method)?;
    let runtime = tokio::runtime::Handle::try_current().map_err(|_| NO)?;
    runtime.block_on(async {
        tokio::time::timeout(budget.min(Duration::from_secs(2)), query.read(owner))
            .await
            .map_err(|_| Issue::Unreadable)?
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn never_prompt_or_route_config_methods_to_the_firewall_observer() {
        let msg = zbus::Message::method_call(AUTH_PATH, "CheckAuthorization")
            .build(&request(":1.307"))
            .unwrap();
        let body = msg.body();
        let ((kind, fields), action, context, flags, cancel): Check<'_> =
            body.deserialize().unwrap();
        assert_eq!(
            (kind, action, flags, cancel),
            ("system-bus-name", ACTION, 0, "")
        );
        assert_eq!(fields.len(), 1);
        assert!(context.is_empty());
        assert!(Query::parse(PATH, ZONE, "getActiveZones").is_ok());
        assert!(Query::parse(PATH, NAME, "getDefaultZone").is_ok());
        for method in [
            "getPorts",
            "getServices",
            "getZoneByName",
            "addPort",
            "stop",
        ] {
            assert!(Query::parse(PATH, ZONE, method).is_err());
        }
    }
}
