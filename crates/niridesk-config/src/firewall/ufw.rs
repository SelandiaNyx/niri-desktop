//! UFW is both an on-disk policy and an applied rule set. Read every
//! configured family, preserve unrelated tuples and comments, require the
//! privileged runtime report to agree before and after a single change.
//! A list index is never sufficient authority to delete a rule.

use super::{Action, Command, File, Issue, Monitor, Port, Result, Tool, request::LIMIT};
use crate::proof;
mod scaffold;

#[derive(Clone, PartialEq, Eq)]
pub struct Ufw {
    pub enabled: bool,
    pub ipv4: Vec<String>,
    pub ipv6: Option<Vec<String>>,
    pub issue: Option<Issue>,
}

pub fn setting(raw: &str, key: &str) -> Result<bool> {
    let mut values = raw.lines().filter_map(|line| {
        let (name, value) = line.split('#').next()?.split_once('=')?;
        (name.trim() == key).then_some(value.trim())
    });
    match (values.next(), values.next()) {
        (Some("yes" | "\"yes\"" | "'yes'"), None) => Ok(true),
        (Some("no" | "\"no\"" | "'no'"), None) => Ok(false),
        _ => Err(Issue::Unreadable),
    }
}

fn address(v6: bool) -> &'static str {
    if v6 { "::/0" } else { "0.0.0.0/0" }
}

fn key(v6: bool, port: Port, allow: bool) -> String {
    let any = address(v6);
    let policy = if allow { "allow" } else { "deny" };
    format!(
        "{policy} {} {} {any} any {any} in",
        port.protocol,
        port.numbers(':')
    )
}

fn rule(v6: bool, text: &str) -> Option<(Port, bool)> {
    let text = match text.split_once(" comment=") {
        Some((plain, hex))
            if !hex.is_empty()
                && hex.len().is_multiple_of(2)
                && hex.bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            plain
        }
        Some(_) => return None,
        None => text,
    };
    let mut fields = text.split_ascii_whitespace();
    let allow = fields.next()? == "allow";
    let proto = fields.next()?;
    let numbers = fields.next()?.replace(':', "-");
    let port = Port::parse(&format!("{numbers}/{proto}"))?;
    (text == key(v6, port, allow)).then_some((port, allow))
}

fn canonical(v6: bool, text: &str) -> Option<String> {
    let (port, allow) = rule(v6, text)?;
    let chain = if v6 { "ufw6" } else { "ufw" };
    let switch = if port.first == port.last {
        "--dport"
    } else {
        "-m multiport --dports"
    };
    let jump = if allow { "ACCEPT" } else { "DROP" };
    Some(format!(
        "-A {chain}-user-input -p {} {switch} {} -j {jump}",
        port.protocol,
        port.numbers(':')
    ))
}

pub fn tuples(v6: bool, raw: &str) -> Result<(Vec<String>, bool)> {
    let (head, rest) = raw.split_once("### RULES ###\n").ok_or(Issue::Unreadable)?;
    let prefix = if v6 { "ufw6-" } else { "ufw-" };
    let Some((body, tail)) = rest.split_once("### END RULES ###\n") else {
        if scaffold::pristine(head, rest, prefix) {
            return Ok((vec![], true));
        }
        return Err(Issue::Unreadable);
    };
    if !head.starts_with("*filter\n") || tail.lines().last() != Some("COMMIT") {
        return Err(Issue::Unreadable);
    }
    let mut safe = scaffold::header(head, prefix) && scaffold::trailer(tail, prefix);
    let mut keys = Vec::new();
    let mut expected = None;
    for line in body.lines().filter(|l| !l.is_empty()) {
        if let Some(tuple) = line.strip_prefix("### tuple ### ") {
            if keys.len() >= LIMIT || tuple.len() > 4096 {
                return Err(Issue::Unreadable);
            }
            safe &= expected.is_none();
            expected = canonical(v6, tuple);
            safe &= expected.is_some();
            keys.push(tuple.to_owned());
        } else {
            safe &= expected.take().as_deref() == Some(line);
        }
    }
    Ok((keys, safe && expected.is_none()))
}

impl Ufw {
    pub(super) fn read(io: &mut impl Monitor) -> Result<(Self, String, bool)> {
        Self::read_with(|file| io.read(file))
    }

