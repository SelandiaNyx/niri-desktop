//! High-accuracy desktop application index (`DesktopAppIndex`), token-boundary search
//! scorer, Waydroid sub-app extractor, and semantic process icon resolver.

use std::collections::HashMap;
use std::path::Path;

use niridesk_ipc::UiLocale;
use niridesk_sys::{DesktopAppEntry, ProcessEntry};

/// Score a multi-token search query against primary (title/name/ID) and secondary
/// (description/command/keywords) fields. Returns `None` if any whitespace-separated token
/// fails to match, or `Some(score)` ranked higher for exact / prefix / primary matches.
pub fn score_search_match(
    query: &str,
    primary_fields: &[&str],
    secondary_fields: &[&str],
) -> Option<u32> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some(0);
    }
    let primary_lower: Vec<String> = primary_fields
        .iter()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase())
        .collect();
    let secondary_lower: Vec<String> = secondary_fields
        .iter()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase())
        .collect();

    let mut total: u32 = 0;
    for tok in trimmed.split_whitespace() {
        let tok_l = tok.to_lowercase();
        let mut best: u32 = 0;

        for field in &primary_lower {
            if *field == tok_l {
                best = best.max(120);
            } else if field.starts_with(&tok_l) {
                best = best.max(85);
            } else if contains_at_token_boundary(field, &tok_l) {
                best = best.max(65);
            } else if field.contains(&tok_l) {
                best = best.max(45);
            }
        }
        if best == 0 {
            for field in &secondary_lower {
                if *field == tok_l {
                    best = best.max(35);
                } else if contains_at_token_boundary(field, &tok_l) {
                    best = best.max(25);
                } else if field.contains(&tok_l) {
                    best = best.max(15);
                }
            }
        }
        if best == 0 {
            return None;
        }
        total = total.saturating_add(best);
    }
    Some(total)
}

