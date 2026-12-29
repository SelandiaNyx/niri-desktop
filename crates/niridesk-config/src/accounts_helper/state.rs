//! Root-only checks for local password and group shadow state. Only
//! eligibility bits are retained. Never print, serialize, fingerprint,
//! copy into an account model or pass a password field to another process.

use super::Refusal;
use niridesk_config::accounts::{LocalAccounts, LoginShellCatalog, MembershipRequest};
use rustix::fs::getxattr_query;
use rustix::io::Errno;
use std::collections::BTreeSet;
use std::fs::{Metadata, symlink_metadata};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

const MAX_PRIVATE_BYTES: usize = 4 * 1024 * 1024;

fn allowed_mode(owner: u32, links: u64, mode: u32, gid: u32, shadow_gid: Option<u32>) -> bool {
    // Explicit modes rule out writable groups, set-ID and world access.
    // Group readability is only acceptable for root or the local shadow group.
    owner == 0
        && links == 1
        && matches!(mode, 0 | 0o400 | 0o440 | 0o600 | 0o640)
        && (mode & 0o040 == 0 || gid == 0 || Some(gid) == shadow_gid)
}

fn same_file(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev()
        && a.ino() == b.ino()
        && a.ctime() == b.ctime()
        && a.ctime_nsec() == b.ctime_nsec()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
        && a.len() == b.len()
}

fn inspect<T>(
    path: &Path,
    shadow_gid: Option<u32>,
    f: impl FnOnce(&str) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    let initial = symlink_metadata(path).map_err(|_| Refusal::PrivateState)?;
    if !initial.is_file()
        || initial.len() > MAX_PRIVATE_BYTES as u64
        || !allowed_mode(
            initial.uid(),
            initial.nlink(),
            initial.mode() & 0o7777,
            initial.gid(),
            shadow_gid,
        )
        || !matches!(
            getxattr_query(path, "system.posix_acl_access"),
            Err(Errno::NODATA | Errno::OPNOTSUPP)
        )
    {
        return Err(Refusal::PrivateState);
    }
    // Allocate once, before the first byte is read. A growing Vec can
    // relinquish stale copies, and a final fill(0) may be optimized away.
    // The guard also runs on a short read or a failed metadata recheck.
    let mut bytes = Zeroizing::new(vec![0; initial.len() as usize]);
    let metadata =
        niridesk_fs::read_exact_file_strict(path, &mut bytes).map_err(|_| Refusal::PrivateState)?;
    // The shared reader checks the opened descriptor and rejects links.
    // Also reject replacements and in-place writes during this short read.
    let stable = same_file(&metadata, &initial)
        && metadata.len() == bytes.len() as u64
        && symlink_metadata(path).is_ok_and(|current| same_file(&metadata, &current));
    if stable {
        std::str::from_utf8(&bytes)
            .map_err(|_| Refusal::PrivateState)
            .and_then(f)
    } else {
        Err(Refusal::PrivateState)
    }
}

fn day(field: &str) -> Result<Option<u64>, Refusal> {
    match field {
        "" | "-1" => Ok(None),
        s if s.bytes().all(|c| c.is_ascii_digit()) => s
            .parse::<u64>()
            .ok()
            .filter(|v| *v <= i64::MAX as u64)
            .map(Some)
            .ok_or(Refusal::PrivateState),
        _ => Err(Refusal::PrivateState),
    }
}

