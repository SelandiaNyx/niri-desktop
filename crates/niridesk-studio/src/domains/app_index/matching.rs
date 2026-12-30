//! Build native, Flatpak and Android display indices on a worker. Process
//! matching reads only immutable snapshots. Launches and process actions
//! must independently revalidate identity and never trust these labels.

use niridesk_ipc::UiLocale;
use niridesk_sys::{DesktopAppEntry, ProcessEntry};

use super::exec_parsing::{
    extract_desktop_exec_binary, extract_process_exec_and_script, is_cli_or_shell_utility,
    is_generic_app_token, is_interpreter_or_shell, strip_common_bin_suffix,
};
use super::package_icons::semantic_process_icon;
use super::sandboxes::Origin;
use super::{DesktopAppIndex, IndexedAppMeta, images::SystemImages};

impl DesktopAppIndex {
    /// Worker-only. The three catalog producers already scan XDG directories
    /// in spawn_blocking. Never rebuild the fixed system index during filtering.
    pub fn from_apps(apps: &[DesktopAppEntry]) -> Self {
        let mut index = Self {
            images: SystemImages::capture(),
            names: super::names::Names::from_apps(apps),
            ..Self::default()
        };
        for app in apps {
            if index.sandboxes.add(app) {
                continue;
            }
            let mut insert_key = |key: String, prio: u8| {
                if key.is_empty() {
                    return;
                }
                index
                    .by_key
                    .entry(key)
                    .and_modify(|existing| {
                        if prio > existing.prio
                            || (prio == existing.prio
                                && existing.icon.is_none()
                                && app.icon.is_some())
                        {
                            *existing = IndexedAppMeta::new(app, prio);
                        }
                    })
                    .or_insert_with(|| IndexedAppMeta::new(app, prio));
            };
            let did = app.desktop_id.as_str();
            let stem = did
                .strip_suffix(".desktop")
                .unwrap_or(did)
                .to_ascii_lowercase();
            // 1. Exact desktop_id stem (highest precedence, e.g. `waydroid`, `google-chrome`, `alacritty`)
            insert_key(stem.clone(), 100);

            // 2. StartupWMClass (non-generic)
            if let Some(ref wm) = app.startup_wm_class {
                let wm_l = wm.trim().to_ascii_lowercase();
                if !wm_l.is_empty() && !is_generic_app_token(&wm_l) {
                    insert_key(wm_l, 85);
                }
            }

            // 3. Primary executable basename (skips wrappers like `env`, `gpu-run`, `portable`, `sh`)
            if let Some((bin, is_subcommand)) = extract_desktop_exec_binary(&app.exec_argv) {
                // An exact sampled image may match only a command position,
                // not a title, icon alias or arbitrary desktop filename.
                if let Some(first) = app.exec_argv.first()
                    && let Some(command) = first
                        .strip_prefix("/usr/bin/")
                        .or_else(|| (!first.contains('/')).then_some(first.as_str()))
                    && command.eq_ignore_ascii_case(&bin)
                    && !is_cli_or_shell_utility(&bin)
                    && !is_generic_app_token(&bin)
                {
                    index
                        .commands
                        .entry(command.to_owned())
                        .and_modify(|slot| *slot = None)
                        .or_insert_with(|| Some(IndexedAppMeta::new(app, 100)));
                }
                let prio = if bin == stem {
                    95
                } else if is_subcommand {
                    45
                } else {
                    80
                };
                insert_key(bin.clone(), prio);
                if let Some(stripped) = strip_common_bin_suffix(&bin)
                    && !is_generic_app_token(stripped)
                {
                    insert_key(stripped.to_string(), prio.saturating_sub(5));
                }
            }

            // 4. Reverse-DNS last segment (e.g. `org.gnome.Nautilus` -> `nautilus`, skipping generic `desktop`/`app`)
            if let Some(last_seg) = stem.rsplit('.').next()
                && last_seg != stem
                && last_seg.len() >= 2
                && !is_generic_app_token(last_seg)
            {
                insert_key(last_seg.to_string(), 70);
            }

            // 5. Single-word English name (lowest precedence, skipping generic words)
            let lower_en = app.name_en.trim().to_ascii_lowercase();
            if !lower_en.is_empty() && !lower_en.contains(' ') && !is_generic_app_token(&lower_en) {
                insert_key(lower_en, 60);
            }
        }

        index
    }

    fn resolve_meta_for_process(&self, proc: &ProcessEntry) -> Option<&IndexedAppMeta> {
        let image = proc
            .target
            .and_then(|sample| self.images.name(sample.executable_key()));
        self.resolve_observed(proc, image)
    }

    fn native_name(&self, name: &str) -> Option<&IndexedAppMeta> {
        if name.is_empty() || is_cli_or_shell_utility(name) {
            return None;
        }
        if let Some(exact) = self.commands.get(name) {
            return exact.as_ref();
        }
        self.by_key
            .get(name)
            .or_else(|| strip_common_bin_suffix(name).and_then(|key| self.by_key.get(key)))
    }