fn contains_at_token_boundary(haystack: &str, needle: &str) -> bool {
    for (idx, _) in haystack.match_indices(needle) {
        if idx == 0 {
            return true;
        }
        if let Some(prev) = haystack[..idx].chars().next_back()
            && matches!(prev, ' ' | '-' | '_' | '.' | '/' | ':' | '(' | '[')
        {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone)]
struct IndexedAppMeta {
    prio: u8,
    desktop_id: String,
    icon: Option<String>,
    name_en: String,
    name_zh: Option<String>,
}

/// Fast O(1) priority-ranked lookup index mapping running processes and Arch packages
/// to their installed `.desktop` application icons and localized display names.
///
/// Enforces strict isolation for container/wrapper `.desktop` entries (e.g. Waydroid Android
/// sub-apps `waydroid.<pkg>.desktop` or `portable`/`gpu-run` wrappers) so sub-apps never
/// hijack the host runtime (`waydroid`) or native host apps (`google-chrome`).
#[derive(Debug, Clone, Default)]
pub struct DesktopAppIndex {
    by_key: HashMap<String, IndexedAppMeta>,
}

impl DesktopAppIndex {
    pub fn from_apps(apps: &[DesktopAppEntry]) -> Self {
        let mut by_key: HashMap<String, IndexedAppMeta> = HashMap::with_capacity(apps.len() * 4);

        let mut insert_key = |key: String,
                              prio: u8,
                              desktop_id: &str,
                              val: &(Option<String>, String, Option<String>)| {
            if key.is_empty() {
                return;
            }
            by_key
                .entry(key)
                .and_modify(|existing| {
                    let better_prio = prio > existing.prio;
                    let same_prio_gains_icon =
                        prio == existing.prio && existing.icon.is_none() && val.0.is_some();
                    if better_prio || same_prio_gains_icon {
                        *existing = IndexedAppMeta {
                            prio,
                            desktop_id: desktop_id.to_string(),
                            icon: val.0.clone(),
                            name_en: val.1.clone(),
                            name_zh: val.2.clone(),
                        };
                    }
                })
                .or_insert_with(|| IndexedAppMeta {
                    prio,
                    desktop_id: desktop_id.to_string(),
                    icon: val.0.clone(),
                    name_en: val.1.clone(),
                    name_zh: val.2.clone(),
                });
        };

        for app in apps {
            let val = (app.icon.clone(), app.name_en.clone(), app.name_zh.clone());
            let did = app.desktop_id.as_str();
            let stem = did
                .strip_suffix(".desktop")
                .unwrap_or(did)
                .to_ascii_lowercase();

            // Waydroid-exported Android sub-apps (`Exec=waydroid app launch <android.pkg>` or
            // `desktop_id` = `waydroid.<pkg>.desktop`) must ONLY index their own desktop_id
            // and exact Android package ID — never hijack `"waydroid"` or host app names like `"chrome"`.
            if let Some(android_pkg) = extract_waydroid_subapp_package(app, &stem) {
                insert_key(stem, 90, did, &val);
                if !android_pkg.is_empty() {
                    insert_key(android_pkg, 95, did, &val);
                }
                continue;
            }

            // 1. Exact desktop_id stem (highest precedence, e.g. `waydroid`, `google-chrome`, `alacritty`)
            insert_key(stem.clone(), 100, did, &val);

            // 2. StartupWMClass (non-generic)
            if let Some(ref wm) = app.startup_wm_class {
                let wm_l = wm.trim().to_ascii_lowercase();
                if !wm_l.is_empty() && !is_generic_app_token(&wm_l) {
                    insert_key(wm_l, 85, did, &val);
                }
            }

            // 3. Primary executable basename (skips wrappers like `env`, `gpu-run`, `portable`, `sh`)
            if let Some((bin, is_subcommand)) = extract_desktop_exec_binary(&app.exec_argv) {
                let prio = if bin == stem {
                    95
                } else if is_subcommand {
                    45
                } else {
                    80
                };
                insert_key(bin.clone(), prio, did, &val);
                if let Some(stripped) = strip_common_bin_suffix(&bin)
                    && !is_generic_app_token(stripped)
                {
                    insert_key(stripped.to_string(), prio.saturating_sub(5), did, &val);
                }
            }

            // 4. Reverse-DNS last segment (e.g. `org.gnome.Nautilus` -> `nautilus`, skipping generic `desktop`/`app`)
            if let Some(last_seg) = stem.rsplit('.').next()
                && last_seg != stem
                && last_seg.len() >= 2
                && !is_generic_app_token(last_seg)
            {
                insert_key(last_seg.to_string(), 70, did, &val);
            }

            // 5. Single-word English name (lowest precedence, skipping generic words)
            let lower_en = app.name_en.trim().to_ascii_lowercase();
            if !lower_en.is_empty()
                && !lower_en.contains(' ')
                && !is_generic_app_token(&lower_en)
            {
                insert_key(lower_en, 60, did, &val);
            }
        }
        Self { by_key }
    }

    fn resolve_meta_for_process(&self, proc: &ProcessEntry) -> Option<&IndexedAppMeta> {
        let mut candidates: Vec<String> = Vec::with_capacity(8);
        let cmd_tokens: Vec<String> = proc
            .cmdline
            .split_whitespace()
            .map(ToOwned::to_owned)
            .collect();
        let comm_lower = proc.name.trim().to_ascii_lowercase();
        let cmd_lower = proc.cmdline.to_ascii_lowercase();

        // 1. Explicit `--desktop_file_hint=<id>` (e.g. Waydroid graphics composer)
        for tok in &cmd_tokens {
            if let Some(hint) = tok.strip_prefix("--desktop_file_hint=") {
                let stem = hint
                    .trim()
                    .strip_suffix(".desktop")
                    .unwrap_or(hint.trim())
                    .to_ascii_lowercase();
                if !stem.is_empty() {
                    candidates.push(stem);
                }
            }
        }

        // 2. Direct Android package process name inside Waydroid (e.g. `com.bilibili.azurlane`)
        if let Some(first_tok) = cmd_tokens.first() {
            let t = first_tok.trim().to_ascii_lowercase();
            if t.contains('.') && !t.contains('/') {
                candidates.push(t);
            }
        }

        // 3. Primary executable (and launched script basename for interpreters like `python3 /usr/bin/waydroid`)
        let mut primary_bin: Option<String> = None;
        if let Some((bin, script_opt)) = extract_process_exec_and_script(&cmd_tokens) {
            if let Some(script) = script_opt {
                candidates.push(script);
            }
            primary_bin = Some(bin.clone());
            if !is_interpreter_or_shell(&bin) {
                candidates.push(bin.clone());
                if let Some(stripped) = strip_common_bin_suffix(&bin) {
                    candidates.push(stripped.to_string());
                }
            }
        }

        // 4. Process `comm` (kernel `/proc/<pid>/comm`)
        if !comm_lower.is_empty() && !is_interpreter_or_shell(&comm_lower) {
            candidates.push(comm_lower.clone());
            if let Some(stripped) = strip_common_bin_suffix(&comm_lower) {
                candidates.push(stripped.to_string());
            }
        }

        // 5. Well-known multi-process / container path heuristics — strictly skipped for shells
        //    and generic CLI tools (so `rg waydroid` or `nvim chrome.conf` is never mislabeled!)
        let is_cli_util = is_cli_or_shell_utility(&comm_lower)
            || primary_bin
                .as_deref()
                .is_some_and(is_cli_or_shell_utility);
        if !is_cli_util {
            let first_exec_lower = cmd_tokens
                .first()
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            for (needle, alias) in [
                ("/opt/google/chrome/", "google-chrome"),
                ("/opt/antigravity/", "antigravity"),
                ("antigravity", "antigravity"),
                ("zed-editor", "zed"),
                ("zeditor", "zed"),
                ("steamwebhelper", "steam"),
                ("steamapps", "steam"),
                ("vendor.waydroid", "waydroid"),
                ("service.waydroid", "waydroid"),
                ("/usr/bin/waydroid", "waydroid"),
                ("/var/lib/waydroid", "waydroid"),
                ("waydroid0", "waydroid"),
                ("wechat", "wechat"),
                ("linuxqq", "qq"),
                ("discord", "discord"),
                ("obs-studio", "com.obsproject.studio"),
                ("lutris", "net.lutris.lutris"),
                ("fcitx5", "fcitx5"),
            ] {
                if first_exec_lower.contains(needle)
                    || comm_lower.contains(needle)
                    || cmd_lower.contains(needle)
                {
                    candidates.push(alias.to_string());
                }
            }
        }

        for key in &candidates {
            if let Some(meta) = self.by_key.get(key) {
                return Some(meta);
            }
        }
        None
    }

    /// Resolve the matched `.desktop` ID for a running `/proc` process entry (used for live CPU re-pinning).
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
            let app_key = meta
                .desktop_id
                .trim()
                .trim_end_matches(".desktop")
                .to_ascii_lowercase();
            return Some(niridesk_sys::ProcessAppIdentity {
                app_key,
                display_name,
                icon: meta.icon.clone(),
                is_desktop_app: true,
            });
        }

        let comm_lower = proc.name.trim().to_ascii_lowercase();
        let cmd_lower = proc.cmdline.to_ascii_lowercase();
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
        let cmd_lower = proc.cmdline.to_ascii_lowercase();
        let fallback_icon = semantic_process_icon(&comm_lower, &cmd_lower);
        (fallback_icon.map(ToOwned::to_owned), None)
    }

    /// Resolve an icon name/path for an installed Arch Linux package (`pacman`).
    pub fn resolve_icon_for_package(&self, pkg_name: &str) -> String {
        let lower = pkg_name.trim().to_ascii_lowercase();
        let stripped = strip_common_pkg_suffix(&lower);

        for candidate in [lower.as_str(), stripped] {
            if let Some(meta) = self.by_key.get(candidate)
                && let Some(ref icon) = meta.icon
            {
                return icon.clone();
            }
        }

        // Known package -> desktop/icon aliases
        let alias = match lower.as_str() {
            "google-chrome" | "google-chrome-stable" => Some("google-chrome"),
            "antigravity-latest-bin" | "antigravity-cli" => Some("antigravity"),
            "wechat" | "wechat-bin" => Some("wechat"),
            "linuxqq" => Some("qq"),
            "neovim" => Some("nvim"),
            "zed" => Some("zed"),
            "yazi" => Some("yazi"),
            "nautilus" => Some("org.gnome.Nautilus"),
            "alacritty" => Some("Alacritty"),
            "steam" => Some("steam"),
            "lutris" => Some("lutris"),
            "obs-studio" => Some("com.obsproject.Studio"),
            "mpv" => Some("mpv"),
            "firefox" => Some("firefox"),
            "telegram-desktop" => Some("telegram"),
            "discord" => Some("discord"),
            "docker" | "docker-compose" | "docker-buildx" => Some("drive-multidisk-symbolic"),
            "waydroid" => Some("waydroid"),
            "niri" => Some("video-display-symbolic"),
            "btop" | "nvtop" | "htop" | "lazygit" | "fzf" | "fd" | "ripgrep" | "fish" | "bash" => {
                Some("utilities-terminal-symbolic")
            }
            "fcitx5" | "fcitx5-rime" | "fcitx5-gtk" | "fcitx5-qt" | "fcitx5-configtool" => {
                Some("input-keyboard-symbolic")
            }
            "pipewire" | "pipewire-pulse" | "pipewire-alsa" | "wireplumber" => {
                Some("audio-speakers-symbolic")
            }
            "networkmanager" | "doggo" | "curl" | "openssh" => Some("network-wireless-symbolic"),
            "bluez" | "blueman" => Some("bluetooth-symbolic"),
            "rust" | "rust-analyzer" | "rust-src" | "lua-language-server" | "stylua"
            | "tree-sitter-cli" | "git" | "gcc" | "clang" | "nodejs" | "npm" => {
                Some("applications-development-symbolic")
            }
            "greetd" | "polkit" | "gnome-keyring" | "gcr-4" | "ufw" | "restic" | "snapper" => {
                Some("security-high-symbolic")
            }
            _ => None,
        };
        if let Some(a) = alias {
            if let Some(meta) = self.by_key.get(&a.to_ascii_lowercase())
                && let Some(ref icon) = meta.icon
            {
                return icon.clone();
            }
            return a.to_string();
        }

        // Check active GtkIconTheme directly by package name (Papirus ships icons for hundreds of packages)
        if let Some(display) = gdk4::Display::default() {
            let theme = gtk4::IconTheme::for_display(&display);
            if theme.has_icon(&lower) {
                return lower;
            }
            if stripped != lower && theme.has_icon(stripped) {
                return stripped.to_string();
            }
        }

        // Semantic package-category symbolic fallback
        if lower.starts_with("lib") || lower.ends_with("-libs") {
            "application-x-sharedlib-symbolic".to_string()
        } else if lower.contains("font") || lower.starts_with("ttf-") || lower.starts_with("otf-") {
            "font-x-generic-symbolic".to_string()
        } else if lower.starts_with("linux")
            || lower.contains("mesa")
            || lower.contains("vulkan")
            || lower.contains("intel-")
            || lower.contains("amd-")
            || lower.contains("nvidia")
        {
            "computer-symbolic".to_string()
        } else if lower.starts_with("python-")
            || lower.starts_with("perl-")
            || lower.starts_with("rust")
            || lower.contains("-devel")
        {
            "applications-development-symbolic".to_string()
        } else if lower.contains("icon-theme") || lower.contains("cursor") || lower.contains("gtk")
        {
            "preferences-desktop-appearance-symbolic".to_string()
        } else {
            "package-x-generic-symbolic".to_string()
        }
    }
}