/// Recognize common Arch shadow record shapes only. This is a negative
/// check for locks, malformed entries and unsupported methods. Nothing is
/// authenticated here and no secret or derived value leaves this function.
fn populated(field: &str) -> bool {
    if field.len() > 256 || !field.starts_with('$') {
        return false;
    }
    let component = |item: &str| {
        !item.is_empty()
            && item
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'/'))
    };
    let mut fields = field[1..].split('$');
    let Some(scheme) = fields.next() else {
        return false;
    };
    let rest = std::array::from_fn::<_, 4, _>(|_| fields.next());
    if fields.next().is_some() {
        return false;
    }
    match scheme {
        "y" | "gy" => matches!(rest, [Some(options),Some(salt),Some(value),None]
            if component(options)&&component(salt)&&salt.len()<=86&&component(value)&&value.len()==43),
        "5" | "6" => {
            let expected = if scheme == "5" { 43 } else { 86 };
            let (salt, value) = match rest {
                [Some(salt), Some(value), None, None] => (salt, value),
                [Some(options), Some(salt), Some(value), None]
                    if options
                        .strip_prefix("rounds=")
                        .and_then(|v| v.parse::<u32>().ok())
                        .is_some_and(|v| (1000..=999_999_999).contains(&v)) =>
                {
                    (salt, value)
                }
                _ => return false,
            };
            component(salt) && salt.len() <= 16 && component(value) && value.len() == expected
        }
        "2a" | "2b" | "2y" => matches!(rest,[Some(cost),Some(value),None,None]
            if cost.len()==2&&cost.parse::<u8>().is_ok_and(|v|(4..=31).contains(&v))&&component(value)&&value.len()==53),
        _ => false,
    }
}

fn eligible(
    password: &str,
    last: &str,
    max: &str,
    expires: &str,
    today: u64,
) -> Result<bool, Refusal> {
    // Unknown schemes, forced resets and locked/empty passwords cannot
    // prove that another administrator will retain login access.
    if !populated(password) {
        return Ok(false);
    }
    let last = day(last)?;
    let max = day(max)?;
    if last.is_some_and(|d| d == 0 || d > today) || day(expires)?.is_some_and(|d| d <= today) {
        return Ok(false);
    }
    if let (Some(changed), Some(limit)) = (last, max) {
        return Ok(changed
            .checked_add(limit)
            .is_some_and(|expires| today < expires));
    }
    Ok(true)
}

/// Both account operations use the same locked, malformed and expired
/// record policy. The iterator borrows the zeroizing input directly.
fn eligible_row(mut fields: std::str::Split<'_, char>, today: u64) -> Result<bool, Refusal> {
    let [
        Some(password),
        Some(last),
        Some(min),
        Some(max),
        Some(warn),
        Some(inactive),
        Some(expires),
        Some(reserved),
    ] = std::array::from_fn(|_| fields.next())
    else {
        return Err(Refusal::PrivateState);
    };
    if fields.next().is_some()
        || !reserved.is_empty()
        || [min, warn, inactive].iter().any(|v| day(v).is_err())
    {
        return Err(Refusal::PrivateState);
    }
    eligible(password, last, max, expires, today)
}

fn check_login(name: &str, raw: &str, today: u64) -> Result<(), Refusal> {
    let mut matched = None;
    for line in raw.lines() {
        let mut fields = line.split(':');
        if fields.next() != Some(name) {
            continue;
        }
        if matched.is_some() {
            return Err(Refusal::PrivateState);
        }
        matched = Some(eligible_row(fields, today)?);
    }
    if matched != Some(true) {
        return Err(Refusal::Locked);
    }
    Ok(())
}

pub(super) fn check_users(
    snapshot: &LocalAccounts,
    request: &MembershipRequest,
    raw: &str,
    today: u64,
    actor: u32,
) -> Result<(), Refusal> {
    let demoting = request.group() == "wheel" && !request.add();
    let mut actor_ok = false;
    let candidates: BTreeSet<&str> = snapshot
        .users()
        .iter()
        .filter(|u| {
            u.uid == actor
                || u.uid == request.uid()
                || (demoting && u.groups.iter().any(|g| g == "wheel"))
        })
        .map(|u| u.username.as_str())
        .collect();
    let mut found = BTreeSet::new();
    let mut target = false;
    let mut remaining = false;
    for line in raw.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split(':');
        let name = fields.next().ok_or(Refusal::PrivateState)?;
        if !candidates.contains(name) {
            continue;
        }
        if !found.insert(name) {
            return Err(Refusal::PrivateState);
        }
        let user = snapshot.user(name).map_err(|_| Refusal::PrivateState)?;
        let can_login = eligible_row(fields, today)?;
        if user.uid == actor {
            actor_ok = can_login;
        }
        if name == request.username() {
            target = can_login;
        } else if user.groups.iter().any(|g| g == "wheel") {
            remaining |= can_login;
        }
    }
    if !target {
        return Err(Refusal::Locked);
    }
    if demoting && !remaining {
        return Err(Refusal::LastAdmin);
    }
    if !actor_ok {
        return Err(Refusal::Locked);
    }
    Ok(())
}

