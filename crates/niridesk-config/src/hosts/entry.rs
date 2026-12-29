//! Strict syntax shared by the graphical editor and privileged hosts validator.
//! The first hostname stays canonical. Additional names are aliases. Entries
//! on other lines may legitimately use the same name for another address.

use std::collections::HashSet;
use std::net::IpAddr;

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Entry {
    pub ip: String,
    pub hostnames: Vec<String>,
    pub comment: Option<String>,
}

pub(super) fn control(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' |
        '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

pub(super) fn trim(text: &str) -> &str {
    text.trim_matches([' ', '\t'])
}

pub fn ip(text: &str) -> Result<String, String> {
    trim(text)
        .parse::<IpAddr>()
        .map(|value| value.to_string())
        .map_err(|_| "invalid IPv4 or IPv6 address".into())
}

pub fn hostname(text: &str) -> Result<String, String> {
    let value = trim(text);
    let plain = value.strip_suffix('.').unwrap_or(value);
    if plain.is_empty()
        || plain.len() > 253
        || plain.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return Err("invalid hosts name or label length".into());
    }
    Ok(value.to_owned())
}

pub(super) fn key(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

pub(super) fn reserved(name: &str) -> bool {
    matches!(
        name,
        "localhost"
            | "localhost4"
            | "localhost6"
            | "localhost.localdomain"
            | "localhost4.localdomain4"
            | "localhost6.localdomain6"
            | "ip6-localhost"
            | "ip6-loopback"
            | "ip6-localnet"
            | "ip6-mcastprefix"
            | "ip6-allnodes"
            | "ip6-allrouters"
            | "ip6-allhosts"
            | "broadcasthost"
    ) || name.ends_with(".localhost")
        || name.ends_with(".localhost.localdomain")
}

fn names<'a>(tokens: impl Iterator<Item = &'a str>) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (i, token) in tokens.enumerate() {
        if i >= 16 {
            return Err("at most 16 names per hosts entry".into());
        }
        let name = hostname(token)?;
        if seen.insert(key(&name)) {
            out.push(name);
        }
    }
    if out.is_empty() {
        return Err("at least one hostname is required".into());
    }
    Ok(out)
}

pub fn hostnames(text: &str) -> Result<Vec<String>, String> {
    if text.len() > 8192 || text.chars().any(|c| c != '\t' && control(c)) {
        return Err("invalid hosts name list".into());
    }
    names(text.split_ascii_whitespace())
}

fn comment(text: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = text else { return Ok(None) };
    if value.chars().any(control) {
        return Err("control/bidi character in hosts comment".into());
    }
    let value = value.trim().trim_start_matches('#').trim();
    if value.len() > 120 {
        return Err("hosts comment exceeds 120 bytes".into());
    }
    Ok((!value.is_empty()).then(|| value.to_owned()))
}

impl Entry {
    pub fn validated(&self) -> Result<Self, String> {
        Ok(Self {
            ip: ip(&self.ip)?,
            hostnames: names(self.hostnames.iter().map(String::as_str))?,
            comment: comment(self.comment.as_deref())?,
        })
    }

    pub(super) fn parse(line: &str) -> Result<Option<Self>, String> {
        let (body, notes) = line
            .split_once('#')
            .map_or((line, None), |(left, right)| (left, Some(right)));
        let mut words = body.split_ascii_whitespace();
        let Some(address) = words.next() else {
            return Ok(None);
        };
        // Reject the entire row if any token is invalid. Filtering out a
        // malformed alias would delete the user's text on the next save.
        Ok(Some(Self {
            ip: ip(address)?,
            hostnames: names(words)?,
            comment: comment(notes.map(trim))?,
        }))
    }

    pub(super) fn append_to(&self, out: &mut String, eol: &str) {
        out.push_str(&self.ip);
        for host in &self.hostnames {
            out.push(' ');
            out.push_str(host);
        }
        if let Some(comment) = &self.comment {
            out.push_str(" # ");
            out.push_str(comment);
        }
        out.push_str(eol);
    }
}