fn extract_waydroid_subapp_package(app: &DesktopAppEntry, stem_lower: &str) -> Option<String> {
    if let Some(rest) = stem_lower.strip_prefix("waydroid.")
        && !rest.is_empty()
    {
        return Some(rest.to_string());
    }
    let first_base = app
        .exec_argv
        .first()
        .and_then(|s| Path::new(s).file_name())
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase);
    if first_base.as_deref() == Some("waydroid")
        && app
            .exec_argv
            .get(1)
            .is_some_and(|a| a.eq_ignore_ascii_case("app"))
    {
        if app
            .exec_argv
            .get(2)
            .is_some_and(|a| a.eq_ignore_ascii_case("launch"))
            && let Some(pkg) = app.exec_argv.get(3)
        {
            return Some(pkg.trim().to_ascii_lowercase());
        }
        return Some(String::new());
    }
    None
}

fn is_generic_app_token(tok: &str) -> bool {
    matches!(
        tok,
        "desktop"
            | "app"
            | "application"
            | "gui"
            | "bin"
            | "client"
            | "server"
            | "helper"
            | "service"
            | "settings"
            | "config"
            | "launcher"
            | "player"
            | "viewer"
            | "editor"
            | "browser"
            | "terminal"
            | "manager"
            | "studio"
            | "plus"
            | "api"
            | "main"
            | "portable"
            | "flatpak"
            | "snap"
            | "python"
            | "python3"
    )
}

