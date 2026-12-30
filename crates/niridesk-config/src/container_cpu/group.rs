//! Walk only known local runtime layouts on a real cgroup2 mount. Each
//! component stays on that mount and is opened relative to a pinned parent.
//! Never search by prefix, enable controllers or edit an ancestor. A user
//! delegation may contain files that are still root-only.

use super::{
    Engine, Key, Limit, Quota, Reading, Stamp, changed, denied, identity, members, unavailable,
    values::{Mask, number},
};
use crate::sysfs::{DIR, DIRECT, Sysfs};
use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, StatVfsMountFlags, fstatfs, openat2};
use std::{
    fs::File,
    io::{self, Read},
    os::unix::fs::MetadataExt,
};

const CGROUP2_MAGIC: u64 = 0x6367_7270;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Layer {
    pub node: Stamp,
    pub mask: Option<(Stamp, String)>,
    pub effective: Mask,
    pub quota: Option<(Stamp, Quota, u64)>,
}

pub(super) struct Group {
    pub path: String,
    pub leaf: File,
    pub chain: Vec<Layer>,
    pub writable: bool,
}

fn layout(key: &Key, path: &str) -> bool {
    let id = &key.id;
    match key.engine {
        Engine::SystemDocker => {
            path == format!("/system.slice/docker-{id}.scope") || path == format!("/docker/{id}")
        }
        Engine::UserDocker(uid) | Engine::UserPodman(uid) => {
            let name = if matches!(key.engine, Engine::UserDocker(_)) {
                "docker"
            } else {
                "libpod"
            };
            let scope = format!(
                "/user.slice/user-{uid}.slice/user@{uid}.service/user.slice/{name}-{id}.scope"
            );
            // crun defaults to a child named "container" under the transient
            // systemd scope. An OCI annotation can replace it. Never infer a
            // target from a prefix, an arbitrary annotation or a Docker path.
            path == scope
                || (matches!(key.engine, Engine::UserPodman(_))
                    && path.strip_suffix("/container") == Some(scope.as_str()))
        }
    }
}

fn file(dir: &File, name: &'static str, access: OFlags, owner: u32) -> io::Result<(File, Stamp)> {
    let file = File::from(openat2(
        dir,
        name,
        access | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
        DIRECT,
    )?);
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.nlink() != 1
        || (meta.uid() != 0 && meta.uid() != owner)
        || meta.mode() & 0o7022 != 0
    {
        return Err(denied());
    }
    Ok((file, Stamp::of(&meta)))
}

fn read(dir: &File, name: &'static str, owner: u32) -> io::Result<(Stamp, String)> {
    let (file, stamp) = file(dir, name, OFlags::RDONLY, owner)?;
    let mut raw = String::new();
    file.take(65537).read_to_string(&mut raw)?;
    if raw.len() > 65536 || raw.contains('\0') {
        return Err(unavailable());
    }
    let text = raw.strip_suffix('\n').ok_or_else(unavailable)?;
    Ok((stamp, text.to_owned()))
}

