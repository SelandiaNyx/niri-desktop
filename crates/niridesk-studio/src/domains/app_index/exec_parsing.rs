//! `.desktop` `Exec` wrapper stripping, Waydroid sub-app extraction, and CLI utility guards.
//!
//! What this file owns:
//! - Identifying Waydroid-exported Android sub-apps so they only match their own package IDs.
//! - Stripping launcher wrappers (`env`, `gpu-run igpu --`, `gpu-run dgpu`, `gamemoderun`, etc.)
//!   from `.desktop` `Exec` argv and live `/proc/<pid>/cmdline`.
//! - Classifying generic tokens, interpreters/shells, and CLI utilities so commands like
//!   `rg waydroid` or `nvim chrome.conf` are never mislabeled as desktop apps.
//!
//! What this file does NOT own: index lookup (`matching.rs`) or icon aliases (`package_icons.rs`).

use std::path::Path;

use niridesk_sys::DesktopAppEntry;

pub(super) fn extract_waydroid_subapp_package(
    app: &DesktopAppEntry,
    stem_lower: &str,
) -> Option<String> {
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

pub(super) fn is_generic_app_token(tok: &str) -> bool {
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

pub(super) fn is_interpreter_or_shell(bin: &str) -> bool {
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

pub(super) fn is_cli_or_shell_utility(bin: &str) -> bool {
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
/// skipping launcher wrappers (`env`, `gpu-run igpu --`, `gpu-run dgpu`, `portable`, etc.).
pub(super) fn extract_desktop_exec_binary(argv: &[String]) -> Option<(String, bool)> {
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
            // `gpu-run <mode> -- <real-bin> ...` (or `gpu-run <mode> <real-bin> ...`)
            if let Some(sep_pos) = argv[i + 1..].iter().position(|a| a == "--") {
                i = i + 1 + sep_pos + 1;
                continue;
            }
            if argv.get(i + 1).is_some_and(|mode| {
                matches!(mode.to_ascii_lowercase().as_str(), "igpu" | "dgpu" | "auto")
            }) {
                i += 2;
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
pub(super) fn extract_process_exec_and_script(argv: &[String]) -> Option<(String, Option<String>)> {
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

pub(super) fn strip_common_bin_suffix(name: &str) -> Option<&str> {
    for suffix in ["-stable", "-bin", "-git", "-desktop", "-editor"] {
        if let Some(s) = name.strip_suffix(suffix)
            && !s.is_empty()
        {
            return Some(s);
        }
    }
    None
}

pub(super) fn strip_common_pkg_suffix(name: &str) -> &str {
    for suffix in ["-latest-bin", "-bin", "-git", "-stable", "-desktop"] {
        if let Some(s) = name.strip_suffix(suffix)
            && !s.is_empty()
        {
            return s;
        }
    }
    name
}
