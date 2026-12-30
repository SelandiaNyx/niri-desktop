//! Compare explicit kernel-visible mount options. Never export arbitrary
//! values, unknown option names, credentials, usernames or key-file paths.
//! Boot-only instructions are not runtime flags. Positive defaults such as
//! exec and suid are often implicit in the kernel's view of a mount.

use super::{FstabDifference as Diff, decode};
use std::collections::BTreeMap;

// Index by option family so repeated opposites obey the last setting.
const SWITCHES: [(&str, &str); 9] = [
    ("rw", "ro"),
    ("exec", "noexec"),
    ("dev", "nodev"),
    ("suid", "nosuid"),
    ("atime", "noatime"),
    ("diratime", "nodiratime"),
    ("symfollow", "nosymfollow"),
    ("async", "sync"),
    ("norelatime", "relatime"),
];

#[derive(Default)]
pub(super) struct Options<'a> {
    switches: BTreeMap<usize, bool>,
    values: BTreeMap<&'a str, &'a str>,
    pub display: String,
    pub hidden: bool,
    pub optional: bool,
    pub bind: bool,
    pub invalid: bool,
}

fn number(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn numeric(key: &str, value: &str) -> Option<u64> {
    match key {
        "dmask" | "fmask" | "umask" if value.len() <= 5 => u64::from_str_radix(value, 8).ok(),
        "uid" | "gid" | "subvolid" | "pri" => number(value),
        _ => None,
    }
}

impl<'a> Options<'a> {
    pub fn parse(raw: &'a str) -> Self {
        let mut parsed = Self::default();
        let mut visible = Vec::new();
        for (i, opt) in raw.split(',').enumerate() {
            if i >= 128 || opt.len() > 4096 {
                parsed.invalid = true;
                parsed.hidden = true;
                break;
            }
            let mut name = opt;
            if let Some((family, (_, negative))) = SWITCHES
                .iter()
                .enumerate()
                .find(|(_, (yes, no))| opt == *yes || opt == *no)
            {
                parsed.switches.insert(family, opt == *negative);
            } else if let Some((key, value)) = opt.split_once('=') {
                match key {
                    "subvol" | "compress" | "compress-force" if !value.is_empty() => {
                        name = key;
                        parsed.hidden = true;
                    }
                    _ if numeric(key, value).is_some() => (),
                    _ => {
                        parsed.hidden = true;
                        continue;
                    }
                }
                parsed.values.insert(key, value);
            } else {
                match opt {
                    "defaults" | "_netdev" | "user" | "users" | "discard" | "lazytime"
                    | "dirsync" => (),
                    "noauto" | "nofail" => parsed.optional = true,
                    "bind" | "rbind" => parsed.bind = true,
                    _ => {
                        parsed.hidden = true;
                        continue;
                    }
                }
            }
            visible.push(name);
        }
        parsed.display = visible.join(",").chars().take(256).collect();
        parsed
    }

    pub fn priority(&self) -> Option<i64> {
        self.values.get("pri")?.parse().ok()
    }

    pub fn compare(&self, live: &Self, diffs: &mut Vec<Diff>) {
        for (&family, &negative) in &self.switches {
            let (yes, no) = SWITCHES[family];
            if live.switches.get(&family).copied().unwrap_or(false) != negative {
                diffs.push(Diff::Option(if negative { no } else { yes }.to_owned()));
            }
        }
        for (&name, &expected) in &self.values {
            if name == "pri" {
                continue;
            }
            let matches = live.values.get(name).is_some_and(|&actual| match name {
                "subvol" => normalized(expected) == normalized(actual),
                "compress" | "compress-force" => {
                    expected == actual
                        || (!expected.contains(':') && actual.split(':').next() == Some(expected))
                }
                _ => numeric(name, expected) == numeric(name, actual),
            });
            if !matches {
                if matches!(name, "subvol" | "subvolid") {
                    if !diffs.contains(&Diff::Subvolume) {
                        diffs.push(Diff::Subvolume);
                    }
                } else {
                    diffs.push(Diff::Option(name.to_owned()));
                }
            }
        }
    }
}

fn normalized(s: &str) -> String {
    decode(s).trim_matches('/').to_owned()
}