fn optional(dir: &File, name: &'static str, owner: u32) -> io::Result<Option<(Stamp, String)>> {
    match read(dir, name, owner) {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn clipping(configured: &str, effective: &Mask, parent: &Mask) -> bool {
    // cpuset silently falls back to the parent when no requested core is
    // available. Such a configuration is not safe to reapply on undo.
    !effective.within(parent)
        || if configured.is_empty() {
            effective != parent
        } else {
            configured != effective.text
        }
}

fn single_child(stats: &str) -> io::Result<bool> {
    Ok(identity::item(stats, "nr_descendants ")? == "1"
        && identity::item(stats, "nr_dying_descendants ")? == "0")
}

// Require a dedicated empty scope containing exactly the named leaf. A
// scope shared with conmon, other workloads or a retiring child is ambiguous.
// Empty cgroup membership files are zero bytes, unlike controller attributes.
fn check_podman_scope(dir: &File, owner: u32) -> io::Result<()> {
    if !single_child(&read(dir, "cgroup.stat", owner)?.1)? {
        return Err(denied());
    }
    for name in ["cgroup.procs", "cgroup.threads"] {
        let (mut tasks, _) = file(dir, name, OFlags::RDONLY, owner)?;
        if tasks.read(&mut [0])? != 0 {
            return Err(denied());
        }
    }
    Ok(())
}

fn layer(dir: &File, key: &Key, parent: &Layer, leaf: bool) -> io::Result<Layer> {
    let owner = key.engine.owner();
    let node = Stamp::of(&dir.metadata()?);
    if (node.uid != 0 && node.uid != owner) || node.mode & 0o7022 != 0 {
        return Err(denied());
    }
    let attr = |name| read(dir, name, owner).map(|(_, v)| v);
    if attr("cgroup.type")? != "domain" {
        return Err(unavailable());
    }
    let events = attr("cgroup.events")?;
    if identity::item(&events, "frozen ")? != "0" || identity::item(&events, "populated ")? != "1" {
        return Err(changed());
    }
    if leaf {
        let stats = attr("cgroup.stat")?;
        if identity::item(&stats, "nr_descendants ")? != "0"
            || identity::item(&stats, "nr_dying_descendants ")? != "0"
        {
            return Err(denied());
        }
    }
    let mask = optional(dir, "cpuset.cpus", owner)?;
    let effective = if let Some((_, requested)) = &mask {
        let live = Mask::parse(&attr("cpuset.cpus.effective")?).ok_or_else(unavailable)?;
        if clipping(requested, &live, &parent.effective)
            || attr("cpuset.cpus.partition")? != "member"
            || optional(dir, "cpuset.cpus.exclusive", owner)?.is_some_and(|(_, s)| !s.is_empty())
        {
            return Err(unavailable());
        }
        live
    } else {
        parent.effective.clone()
    };
    let quota = if let Some((stamp, text)) = optional(dir, "cpu.max", owner)? {
        let value = Quota::parse(&text).ok_or_else(unavailable)?;
        let burst = number(&attr("cpu.max.burst")?).ok_or_else(unavailable)?;
        Some((stamp, value, burst))
    } else {
        None
    };
    Ok(Layer {
        node,
        mask,
        effective,
        quota,
    })
}

impl Group {
    pub(super) fn open(key: &Key) -> io::Result<Self> {
        let raw = identity::text(key.init, "cgroup")?;
        let path = raw
            .strip_prefix("0::")
            .and_then(|line| line.strip_suffix('\n'))
            .filter(|path| layout(key, path))
            .ok_or_else(unavailable)?;
        let mut dir = File::from(openat2(
            CWD,
            "/sys/fs/cgroup",
            OFlags::RDONLY | DIR,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )?);
        let mount = fstatfs(&dir)?;
        let node = Stamp::of(&dir.metadata()?);
        if mount.f_type as u64 != CGROUP2_MAGIC || node.uid != 0 || node.mode & 0o022 != 0 {
            return Err(unavailable());
        }
        let writable = mount.f_flags as u64 & StatVfsMountFlags::RDONLY.bits() == 0;
        let sys = Sysfs::system()?;
        let online = sys
            .read(&sys.sys, "devices/system/cpu/online")
            .and_then(|s| Mask::parse(&s))
            .ok_or_else(unavailable)?;
        let effective = if let Some((_, s)) = optional(&dir, "cpuset.cpus.effective", 0)? {
            let mask = Mask::parse(&s).ok_or_else(unavailable)?;
            if !mask.within(&online) {
                return Err(changed());
            }
            mask
        } else {
            online
        };
        let mut chain = vec![Layer {
            node,
            mask: None,
            effective,
            quota: None,
        }];
        let mut parts = path.trim_start_matches('/').split('/').peekable();
        while let Some(part) = parts.next() {
            dir = File::from(openat2(
                &dir,
                part,
                DIR | OFlags::RDONLY,
                Mode::empty(),
                DIRECT,
            )?);
            let current = layer(
                &dir,
                key,
                chain.last().ok_or_else(unavailable)?,
                parts.peek().is_none(),
            )?;
            if matches!(key.engine, Engine::UserPodman(_)) && parts.peek() == Some(&"container") {
                check_podman_scope(&dir, key.engine.owner())?;
            }
            // On cgroup2 a controller cannot reappear below a parent that
            // does not expose it. Refuse inconsistent or moving hierarchies.
            if chain.len() > 1
                && let Some(parent) = chain.last()
                && ((current.mask.is_some() && parent.mask.is_none())
                    || (current.quota.is_some() && parent.quota.is_none()))
            {
                return Err(changed());
            }
            chain.push(current);
        }
        Ok(Self {
            path: path.to_owned(),
            leaf: dir,
            chain,
            writable,
        })
    }

    pub(super) fn inspect(self, key: &Key) -> io::Result<Reading> {
        let owner = key.engine.owner();
        let ids = |name| members::ids(&read(&self.leaf, name, owner)?.1);
        let leaders = ids("cgroup.procs")?;
        let tids = ids("cgroup.threads")?;
        let effective = &self.chain.last().ok_or_else(unavailable)?.effective;
        let members = members::inspect(key, &self.path, &leaders, &tids, effective)?;
        if ids("cgroup.procs")? != leaders || ids("cgroup.threads")? != tids {
            return Err(changed());
        }
        Ok(Reading {
            reset: niridesk_fs::cpuset::allows_populated_reset(&self.leaf),
            key: key.clone(),
            boot: identity::proc_bytes("/proc/sys/kernel/random/boot_id")?,
            path: self.path,
            chain: self.chain,
            members,
            writable: self.writable,
        })
    }

    pub(super) fn target(&self, key: &Key, proposed: &Limit) -> io::Result<File> {
        let owner = key.engine.owner();
        let (file, meta) = file(&self.leaf, proposed.field(), OFlags::WRONLY, owner)?;
        let leaf = self.chain.last().ok_or_else(unavailable)?;
        let expected = match proposed {
            Limit::Cores(_) => leaf.mask.as_ref().map(|m| m.0),
            Limit::Time(_) => leaf.quota.as_ref().map(|q| q.0),
        };
        if meta.uid != owner || Some(meta) != expected {
            return Err(denied());
        }
        Ok(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_target_an_alias_pod_service_host_or_another_users_slice() {
        let id = "a".repeat(64);
        let key = |e| Key::new(e, &id, 24).unwrap();
        let system = key(Engine::SystemDocker);
        let personal = key(Engine::UserPodman(55));
        let user = |uid| {
            format!("/user.slice/user-{uid}.slice/user@{uid}.service/user.slice/libpod-{id}.scope")
        };
        assert!(layout(&personal, &user(55)));
        assert!(!layout(&personal, &user(56)));
        assert!(!layout(&system, &user(55)));
        assert!(layout(&system, &format!("/system.slice/docker-{id}.scope")));
        for path in [
            "/".into(),
            "/system.slice".into(),
            format!("/docker/{id}/container"),
            format!("/docker/{id}/.."),
            format!("/docker/{}", "b".repeat(64)),
            format!("/system.slice/libpod-{id}.scope"),
        ] {
            assert!(!layout(&system, &path) && !layout(&personal, &path));
        }
    }

    #[test]
    fn crun_payload_is_the_exact_child_of_one_personal_libpod_scope() {
        let id = "a".repeat(64);
        let scope =
            format!("/user.slice/user-55.slice/user@55.service/user.slice/libpod-{id}.scope");
        let path = format!("{scope}/container");
        let podman = Key::new(Engine::UserPodman(55), &id, 24).unwrap();
        assert!(layout(&podman, &path));
        for other in [
            Engine::SystemDocker,
            Engine::UserDocker(55),
            Engine::UserPodman(56),
        ] {
            assert!(!layout(&Key::new(other, &id, 24).unwrap(), &path));
        }
        let docker = Key::new(Engine::UserDocker(55), &id, 24).unwrap();
        assert!(!layout(&docker, &path.replace("libpod-", "docker-")));
        for alias in [
            path.replace(&id, &"b".repeat(64)),
            path.replace(&id, &id[..12]),
            path.replace("user@55", "user@56"),
            path.replace("/user.slice/libpod-", "/app.slice/libpod-"),
            format!("{scope}/conmon"),
            format!("{scope}/custom/container"),
            format!("{scope}//container"),
            format!("{path}/container"),
            format!("{path}/../container"),
        ] {
            assert!(!layout(&podman, &alias));
        }
        let stats = |live, dying| format!("nr_descendants {live}\nnr_dying_descendants {dying}");
        assert_eq!(single_child(&stats(1, 0)).ok(), Some(true));
        for (live, dying) in [(0, 0), (2, 0), (1, 1)] {
            assert_eq!(single_child(&stats(live, dying)).ok(), Some(false));
        }
        assert!(single_child("nr_descendants 1").is_err());
        assert!(
            single_child("nr_descendants 1\nnr_descendants 1\nnr_dying_descendants 0").is_err()
        );
    }

    #[test]
    fn hot_unplug_and_silent_inheritance_disable_a_non_reversible_cpuset() {
        let parent = Mask::parse("0-3").unwrap();
        let partial = Mask::parse("2-3").unwrap();
        assert!(clipping("4-5", &parent, &parent));
        assert!(clipping("2-5", &partial, &parent));
        assert!(clipping("", &partial, &parent));
        assert!(!clipping("", &parent, &parent));
        assert!(!clipping("2-3", &partial, &parent));
    }
}