    pub(super) fn resolve_observed(
        &self,
        proc: &ProcessEntry,
        image: Option<&str>,
    ) -> Option<&IndexedAppMeta> {
        if let Origin::Sandboxed(meta) = self.sandboxes.identify(proc, image) {
            return meta;
        }
        let comm = proc.name.trim().to_ascii_lowercase();
        let actual = image.unwrap_or(&comm);

        // Kernel image outranks comm, argv[0], and all user-controlled
        // --desktop_file_hint arguments. A known non-app never borrows an
        // unrelated launcher just because its command line mentions one.
        if let Some(image) = image
            && !is_interpreter_or_shell(image)
            && !image.starts_with("python3.")
        {
            return self.commands.get(image)?.as_ref();
        }

        let tokens: Vec<_> = proc
            .cmdline
            .split_whitespace()
            .take(8)
            .map(str::to_owned)
            .collect();
        let executable = extract_process_exec_and_script(&tokens);
        if is_interpreter_or_shell(actual) || actual.starts_with("python3.") {
            let (bin, script) = executable?;
            if !is_interpreter_or_shell(&bin)
                || (actual != bin && !(actual.starts_with("python3.") && bin == "python3"))
            {
                return None;
            }
            let script = script?;
            // A reviewed Waydroid submission uses the canonical Python file.
            return self.native_name(if script == "waydroid.py" {
                "waydroid"
            } else {
                &script
            });
        }
        if is_cli_or_shell_utility(actual) {
            return None;
        }
        if let Some(meta) = self.native_name(actual) {
            return Some(meta);
        }
        let (bin, _) = executable?;
        if is_cli_or_shell_utility(&bin) {
            return None;
        }
        // Linux task names may be truncated. Arbitrary command arguments
        // and arbitrary hints never participate in fallback matching.
        if actual != bin && !(actual.len() == 15 && bin.starts_with(actual)) {
            return None;
        }
        if let Some(meta) = self.native_name(&bin) {
            return Some(meta);
        }
        let first = tokens.first()?.to_ascii_lowercase();
        let alias = match bin.as_str() {
            "chrome" if first.starts_with("/opt/google/chrome/") => "google-chrome",
            "zeditor" | "zed-editor" => "zed",
            "steamwebhelper" => "steam",
            "linuxqq" => "qq",
            "obs-studio" => "com.obsproject.studio",
            "lutris" => "net.lutris.lutris",
            _ => return None,
        };
        self.native_name(alias)
    }

    /// Display-only lookup. Never authorize process control by this ID.
    pub fn resolve_desktop_id_for_process(&self, proc: &ProcessEntry) -> Option<&str> {
        self.resolve_meta_for_process(proc)
            .map(|m| m.desktop_id.as_str())
    }

    /// Resolve structured application identity (`app_key`, localized `display_name`, `icon`,
    /// and whether a real `.desktop` entry matched) for Windows-style grouped process trees.
    pub fn resolve_process_app_identity(
        &self,
        proc: &ProcessEntry,
        locale: UiLocale,
    ) -> Option<niridesk_sys::ProcessAppIdentity> {
        if let Some(meta) = self.resolve_meta_for_process(proc) {
            let display_name = if locale.is_zh() {
                meta.name_zh
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(meta.name_en.as_str())
                    .to_string()
            } else {
                meta.name_en.clone()
            };
            let stem = meta.desktop_id.trim_end_matches(".desktop");
            let app_key =
                if stem.starts_with("waydroid.") || proc.cgroup_path.contains("/app-flatpak-") {
                    stem.to_owned()
                } else {
                    stem.to_ascii_lowercase()
                };
            return Some(niridesk_sys::ProcessAppIdentity {
                app_key,
                display_name,
                icon: meta.icon.clone(),
                is_desktop_app: true,
            });
        }

        let comm_lower = proc.name.trim().to_ascii_lowercase();
        let cmd_lower = proc
            .cmdline
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        semantic_process_icon(&comm_lower, &cmd_lower).map(|icon| {
            niridesk_sys::ProcessAppIdentity {
                app_key: String::new(),
                display_name: proc.name.clone(),
                icon: Some(icon.to_string()),
                is_desktop_app: false,
            }
        })
    }

    /// Resolve `(icon_spec, friendly_display_name)` for a live `/proc` process entry.
    pub fn resolve_for_process(
        &self,
        proc: &ProcessEntry,
        locale: UiLocale,
    ) -> (Option<String>, Option<String>) {
        if let Some(meta) = self.resolve_meta_for_process(proc) {
            let friendly = if locale.is_zh() {
                meta.name_zh
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(meta.name_en.as_str())
                    .to_string()
            } else {
                meta.name_en.clone()
            };
            return (meta.icon.clone(), Some(friendly));
        }

        let comm_lower = proc.name.trim().to_ascii_lowercase();
        let cmd_lower = proc
            .cmdline
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let fallback_icon = semantic_process_icon(&comm_lower, &cmd_lower);
        (fallback_icon.map(ToOwned::to_owned), None)
    }
}