    /// The readable family remains visible on a partial read. A partial
    /// inventory is never authoritative enough to mutate either family.
    pub fn read_with(mut load: impl FnMut(File) -> Result<String>) -> Result<(Self, String, bool)> {
        let mut file = |key: File| {
            let raw = load(key)?;
            if raw.len() > key.limit() {
                return Err(Issue::Unreadable);
            }
            Ok(raw)
        };
        let config = file(File::Config)?;
        let defaults = file(File::Defaults)?;
        let enabled = setting(&config, "ENABLED")?;
        let v6 = setting(&defaults, "IPV6")?;
        let mut proofs = vec![
            proof::content("config", Some(&config)),
            proof::content("defaults", Some(&defaults)),
        ];
        let mut issue = None;
        let mut read = |key: File| {
            let keys = file(key).and_then(|raw| {
                proofs.push(proof::content(key.path(), Some(&raw)));
                tuples(key == File::Ipv6, &raw)
            });
            match keys {
                Ok((rows, true)) => rows,
                Ok((rows, false)) => {
                    issue.get_or_insert(Issue::Protected);
                    rows
                }
                Err(_) => {
                    issue = Some(Issue::Unreadable);
                    vec![]
                }
            }
        };
        let ipv4 = read(File::Ipv4);
        let ipv6 = v6.then(|| read(File::Ipv6));
        Ok((
            Self {
                enabled,
                ipv4,
                ipv6,
                issue,
            },
            proofs.join("."),
            issue.is_none(),
        ))
    }

    pub(super) fn edit(&mut self, action: &Action) -> Result<Command> {
        if let Some(issue) = self.issue {
            return Err(issue);
        }
        if let Action::EnableUfw(enable) = action {
            if *enable == self.enabled {
                return Err(Issue::Stale);
            }
            self.enabled = *enable;
            return Ok(Command::new(
                Tool::Ufw,
                if *enable {
                    &["--force", "enable"]
                } else {
                    &["disable"]
                },
            ));
        }
        let Action::Ufw {
            v6,
            allow,
            add,
            port,
            insert,
        } = *action
        else {
            return Err(Issue::Invalid);
        };
        let offset = if v6 { self.ipv4.len() } else { 0 };
        let rows = if v6 {
            self.ipv6.as_mut().ok_or(Issue::Protected)?
        } else {
            &mut self.ipv4
        };
        let desired = key(v6, port, allow);
        let mut found = None;
        for (index, existing) in rows.iter().enumerate() {
            let (other, _) = rule(v6, existing).ok_or(Issue::Protected)?;
            if other.overlaps(port) {
                if add || existing != &desired || found.is_some() {
                    return Err(Issue::Protected);
                }
                found = Some(index);
            }
        }
        let mut args = Vec::new();
        if add {
            if rows.len() >= LIMIT {
                return Err(Issue::Protected);
            }
            if let Some(pos) = insert {
                let index = pos
                    .checked_sub(offset + 1)
                    .filter(|i| *i < rows.len())
                    .ok_or(Issue::Invalid)?;
                rows.insert(index, desired);
                args.extend(["insert".to_owned(), pos.to_string()]);
            } else {
                rows.push(desired)
            }
        } else {
            rows.remove(found.ok_or(Issue::Stale)?);
            args.push("delete".into());
        }
        args.extend(
            [
                if allow { "allow" } else { "deny" },
                "in",
                "proto",
                port.protocol,
                "from",
                address(v6),
                "to",
                "any",
                "port",
            ]
            .map(str::to_owned),
        );
        args.push(port.numbers(':'));
        Ok(Command {
            tool: Tool::Ufw,
            args,
        })
    }

    pub(super) fn check_runtime(&self, raw: &str) -> Result<()> {
        if !self.enabled {
            return if raw.trim() == "Status: inactive" {
                Ok(())
            } else {
                Err(Issue::Conflict)
            };
        }
        let mut lines = raw.lines().filter(|l| !l.trim().is_empty());
        if lines.next() != Some("Status: active") {
            return Err(Issue::Conflict);
        }
        let mut expected = std::iter::once((false, &self.ipv4))
            .chain(self.ipv6.as_ref().map(|v| (true, v)))
            .flat_map(|(v6, rows)| rows.iter().map(move |k| (v6, k)))
            .enumerate();
        for text in lines {
            let text = text.trim();
            if text.starts_with("To ") || text.starts_with("-- ") {
                continue;
            }
            let (i, (v6, key)) = expected.next().ok_or(Issue::Protected)?;
            let (index, data) = text
                .strip_prefix('[')
                .and_then(|s| s.split_once(']'))
                .ok_or(Issue::Protected)?;
            if index.trim().parse::<usize>().ok() != Some(i + 1) {
                return Err(Issue::Protected);
            }
            let (port, allow) = rule(v6, key).ok_or(Issue::Protected)?;
            let action = if allow { "ALLOW" } else { "DENY" };
            let family = if v6 { " (v6)" } else { "" };
            let expected = format!(
                "{}/{}{family} {action} IN Anywhere{family}",
                port.numbers(':'),
                port.protocol
            );
            let data = data
                .split('#')
                .next()
                .unwrap_or("")
                .split_ascii_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if data != expected {
                return Err(Issue::Protected);
            }
        }
        expected
            .next()
            .is_none()
            .then_some(())
            .ok_or(Issue::Protected)
    }
}
