//! Process labels for Android LXC payloads and Flatpak application scopes.
//! Keep exact package case in separate maps. A sandbox command or icon
//! alone cannot grant control, nor can it replace a native executable.

use super::IndexedAppMeta;
use niridesk_sys::{
    CgroupGroupUnit, DesktopAppEntry, ProcessEntry, WaydroidAppInfo, WaydroidLaunch,
    extract_cgroup_grouping_unit, validate_flatpak_app_id, waydroid_cpu,
};
use std::{collections::HashMap, path::Path};

type Entries = HashMap<String, Option<IndexedAppMeta>>;

#[derive(Debug, Clone, Default)]
pub(super) struct Sandboxes {
    android: Entries,
    flatpak: Entries,
    flatpak_commands: Entries,
}

fn register(entries: &mut Entries, id: String, app: &DesktopAppEntry) {
    entries
        .entry(id)
        .and_modify(|slot| *slot = None)
        .or_insert_with(|| Some(IndexedAppMeta::new(app, 100)));
}

fn flatpak_app_id<'a>(argv: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let mut args = argv.into_iter();
    if !matches!(
        args.next()?,
        "flatpak" | "/usr/bin/flatpak" | "/usr/local/bin/flatpak"
    ) || args.next()? != "run"
    {
        return None;
    }
    let id = args.find(|arg| !arg.starts_with('-'))?;
    validate_flatpak_app_id(id).ok()
}

/// Flatpak uses app-flatpak-<escaped ID>-<instance>.scope. A hyphen
/// inside an ID is escaped as \x2d. Never split an unescaped arbitrary
/// desktop ID or take the last component of an unrelated scope.
fn flatpak_scope(proc: &ProcessEntry) -> Option<String> {
    let (parent, unit) = proc.cgroup_path.rsplit_once('/')?;
    let id = unit.strip_prefix("app-flatpak-")?.strip_suffix(".scope")?;
    let (id, instance) = id.rsplit_once('-')?;
    if instance.is_empty()
        || !instance.bytes().all(|b| b.is_ascii_digit())
        || id.contains('-')
        || id.len() > 768
    {
        return None;
    }
    let uid = proc.uid;
    if parent != format!("/user.slice/user-{uid}.slice/user@{uid}.service/app.slice") {
        return None;
    }
    let decoded = id.replace("\\x2d", "-");
    validate_flatpak_app_id(&decoded).ok()?;
    Some(decoded)
}

fn android_package(cmdline: &str) -> Option<&str> {
    let token = cmdline.split_whitespace().next()?;
    if let Some((package, process)) = token.split_once(':') {
        if process.is_empty()
            || !process
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return None;
        }
        return Some(package);
    }
    Some(token)
}

pub(super) enum Origin<'a> {
    Native,
    Sandboxed(Option<&'a IndexedAppMeta>),
}

impl Sandboxes {
    /// Return true for sandbox launchers, even malformed ones. They must
    /// never create native aliases such as "run", "flatpak" or "chrome".
    pub(super) fn add(&mut self, app: &DesktopAppEntry) -> bool {
        if WaydroidLaunch::requires_review(app) {
            if let Some(export) = WaydroidAppInfo::from_desktop(app, "en_US") {
                register(&mut self.android, export.package_name, app);
            }
            // Only the valid full UI entry belongs in the native index.
            return !matches!(
                waydroid_cpu::desktop_target(&app.desktop_id, &app.exec_argv),
                Some(waydroid_cpu::Target::Container)
            ) || app.terminal
                || app.working_dir.is_some()
                || !app
                    .exec_raw
                    .split_ascii_whitespace()
                    .eq(app.exec_argv.iter().map(String::as_str));
        }
        if app
            .exec_argv
            .first()
            .and_then(|s| Path::new(s).file_name())
            .is_some_and(|name| name == "flatpak")
        {
            if let Some(id) = flatpak_app_id(app.exec_argv.iter().map(String::as_str))
                && app.desktop_id.strip_suffix(".desktop") == Some(id)
                && !app.terminal
            {
                register(&mut self.flatpak, id.to_owned(), app);
                let options = app
                    .exec_argv
                    .iter()
                    .skip(2)
                    .take_while(|s| s.starts_with('-'));
                if let Some(command) = options.filter_map(|s| s.strip_prefix("--command=")).next()
                    && !command.is_empty()
                    && !command.contains('/')
                {
                    register(&mut self.flatpak_commands, command.to_owned(), app);
                }
            }
            return true;
        }
        false
    }

    pub(super) fn identify(&self, proc: &ProcessEntry, image: Option<&str>) -> Origin<'_> {
        let path = &proc.cgroup_path;
        if path.contains("/lxc.") {
            if path.ends_with("/lxc.payload.waydroid")
                && matches!(extract_cgroup_grouping_unit(path), Some(CgroupGroupUnit::Container { container_key }) if container_key == "lxc:waydroid")
            {
                let meta =
                    android_package(&proc.cmdline).and_then(|id| self.android.get(id)?.as_ref());
                return Origin::Sandboxed(meta);
            }
            // Monitors, other guests and similarly named delegated cgroups
            // do not establish a package identity.
            return Origin::Sandboxed(None);
        }
        // A native program from the kernel image table must never be
        // relabeled by a user-named scope or a launcher-like argument.
        if image.is_some_and(|name| !matches!(name, "flatpak" | "bwrap")) {
            return Origin::Native;
        }
        if path.contains("/app-flatpak-") {
            let meta = flatpak_scope(proc).and_then(|id| self.flatpak.get(&id)?.as_ref());
            return Origin::Sandboxed(meta);
        }
        // On systems without user scopes only consider a direct /app/bin
        // image with matching comm and a unique exported command.
        if image.is_none()
            && let Some(command) = proc
                .cmdline
                .split_whitespace()
                .next()
                .and_then(|value| value.strip_prefix("/app/bin/"))
            && command == proc.name
            && let Some(meta) = self.flatpak_commands.get(command)
        {
            return Origin::Sandboxed(meta.as_ref());
        }
        if image.unwrap_or(&proc.name) == "flatpak" {
            let meta = flatpak_app_id(proc.cmdline.split_whitespace())
                .and_then(|id| self.flatpak.get(id)?.as_ref());
            return Origin::Sandboxed(meta);
        }
        Origin::Native
    }
}
