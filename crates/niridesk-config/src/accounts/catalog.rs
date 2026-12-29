//! Pure parsing of the five public, local account files. A "normal" UID
//! alone cannot establish a human account. The local login policy, shell,
//! group identity and actual passwd source must agree. No NSS enumeration.

use super::{AccountError, Group, LocalAccounts, ManagedUserAccount, decimal, safe_id, valid_user};
use AccountError::{Ambiguous, UnsupportedPolicy};
use std::collections::{BTreeMap, BTreeSet};

const MAX_RECORDS: usize = 32_768;
const MAX_LOCAL_USERS: usize = 1_024;

pub(super) fn directives(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(|s| s.split_once('#').map_or(s, |(left, _)| left).trim())
        .filter(|s| !s.is_empty())
}

fn user_range(text: &str) -> Result<std::ops::RangeInclusive<u32>, AccountError> {
    let mut limits = BTreeMap::new();
    for line in directives(text) {
        let mut words = line.split_ascii_whitespace();
        let key = words.next().ok_or(UnsupportedPolicy)?;
        if !matches!(key, "UID_MIN" | "UID_MAX" | "SYS_UID_MIN" | "SYS_UID_MAX") {
            if (key.starts_with("UID_") || key.starts_with("SYS_UID_")) && key.contains('=') {
                return Err(UnsupportedPolicy);
            }
            continue;
        }
        let value = words.next().and_then(decimal).ok_or(UnsupportedPolicy)?;
        if words.next().is_some() || limits.insert(key, value).is_some() {
            return Err(UnsupportedPolicy);
        }
    }
    // shadow's defaults apply when individual directives are absent.
    // Never widen an ambiguous range into system or DynamicUser IDs.
    let min = limits.get("UID_MIN").copied().unwrap_or(1000);
    let max = limits.get("UID_MAX").copied().unwrap_or(60_000);
    let sys_min = limits.get("SYS_UID_MIN").copied().unwrap_or(1);
    let sys_max = limits
        .get("SYS_UID_MAX")
        .copied()
        .unwrap_or(min.saturating_sub(1));
    if min == 0 || max < min || sys_max < sys_min || sys_max >= min {
        return Err(UnsupportedPolicy);
    }
    // Lowering UID_MIN alone must not turn service IDs into desktop users.
    // The upper and any stricter lower bound still follow local policy.
    Ok(min.max(1000)..=max)
}

fn local_lookup_first(nss: &str) -> bool {
    // gpasswd resolves the named user before touching the local database.
    // Refuse a remote-first lookup or a custom action that can override a
    // successful local result. Arch commonly merges files with systemd groups.
    for key in ["passwd", "group"] {
        let mut matching = directives(nss)
            .filter_map(|s| s.split_once(':'))
            .filter(|(name, _)| name.trim() == key);
        let Some((_, value)) = matching.next() else {
            return false;
        };
        let words = value.split_ascii_whitespace().collect::<Vec<_>>();
        if matching.next().is_some()
            || !(matches!(words.as_slice(), ["files"] | ["files", "systemd"])
                || (key == "group" && words == ["files", "[SUCCESS=merge]", "systemd"]))
        {
            return false;
        }
    }
    true
}

fn path(raw: &str) -> bool {
    raw.starts_with('/')
        && !raw.chars().any(|c| c.is_control() || c.is_whitespace())
        && !raw[1..]
            .split('/')
            .any(|part| matches!(part, "" | "." | ".."))
}

pub(super) fn usable_shell(shell: &str) -> bool {
    path(shell)
        && shell.is_ascii()
        && !matches!(
            shell.rsplit('/').next(),
            Some(
                "false"
                    | "true"
                    | "nologin"
                    | "sync"
                    | "halt"
                    | "shutdown"
                    | "reboot"
                    | "sulogin"
                    | "passwd"
                    | "git-shell"
                    | "rssh"
                    | "rbash"
                    | "scponly"
                    | "scponlyc"
                    | "sftp-server"
                    | "internal-sftp"
                    | "systemd-nologin"
                    | "nologin.sh"
            )
        )
}

fn interactive_home(home: &str) -> bool {
    path(home)
        && !matches!(
            home.split('/').nth(1),
            Some(
                "root"
                    | "dev"
                    | "proc"
                    | "sys"
                    | "usr"
                    | "run"
                    | "etc"
                    | "bin"
                    | "sbin"
                    | "nonexistent"
                    | "tmp"
            )
        )
        && !matches!(
            home,
            "/var/empty" | "/var/tmp" | "/var/lib" | "/var/lock" | "/var/run"
        )
        && !home.starts_with("/var/lib/")
        && !home.starts_with("/var/empty/")
}