fn list(raw: &str) -> Result<BTreeSet<&str>, Refusal> {
    let mut members = BTreeSet::new();
    if !raw.is_empty() {
        for name in raw.split(',') {
            if name.is_empty() || name.chars().any(char::is_whitespace) || !members.insert(name) {
                return Err(Refusal::PrivateState);
            }
        }
    }
    Ok(members)
}

pub(super) fn check_group(
    snapshot: &LocalAccounts,
    request: &MembershipRequest,
    raw: &str,
) -> Result<(), Refusal> {
    let mut found = false;
    for line in raw.lines() {
        let mut fields = line.split(':');
        if fields.next() != Some(request.group()) {
            continue;
        }
        let password = fields.next().ok_or(Refusal::PrivateState)?;
        let admins = list(fields.next().ok_or(Refusal::PrivateState)?)?;
        let members = list(fields.next().ok_or(Refusal::PrivateState)?)?;
        let group = snapshot
            .group_members(request.group())
            .map_err(|_| Refusal::Changed)?;
        // Group administrators retain member-equivalent access after -d.
        // An unlocked shared group password is another path to access.
        if found
            || fields.next().is_some()
            || admins.contains(request.username())
            || !(password.is_empty() || password.starts_with(['!', '*']))
            || !members.into_iter().eq(group.iter().map(String::as_str))
        {
            return Err(Refusal::PrivateState);
        }
        found = true;
    }
    if !found {
        return Err(Refusal::PrivateState);
    }
    Ok(())
}

fn today() -> Result<u64, Refusal> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Refusal::PrivateState)?
        .as_secs()
        / 86_400)
}

pub(super) fn authorize_login(snapshot: &LoginShellCatalog) -> Result<(), Refusal> {
    let today = today()?;
    inspect(
        Path::new("/etc/shadow"),
        snapshot.private_group_id(),
        |raw| check_login(&snapshot.account().username, raw, today),
    )
}

pub(super) fn authorize(
    snapshot: &LocalAccounts,
    request: &MembershipRequest,
    actor: u32,
) -> Result<(), Refusal> {
    let today = today()?;
    let gid = snapshot.private_group_id();
    inspect(Path::new("/etc/gshadow"), gid, |raw| {
        check_group(snapshot, request, raw)
    })?;
    inspect(Path::new("/etc/shadow"), gid, |raw| {
        check_users(snapshot, request, raw, today, actor)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn login_requires_a_single_enabled_unexpired_entry() {
        let active =
            "reader:$y$fixture$sample$...........................................:90:0:100:7:::\n";
        assert_eq!(check_login("reader", active, 100), Ok(()));
        assert_eq!(check_login("writer", active, 100), Err(Refusal::Locked));
        assert_eq!(check_login("reader", active, 190), Err(Refusal::Locked));
        assert_eq!(
            check_login("reader", "reader:!:90:0:100:7:::\n", 100),
            Err(Refusal::Locked)
        );
        assert_eq!(
            check_login("reader", "reader:!\n", 100),
            Err(Refusal::PrivateState)
        );
        assert_eq!(
            check_login("reader", &active.repeat(2), 100),
            Err(Refusal::PrivateState)
        );
    }

    #[test]
    fn only_private_shadow_modes_and_expected_groups_are_eligible() {
        for mode in [0, 0o400, 0o600, 0o440, 0o640] {
            assert!(allowed_mode(0, 1, mode, 99, Some(99)));
            assert!(allowed_mode(0, 1, mode, 0, None));
            assert!(!allowed_mode(1000, 1, mode, 99, Some(99)));
            assert!(!allowed_mode(0, 2, mode, 99, Some(99)));
        }
        for mode in [0o200, 0o666, 0o644, 0o604, 0o660, 0o4600] {
            assert!(!allowed_mode(0, 1, mode, 99, Some(99)));
        }
        assert!(!allowed_mode(0, 1, 0o640, 99, None));
        assert!(!allowed_mode(0, 1, 0o640, 99, Some(98)));
        for invalid in ["+7", "-2", "bad", "9223372036854775808"] {
            assert!(day(invalid).is_err());
        }
    }
}