fn is_interpreter_or_shell(bin: &str) -> bool {
    matches!(
        bin,
        "sh" | "bash"
            | "fish"
            | "zsh"
            | "dash"
            | "python"
            | "python3"
            | "perl"
            | "ruby"
            | "node"
            | "lua"
            | "env"
    )
}

fn is_cli_or_shell_utility(bin: &str) -> bool {
    is_interpreter_or_shell(bin)
        || matches!(
            bin,
            "rg" | "grep"
                | "egrep"
                | "fgrep"
                | "find"
                | "fd"
                | "cat"
                | "less"
                | "more"
                | "tail"
                | "head"
                | "nvim"
                | "vim"
                | "vi"
                | "git"
                | "cargo"
                | "rustc"
                | "sed"
                | "awk"
                | "ps"
                | "pgrep"
                | "pkill"
                | "kill"
                | "sudo"
                | "doas"
                | "man"
                | "ls"
                | "cp"
                | "mv"
                | "rm"
                | "tar"
                | "curl"
                | "wget"
                | "ssh"
                | "systemctl"
                | "journalctl"
                | "top"
                | "btop"
                | "htop"
                | "nvtop"
                | "bat"
                | "eza"
        )
}

/// Extract `(binary_basename, is_subcommand_variant)` from a `.desktop` `Exec` argv,
/// skipping launcher wrappers (`env`, `gpu-run igpu --`, `portable`, `gamemoderun`, etc.).
fn extract_desktop_exec_binary(argv: &[String]) -> Option<(String, bool)> {
    let mut i = 0;
    while i < argv.len() {
        let t = argv[i].trim();
        if t.is_empty() || t.starts_with('-') || t.contains('=') || t.starts_with('%') {
            i += 1;
            continue;
        }
        let base = Path::new(t)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(t)
            .to_ascii_lowercase();
        if base == "gpu-run" {
            // `gpu-run <mode> -- <real-bin> ...`
            if let Some(sep_pos) = argv[i + 1..].iter().position(|a| a == "--") {
                i = i + 1 + sep_pos + 1;
                continue;
            }
            i += 1;
            continue;
        }
        if matches!(
            base.as_str(),
            "env"
                | "sh"
                | "bash"
                | "fish"
                | "zsh"
                | "setsid"
                | "dbus-run-session"
                | "gamemoderun"
                | "mangohud"
                | "prime-run"
                | "gamescope"
                | "portable"
                | "flatpak"
                | "snap"
                | "firejail"
                | "bwrap"
                | "xdg-open"
                | "wine"
                | "proton"
                | "python"
                | "python3"
                | "perl"
                | "ruby"
                | "node"
                | "java"
        ) {
            i += 1;
            continue;
        }
        let is_subcmd = argv[i + 1..].iter().any(|a| {
            matches!(
                a.as_str(),
                "--base" | "--calc" | "--draw" | "--impress" | "--math" | "--writer"
            )
        });
        return Some((base, is_subcmd));
    }
    None
}