pub(super) fn rows<const N: usize>(text: &str) -> Result<Vec<[&str; N]>, AccountError> {
    let mut rows = Vec::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // Never trim names into another account or let compatibility/NIS
        // records masquerade as ordinary local entries.
        if rows.len() >= MAX_RECORDS
            || line.chars().any(char::is_control)
            || line.starts_with(['-', '+'])
        {
            return Err(Ambiguous);
        }
        let mut fields = line.split(':');
        let row = std::array::from_fn(|_| fields.next().unwrap_or_default());
        if fields.next().is_some()
            || line.bytes().filter(|&b| b == b':').count() + 1 != N
            || row[0].is_empty()
            || row[0].chars().any(char::is_whitespace)
        {
            return Err(Ambiguous);
        }
        rows.push(row);
    }
    Ok(rows)
}

fn group_map(text: &str) -> Result<BTreeMap<String, Group>, AccountError> {
    let mut groups = BTreeMap::new();
    let mut ids = BTreeSet::new();
    for [name, password, gid, members] in rows::<4>(text)? {
        let gid = decimal(gid).ok_or(Ambiguous)?;
        if groups.contains_key(name) || !ids.insert(gid) {
            // gpasswd updates one named record. Aliased GIDs and split
            // group records cannot prove the resulting effective access.
            return Err(Ambiguous);
        }
        let mut names = BTreeSet::new();
        if !members.is_empty() {
            for user in members.split(',') {
                if user.is_empty()
                    || user.chars().any(char::is_whitespace)
                    || !names.insert(user.to_owned())
                {
                    return Err(Ambiguous);
                }
            }
        }
        groups.insert(
            name.to_owned(),
            Group {
                gid,
                shadowed: password == "x",
                members: names,
            },
        );
    }
    Ok(groups)
}

impl LocalAccounts {
    /// A public-data snapshot for inspection and tests. Authorization
    /// always reconstructs it from root-owned files, including versions.
    pub fn parse(
        passwd: &str,
        groups: &str,
        defs: &str,
        shells: &str,
        nss: &str,
    ) -> Result<Self, AccountError> {
        let range = user_range(defs)?;
        if !local_lookup_first(nss) {
            return Err(UnsupportedPolicy);
        }
        let allowed: BTreeSet<_> = directives(shells).filter(|s| usable_shell(s)).collect();
        if allowed.is_empty() {
            return Err(UnsupportedPolicy);
        }
        let groups = group_map(groups)?;
        // Index once. A user-by-user scan of every service group made
        // discovery quadratic on systems with a large local group file.
        let mut by_gid = BTreeMap::new();
        let mut supplementary = BTreeMap::<&str, BTreeSet<&str>>::new();
        for (name, group) in &groups {
            by_gid.insert(group.gid, name.as_str());
            for member in &group.members {
                supplementary
                    .entry(member.as_str())
                    .or_default()
                    .insert(name);
            }
        }
        let mut users = Vec::new();
        let mut seen_names = BTreeSet::new();
        let mut seen_uids = BTreeSet::new();
        for [name, passwd, uid, gid, gecos, home, shell] in rows::<7>(passwd)? {
            let uid = decimal(uid).ok_or(Ambiguous)?;
            let gid = decimal(gid).ok_or(Ambiguous)?;
            if !seen_names.insert(name) || !seen_uids.insert(uid) {
                return Err(Ambiguous);
            }
            if !range.contains(&uid)
                || !safe_id(uid)
                || !safe_id(gid)
                || !valid_user(name)
                || passwd != "x"
                || !allowed.contains(shell)
                || !interactive_home(home)
            {
                continue;
            }
            if users.len() >= MAX_LOCAL_USERS {
                return Err(Ambiguous);
            }
            let Some(&primary) = by_gid.get(&gid) else {
                // An unresolved primary group cannot safely be toggled.
                continue;
            };
            let mut membership = supplementary.remove(name).unwrap_or_default();
            membership.insert(primary);
            users.push(ManagedUserAccount {
                username: name.to_owned(),
                uid,
                gid,
                gecos: gecos.to_owned(),
                home: home.to_owned(),
                shell: shell.to_owned(),
                groups: membership.into_iter().map(str::to_owned).collect(),
            });
        }
        users.sort_by_key(|u| u.uid);
        Ok(Self {
            users,
            groups,
            identity_version: String::new(),
            group_version: String::new(),
        })
    }
}
