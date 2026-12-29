//! Stop-only firewalld audit inside the authorized writer. Stopping the
//! daemon drops runtime-only rules, not just the selected zone. Compare the
//! object families which firewalld itself handles in runtimeToPermanent,
//! without ever calling that mutating method. No rule data leaves the helper.

use super::{
    Issue, Monitor, Result,
    daemon::{Zone, call, query},
};
use serde_json::Value;
use std::collections::BTreeSet;

const NAME: &str = "org.fedoraproject.FirewallD1";
const ROOT: &str = "/org/fedoraproject/FirewallD1";
const CONFIG: &str = "org.fedoraproject.FirewallD1.config";
const CONF: &str = "/org/fedoraproject/FirewallD1/config";
const BLOCK: Issue = Issue::Protected;
// Each inventory goes through the same fixed binary, owner, per-message
// byte ceiling and absolute transaction deadline. Keep just one object in
// memory at a time and stop at the first unsupported reply.
const MAX_OBJECTS: usize = 640;

struct Family {
    kind: &'static str,
    interface: &'static str,
    list: &'static str,
    read: &'static str,
    saved: &'static str,
    signature: &'static str,
}

const FAMILIES: &[Family] = &[
    Family {
        kind: "Zone",
        interface: "org.fedoraproject.FirewallD1.zone",
        list: "getZones",
        read: "getZoneSettings2",
        saved: "getSettings2",
        signature: "a{sv}",
    },
    Family {
        kind: "Policy",
        interface: "org.fedoraproject.FirewallD1.policy",
        list: "getPolicies",
        read: "getPolicySettings",
        saved: "getSettings",
        signature: "a{sv}",
    },
    Family {
        kind: "Service",
        interface: NAME,
        list: "listServices",
        read: "getServiceSettings2",
        saved: "getSettings2",
        signature: "a{sv}",
    },
    Family {
        kind: "IcmpType",
        interface: NAME,
        list: "listIcmpTypes",
        read: "getIcmpTypeSettings",
        saved: "getSettings",
        signature: "(sssas)",
    },
    Family {
        kind: "Helper",
        interface: NAME,
        list: "getHelpers",
        read: "getHelperSettings",
        saved: "getSettings",
        signature: "(sssssa(ss))",
    },
];

fn names(value: &Value, limit: usize) -> Result<BTreeSet<&str>> {
    let items = value.as_array().ok_or(BLOCK)?;
    if items.len() > limit {
        return Err(BLOCK);
    }
    let mut set = BTreeSet::new();
    for item in items {
        let name = item.as_str().ok_or(BLOCK)?;
        if name.is_empty()
            || name.len() > 128
            || name.starts_with('-')
            || name.chars().any(char::is_control)
            || !set.insert(name)
        {
            return Err(BLOCK);
        }
    }
    Ok(set)
}

fn compare(actual: Value, saved: Value, signature: &str) -> Result<()> {
    let known = match signature {
        "a{sv}" => actual.as_object().is_some_and(|object| {
            object
                .values()
                .all(|v| v.get("type").and_then(Value::as_str).is_some() && v.get("data").is_some())
        }),
        "(sssas)" => actual.as_array().is_some_and(|a| a.len() == 4),
        "(sssssa(ss))" => actual.as_array().is_some_and(|a| a.len() == 6),
        _ => false,
    };
    if !known || actual != saved {
        return Err(BLOCK);
    }
    Ok(())
}

