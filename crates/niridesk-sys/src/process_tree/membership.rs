//! Exact cgroup-v2 identity for sampling and authorization. A display
//! label may abbreviate a unit name. A control must never rely on a
//! prefix, a legacy hierarchy or a shortened/sanitized path.

use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use super::models_and_classify::{CgroupGroupUnit, extract_cgroup_grouping_unit};

const MAX_RECORD: usize = 16 * 1024;
const MAX_PATH: usize = 4096;

/// Linux emits a complete line for each hierarchy. Do not treat a
/// clipped prefix ending in ".scope" as if it described the process.
pub(crate) fn read_path<'a>(path: &Path, buf: &'a mut String) -> io::Result<Option<&'a str>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Ok(None);
    }
    buf.clear();
    file.take(MAX_RECORD as u64 + 1).read_to_string(buf)?;
    Ok(unified(buf))
}

fn path_is_complete(path: &str) -> bool {
    path.len() <= MAX_PATH
        && path.starts_with('/')
        && !path.chars().any(|c| {
            c.is_control() || c.is_whitespace() || crate::process_ctrl::is_bidi_format_char(c)
        })
        && (path == "/"
            || path[1..]
                .split('/')
                .all(|part| !matches!(part, "" | "." | "..")))
}

fn unified(raw: &str) -> Option<&str> {
    if raw.len() > MAX_RECORD {
        return None;
    }
    let mut found = None;
    for line in raw.strip_suffix('\n')?.split('\n') {
        let mut fields = line.splitn(3, ':');
        let hierarchy = fields.next()?;
        let controllers = fields.next()?;
        let path = fields.next()?;
        if !path_is_complete(path) {
            return None;
        }
        if hierarchy == "0" {
            if !controllers.is_empty() || found.replace(path).is_some() {
                return None;
            }
        } else if hierarchy.parse::<u32>().ok()? == 0
            || controllers.is_empty()
            || controllers
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return None;
        }
    }
    found
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UserUnit {
    Application,
    Service,
}

/// Only a unit immediately below the active user's manager (and its
/// slices) identifies a controllable group. Never skip an intervening
/// scope, service or container to trust a delegated descendant's name.
pub(super) fn user_unit(path: &str, uid: u32) -> Option<UserUnit> {
    if !path_is_complete(path) {
        return None;
    }
    let manager = format!("/user.slice/user-{uid}.slice/user@{uid}.service/");
    let rest = path.strip_prefix(&manager)?;
    let (slices, unit) = rest.rsplit_once('/')?;
    if !slices
        .split('/')
        .all(|s| s.len() > 6 && s.len() <= 255 && s.ends_with(".slice"))
        || unit.len() > 255
    {
        return None;
    }
    match extract_cgroup_grouping_unit(path)? {
        CgroupGroupUnit::AppScope { root_pid, .. }
            if (unit.starts_with("app-") && unit != "app-.scope")
                || (unit.starts_with("run-p") && root_pid.is_some()) =>
        {
            Some(UserUnit::Application)
        }
        CgroupGroupUnit::Service { .. } => Some(UserUnit::Service),
        _ => None,
    }
}

pub(super) fn user_application_scope(path: &str, uid: u32) -> bool {
    user_unit(path, uid) == Some(UserUnit::Application)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_trim_truncation_legacy_fallback_or_deleted_membership() {
        for data in [
            "1:name=systemd:/old.scope\n",
            "0::/a.scope\n0::/b.scope\n",
            "0::/a.scope",
            "0::/a.scope \n",
            "0::/a.scope (deleted)\n",
            "0:://a.scope\n",
            "0::/a.scope/\n",
            "0::/a/../b.scope\n",
            "0::/a\u{200b}.scope\n",
            "0::/a.scope\r\n",
            "0::/a.scope\nbogus\n",
            "0:pids:/a.scope\n",
        ] {
            assert_eq!(unified(data), None, "{data:?}");
        }
        assert_eq!(
            unified("1:name=systemd:/old.scope\n0::/active:2.scope\n"),
            Some("/active:2.scope")
        );
        let actual = format!("/{}app-worker.scope", "component.slice/".repeat(140));
        assert!(actual.len() > 2048);
        assert_eq!(unified(&format!("0::{actual}\n")), Some(actual.as_str()));
        assert!(unified(&format!("0::/{}\n", "a".repeat(MAX_PATH))).is_none());
        assert!(
            unified(&format!(
                "{}0::/ok.scope\n",
                "1:pids:/\n".repeat(MAX_RECORD / 9)
            ))
            .is_none()
        );
    }

    #[test]
    fn only_complete_user_manager_units_can_be_group_candidates() {
        let app = "/user.slice/user-1010.slice/user@1010.service/app.slice";
        for unit in [
            "app-editor-421.scope",
            "run-p421-i101.scope",
            "app-flatpak-app\\x2dname-2.scope",
        ] {
            let path = format!("{app}/{unit}");
            assert!(user_application_scope(&path, 1010));
            assert!(!user_application_scope(&path, 1099));
        }
        assert_eq!(
            user_unit(&format!("{app}/sync.service"), 1010),
            Some(UserUnit::Service)
        );
        for unit in [
            "app-.scope",
            "session-4.scope",
            "run-p.scope",
            "worker.service/app.slice/app-editor-42.scope",
            "lxc.payload.example/app-editor-42.scope",
            "docker-234.scope",
            "libpod-456.scope",
        ] {
            assert_eq!(user_unit(&format!("{app}/{unit}"), 1010), None);
        }
        assert_eq!(user_unit("/system.slice/sync.service", 1010), None);
    }
}
