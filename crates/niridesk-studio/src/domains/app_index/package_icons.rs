//! Arch package icon resolution and semantic fallback icons for system processes.
//!
//! What this file owns:
//! - [`DesktopAppIndex::resolve_icon_for_package`] combining indexed `.desktop` icons, curated
//!   Arch package aliases, active `GtkIconTheme` lookups, and package-category symbolic fallbacks.
//! - [`semantic_process_icon`] mapping unmatched kernel/system daemons to crisp symbolic icons.
//!
//! What this file does NOT own: `.desktop` entry indexing (`matching.rs`) or wrapper parsing
//! (`exec_parsing.rs`).

use super::DesktopAppIndex;
use super::exec_parsing::strip_common_pkg_suffix;

impl DesktopAppIndex {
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

        // Check active GtkIconTheme directly by package name (Papirus ships icons for hundreds of
        // packages). Gate on `is_initialized_main_thread()` because GTK widgets/themes panic if
        // queried from a background worker or non-main test thread.
        if gtk4::is_initialized_main_thread()
            && let Some(display) = gdk4::Display::default()
        {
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

pub(super) fn semantic_process_icon(comm: &str, cmdline: &str) -> Option<&'static str> {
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
        "nvim"
            | "vim"
            | "rustc"
            | "cargo"
            | "rust-analyzer"
            | "lua-language-se"
            | "node"
            | "python"
            | "python3"
            | "gcc"
            | "cc1plus"
            | "ld"
            | "mold"
            | "clangd"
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