impl Family {
    fn inspect(&self, io: &mut impl Monitor, peer: &str, remaining: &mut usize) -> Result<()> {
        let list = format!("get{}Names", self.kind);
        let current = query(
            io,
            &call(peer, ROOT, self.interface, self.list, &[]),
            &["as"],
        )?;
        let saved = query(io, &call(peer, CONF, CONFIG, &list, &[]), &["as"])?;
        let inventory = names(&current, *remaining)?;
        if inventory != names(&saved, *remaining)? {
            return Err(BLOCK);
        }
        *remaining -= inventory.len();
        let lookup = format!("get{}ByName", self.kind);
        let lower = self.kind.to_ascii_lowercase();
        let prefix = format!("{CONF}/{lower}/");
        let interface = format!("{CONFIG}.{lower}");
        for name in inventory {
            let path = query(io, &call(peer, CONF, CONFIG, &lookup, &["s", name]), &["o"])?;
            let path = path.as_str().ok_or(BLOCK)?;
            if !path.strip_prefix(&prefix).is_some_and(|n| {
                !n.is_empty() && n.len() <= 16 && n.bytes().all(|b| b.is_ascii_digit())
            }) {
                return Err(BLOCK);
            }
            let actual = query(
                io,
                &call(peer, ROOT, self.interface, self.read, &["s", name]),
                &[self.signature],
            )?;
            let saved = query(
                io,
                &call(peer, path, &interface, self.saved, &[]),
                &[self.signature],
            )?;
            compare(actual, saved, self.signature)?;
        }
        Ok(())
    }
}

fn extras(io: &mut impl Monitor, peer: &str) -> Result<()> {
    if query(io, &call(peer, ROOT, NAME, "queryPanicMode", &[]), &["b"])?.as_bool() != Some(false) {
        return Err(BLOCK);
    }
    // A timed member or a direct passthrough has no durable inverse.
    let mut empty = |path, interface, method, signature| {
        let values = query(io, &call(peer, path, interface, method, &[]), &[signature])?;
        if !values.as_array().is_some_and(Vec::is_empty) {
            return Err(BLOCK);
        }
        Ok(())
    };
    empty(
        ROOT,
        "org.fedoraproject.FirewallD1.ipset",
        "getIPSets",
        "as",
    )?;
    empty(CONF, CONFIG, "getIPSetNames", "as")?;
    for (path, interface) in [
        (ROOT, "org.fedoraproject.FirewallD1.direct"),
        (CONF, "org.fedoraproject.FirewallD1.config.direct"),
    ] {
        for (method, sig) in [
            ("getAllChains", "a(sss)"),
            ("getAllRules", "a(sssias)"),
            ("getAllPassthroughs", "a(sas)"),
        ] {
            empty(path, interface, method, sig)?;
        }
    }
    Ok(())
}

impl Zone {
    pub fn audit_stop(&self, io: &mut impl Monitor) -> Result<()> {
        self.verify_stop(io)?;
        let peer = &self.owner;
        extras(io, peer)?;
        let mut remaining = MAX_OBJECTS;
        // The largest, least volatile family is checked before policies
        // and zones. Recheck bindings, stop guards and the selected zone
        // last, immediately before dispatch.
        for index in [2, 3, 4, 1, 0] {
            FAMILIES[index].inspect(io, peer, &mut remaining)?;
        }
        extras(io, peer)?;
        let mut latest = Self::read(io, true)?;
        latest.authorize(io)?;
        if latest != *self {
            return Err(Issue::Stale);
        }
        latest.verify_stop(io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn reject_partial_or_untrusted_inventory_and_different_typed_settings() {
        for invalid in [
            json!(["foo", "foo"]),
            json!(["x", "y", "z"]),
            json!(["--target"]),
            json!([null]),
            json!(false),
        ] {
            assert_eq!(names(&invalid, 2), Err(BLOCK));
        }
        let ordered = json!(["a", "b"]);
        let reversed = json!(["b", "a"]);
        assert_eq!(names(&ordered, 2), names(&reversed, 2));
        let active = json!({"ports":{"type":"a(ss)","data":[["80","tcp"]]}});
        assert!(compare(active.clone(), active.clone(), "a{sv}").is_ok());
        for saved in [
            json!({}),
            json!({"ports":{"type":"a(ss)","data":[["81","tcp"]]}}),
            json!({"ports":{"type":"aas","data":[["80","tcp"]]}}),
        ] {
            assert_eq!(compare(active.clone(), saved, "a{sv}"), Err(BLOCK));
        }
        assert_eq!(compare(json!([]), json!([]), "(sssas)"), Err(BLOCK));
    }
}
