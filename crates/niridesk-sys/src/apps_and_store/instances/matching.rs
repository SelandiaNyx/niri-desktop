//! Exact native application matching for Niri windows. An app ID or StartupWMClass
//! is client supplied. It can narrow the search, never establish ownership on
//! its own. Fail closed for shared interpreters, launchers and ambiguous aliases.

use std::collections::{HashMap, HashSet};
use std::fs;

use crate::apps_and_store::launch_spec::resolve_launch_program;
use crate::niri::NiriWindow;
use crate::text_sanitize::sanitize_single_line;

// Bound both procfs lookups and the number of interactive rows that one app can
// inject into a popover. Excess windows remain visible as an unavailable count.
const MAX_CANDIDATES: usize = 128;

use super::{AppWindow, AppWindows, DesktopAppEntry, Key, ProcessTarget, WindowError};

fn aliases(app: &DesktopAppEntry) -> impl Iterator<Item = &str> {
    let stem = app
        .desktop_id
        .strip_suffix(".desktop")
        .unwrap_or(&app.desktop_id);
    [Some(stem), app.startup_wm_class.as_deref()]
        .into_iter()
        .flatten()
        .filter(|v| !v.trim().is_empty())
}

/// Wrappers, shared runtimes and shell scripts cannot prove the identity
/// of their eventual payload. They still support launch and preferences.
fn executable(app: &DesktopAppEntry) -> Option<fs::Metadata> {
    if app.terminal {
        return None;
    }
    let path = resolve_launch_program(app.exec_argv.first()?)?
        .canonicalize()
        .ok()?;
    let name = path.file_name()?.to_str()?;
    if matches!(
        name,
        "sh" | "bash"
            | "zsh"
            | "dash"
            | "fish"
            | "busybox"
            | "env"
            | "ruby"
            | "perl"
            | "node"
            | "nodejs"
            | "deno"
            | "bun"
            | "lua"
            | "java"
            | "flatpak"
            | "snap"
            | "waydroid"
            | "systemd-run"
            | "wine"
            | "wine64"
            | "gtk-launch"
            | "gio"
            | "xdg-open"
            | "bwrap"
            | "mono"
            | "dotnet"
    ) || name.starts_with("python")
        || name.starts_with("electron")
    {
        return None;
    }
    fs::metadata(path).ok().filter(|m| m.is_file())
}

pub(super) fn resolve(
    app: &DesktopAppEntry,
    catalog: &[DesktopAppEntry],
    windows: &[NiriWindow],
) -> Result<AppWindows, WindowError> {
    // Re-scan after package operations. A replacement .desktop file, even
    // with the same ID, must not inherit controls from an old open popover.
    if !catalog.iter().any(|current| current == app) {
        return Err(WindowError::Changed);
    }
    let aliases_for_target: HashSet<String> = aliases(app).map(str::to_ascii_lowercase).collect();
    let ambiguous: HashSet<String> = catalog
        .iter()
        .filter(|entry| entry.desktop_id != app.desktop_id)
        .flat_map(aliases)
        .map(str::to_ascii_lowercase)
        .filter(|alias| aliases_for_target.contains(alias))
        .collect();
    let exe = executable(app);
    let mut result = AppWindows::default();
    let mut observed = HashMap::new();
    let mut ids = HashSet::new();
    for win in windows {
        if !ids.insert(win.id) {
            return Err(WindowError::Changed);
        }
        let Some(app_id) = &win.app_id else { continue };
        let alias = app_id
            .strip_suffix(".desktop")
            .unwrap_or(app_id)
            .to_ascii_lowercase();
        if !aliases_for_target.contains(&alias) {
            continue;
        }
        if result.windows.len() + result.unverified >= MAX_CANDIDATES {
            result.unverified += 1;
            continue;
        }
        let target = win
            .pid
            .filter(|_| !ambiguous.contains(&alias))
            .and_then(|pid| {
                let exe = exe.as_ref()?;
                *observed.entry(pid).or_insert_with(|| {
                    ProcessTarget::observe(pid)
                        .ok()
                        .filter(|t| t.executable_matches(exe))
                })
            });
        let Some(process) = target else {
            result.unverified += 1;
            continue;
        };
        result.windows.push(AppWindow {
            key: Key {
                desktop_id: app.desktop_id.clone(),
                id: win.id,
                app_id: app_id.to_owned(),
                process,
            },
            title: sanitize_single_line(win.title.as_deref().unwrap_or_default(), 128),
            focused: win.is_focused,
        });
    }
    result.windows.sort_by_key(|w| (!w.focused(), w.id()));
    Ok(result)
}