/// Extract `(exec_basename, optional_script_basename)` from a live `/proc/<pid>/cmdline`.
fn extract_process_exec_and_script(argv: &[String]) -> Option<(String, Option<String>)> {
    let mut i = 0;
    while i < argv.len() {
        let t = argv[i].trim();
        if t.is_empty() || t.starts_with('-') || t.contains('=') {
            i += 1;
            continue;
        }
        let base = Path::new(t)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(t)
            .to_ascii_lowercase();
        if matches!(
            base.as_str(),
            "env" | "setsid" | "dbus-run-session" | "gamemoderun"
        ) {
            i += 1;
            continue;
        }
        let script = if matches!(base.as_str(), "python" | "python3" | "perl" | "ruby" | "node") {
            argv[i + 1..].iter().find_map(|arg| {
                let a = arg.trim();
                if a.is_empty() || a.starts_with('-') {
                    return None;
                }
                let sb = Path::new(a)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(a)
                    .to_ascii_lowercase();
                if sb.is_empty() || is_generic_app_token(&sb) {
                    None
                } else {
                    Some(sb)
                }
            })
        } else {
            None
        };
        return Some((base, script));
    }
    None
}

fn strip_common_bin_suffix(name: &str) -> Option<&str> {
    for suffix in ["-stable", "-bin", "-git", "-desktop", "-editor"] {
        if let Some(s) = name.strip_suffix(suffix)
            && !s.is_empty()
        {
            return Some(s);
        }
    }
    None
}

