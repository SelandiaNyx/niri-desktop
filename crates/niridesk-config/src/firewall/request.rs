//! Six bounded arguments, one action. There is no shell fragment, interface
//! name, host, context switch, numeric deletion, reload or arbitrary package.
//! Position is accepted only for reinserting a precise UFW rule on undo.

use super::{Backend, Issue, Result};
use crate::proof;

pub const VERSION: &str = "firewall-v1";
pub(super) const LIMIT: usize = 1024;

pub(super) fn valid_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && !value.starts_with(['-', '.'])
        && !value.contains("..")
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Port {
    pub(super) first: u16,
    pub(super) last: u16,
    pub(super) protocol: &'static str,
}

impl Port {
    pub fn parse(key: &str) -> Option<Self> {
        let (numbers, proto) = key.split_once('/')?;
        let protocol = match proto {
            "tcp" => "tcp",
            "udp" => "udp",
            _ => return None,
        };
        let (lo, hi) = numbers.split_once('-').unwrap_or((numbers, numbers));
        let item = Self {
            first: lo.parse().ok()?,
            last: hi.parse().ok()?,
            protocol,
        };
        (item.first != 0 && item.last >= item.first && item.key() == key).then_some(item)
    }
    pub(super) fn numbers(self, separator: char) -> String {
        if self.first == self.last {
            self.first.to_string()
        } else {
            format!("{}{separator}{}", self.first, self.last)
        }
    }
    pub(super) fn key(self) -> String {
        format!("{}/{}", self.numbers('-'), self.protocol)
    }
    pub(super) fn overlaps(self, other: Self) -> bool {
        self.protocol == other.protocol && self.first <= other.last && self.last >= other.first
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    EnableUfw(bool),
    Ufw {
        v6: bool,
        allow: bool,
        add: bool,
        port: Port,
        insert: Option<usize>,
    },
    Zone {
        zone: String,
        permanent: bool,
        add: bool,
        key: String,
    },
}

impl Action {
    pub fn backend(&self) -> Backend {
        match self {
            Self::Zone { .. } => Backend::Firewalld,
            _ => Backend::Ufw,
        }
    }

    fn parts(&self) -> [String; 3] {
        match self {
            Self::EnableUfw(enable) => [
                (if *enable { "enable" } else { "disable" }).into(),
                "ufw".into(),
                "none".into(),
            ],
            Self::Ufw {
                v6,
                allow,
                add,
                port,
                insert,
            } => [
                format!(
                    "{}-{}-{}",
                    if *add { "add" } else { "remove" },
                    if *allow { "allow" } else { "deny" },
                    insert.unwrap_or(0)
                ),
                (if *v6 { "v6" } else { "v4" }).into(),
                port.key(),
            ],
            Self::Zone {
                zone,
                permanent,
                add,
                key,
            } => [
                format!(
                    "{}-{}",
                    if *add { "add" } else { "remove" },
                    if *permanent { "saved" } else { "live" }
                ),
                zone.clone(),
                key.clone(),
            ],
        }
    }

    fn parse(op: &str, scope: &str, key: &str) -> Option<Self> {
        let item = match (op, scope, key) {
            ("enable" | "disable", "ufw", "none") => Self::EnableUfw(op == "enable"),
            ("add-live" | "remove-live" | "add-saved" | "remove-saved", _, _)
                if valid_name(scope)
                    && (Port::parse(key).is_some()
                        || key.strip_prefix("service:").is_some_and(valid_name)) =>
            {
                Self::Zone {
                    zone: scope.into(),
                    permanent: op.ends_with("-saved"),
                    add: op.starts_with("add-"),
                    key: key.to_owned(),
                }
            }
            (_, "v4" | "v6", _) => {
                let (verb, rest) = op.split_once('-')?;
                let (policy, position) = rest.split_once('-')?;
                let add = verb == "add";
                let index = position.parse::<usize>().ok()?;
                if !matches!(verb, "add" | "remove")
                    || !matches!(policy, "allow" | "deny")
                    || index > 2 * LIMIT
                    || (!add && index != 0)
                {
                    return None;
                }
                Self::Ufw {
                    v6: scope == "v6",
                    allow: policy == "allow",
                    add,
                    port: Port::parse(key)?,
                    insert: (index != 0).then_some(index),
                }
            }
            _ => return None,
        };
        (item.parts().each_ref().map(String::as_str) == [op, scope, key]).then_some(item)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub(super) action: Action,
    pub(super) version: String,
    issued: i64,
    actor: u32,
    nonce: String,
}

impl Request {
    pub fn new(actor: u32, action: Action, version: &str) -> Result<Self> {
        let request = Self {
            action,
            version: version.to_owned(),
            actor,
            issued: Self::tick(),
            nonce: proof::new_nonce().map_err(|_| Issue::Unreadable)?,
        };
        if Self::parse(&request.arguments()).as_ref() != Some(&request) {
            return Err(Issue::Invalid);
        }
        Ok(request)
    }

    pub fn arguments(&self) -> [String; 6] {
        let [op, scope, key] = self.action.parts();
        [
            VERSION.into(),
            op,
            scope,
            key,
            self.version.clone(),
            format!("{}.{}.{}", self.actor, self.issued, self.nonce),
        ]
    }

    pub fn parse(args: &[String]) -> Option<Self> {
        let [wire, op, scope, key, version, stamp] = args else {
            return None;
        };
        if wire != VERSION || !proof::is_token(version) || args.iter().any(|a| a.len() > 128) {
            return None;
        }
        let action = Action::parse(op, scope, key)?;
        let (uid, time) = stamp.split_once('.')?;
        let (issued, nonce) = time.split_once('.')?;
        let actor = uid.parse::<u32>().ok()?;
        let request = Self {
            action,
            version: version.clone(),
            actor,
            issued: issued.parse().ok()?,
            nonce: nonce.to_owned(),
        };
        if matches!(actor, 0 | u32::MAX)
            || request.issued < 0
            || !proof::is_token(nonce)
            || request.arguments() != *args
        {
            return None;
        }
        Some(request)
    }

    pub fn action(&self) -> &Action {
        &self.action
    }
    pub fn actor(&self) -> u32 {
        self.actor
    }
    pub fn tick() -> i64 {
        crate::services::Request::tick()
    }
    pub fn timely(&self, now: i64) -> bool {
        now.checked_sub(self.issued)
            .is_some_and(|age| (0..55).contains(&age))
    }
    pub fn receipt(&self) -> String {
        proof::content(VERSION, Some(&self.arguments().join("\n")))
    }
}