fn strip_common_pkg_suffix(name: &str) -> &str {
    for suffix in ["-latest-bin", "-bin", "-git", "-stable", "-desktop"] {
        if let Some(s) = name.strip_suffix(suffix)
            && !s.is_empty()
        {
            return s;
        }
    }
    name
}

fn semantic_process_icon(comm: &str, cmdline: &str) -> Option<&'static str> {
    if comm.starts_with("niridesk-") || cmdline.contains("niridesk-") {
        Some("preferences-system-symbolic")
    } else if comm.contains("chrome") || comm.contains("chromium") {
        Some("google-chrome")
    } else if comm.contains("firefox") {
        Some("firefox")
    } else if comm.contains("niri") || comm.contains("xwayland") {
        Some("video-display-symbolic")
    } else if comm.contains("pipewire") || comm.contains("wireplumber") || comm.contains("pulse") {
        Some("audio-speakers-symbolic")
    } else if comm.contains("fcitx") {
        Some("input-keyboard-symbolic")
    } else if comm.contains("network") || comm.contains("wpa_") || comm.contains("ssh") {
        Some("network-wireless-symbolic")
    } else if comm.contains("bluetooth") {
        Some("bluetooth-symbolic")
    } else if comm.contains("docker") || comm.contains("containerd") {
        Some("drive-multidisk-symbolic")
    } else if matches!(
        comm,
        "fish" | "bash" | "zsh" | "sh" | "yazi" | "btop" | "nvtop" | "lazygit" | "tmux"
    ) || comm.contains("alacritty")
    {
        Some("utilities-terminal-symbolic")
    } else if matches!(
        comm,
        "nvim" | "vim" | "rustc" | "cargo" | "rust-analyzer" | "lua-language-se" | "node"
            | "python" | "python3" | "gcc" | "cc1plus" | "ld" | "mold" | "clangd"
    ) {
        Some("applications-development-symbolic")
    } else if comm.contains("systemd")
        || comm.contains("dbus")
        || comm.contains("portal")
        || comm.contains("polkit")
        || comm.contains("udev")
    {
        Some("emblem-system-symbolic")
    } else if comm.contains("mpv") || comm.contains("ffmpeg") || comm.contains("obs") {
        Some("multimedia-player-symbolic")
    } else {
        Some("application-x-executable-symbolic")
    }
}

