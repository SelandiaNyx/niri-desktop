//! Shared domain UI primitives, scroll-and-flash card anchor registry, and cross-domain hooks
//! across all 10 complete Selandia Studio domains.

pub mod appearance;
pub mod audio_capture;
pub mod configs_audit;
pub mod display_input;
pub mod network_remote;
pub mod notifications_keybinds;
pub mod packages_security;
pub mod performance_gaming;
pub mod storage_services;
pub mod wallpapers;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use libadwaita::prelude::*;
use selandia_ipc::{StudioTab, UiLocale};
use selandia_sys::{DesktopAppEntry, ProcessEntry};

use crate::runtime::{ActiveThemeConfig, StudioRuntime};

type ThemeListener = Box<dyn Fn(&ActiveThemeConfig)>;
pub type StrHook = Rc<RefCell<Option<Box<dyn Fn(&str)>>>>;
pub type LocaleHook = Rc<RefCell<Option<Box<dyn Fn(UiLocale)>>>>;
pub type NavigateCardHook = Rc<RefCell<Option<Box<dyn Fn(StudioTab, &'static str)>>>>;

/// Shared coordinator connecting the shell window, `Ctrl+K` jump bar, locale switcher, and all 10 domains.
#[derive(Clone)]
pub struct DomainCoordinator {
    cards: Rc<RefCell<HashMap<&'static str, (gtk4::ScrolledWindow, gtk4::Widget)>>>,
    flash_seq: Rc<RefCell<HashMap<String, u64>>>,
    theme_listeners: Rc<RefCell<Vec<ThemeListener>>>,
    pub apply_preset_hook: StrHook,
    pub inspect_keybind_hook: StrHook,
    pub locale_switch_hook: LocaleHook,
    pub navigate_card_hook: NavigateCardHook,
    pub active_tab: Rc<RefCell<StudioTab>>,
    pub toast_overlay: libadwaita::ToastOverlay,
    pub overlay_host: gtk4::Overlay,
    pub editor_dirty: Rc<Cell<bool>>,
    pub active_revert_dialog: Rc<Cell<bool>>,
    generation: Rc<Cell<u64>>,
}

impl DomainCoordinator {
    pub fn new(
        toast_overlay: libadwaita::ToastOverlay,
        overlay_host: gtk4::Overlay,
        initial_tab: StudioTab,
    ) -> Self {
        Self {
            cards: Rc::new(RefCell::new(HashMap::new())),
            flash_seq: Rc::new(RefCell::new(HashMap::new())),
            theme_listeners: Rc::new(RefCell::new(Vec::new())),
            apply_preset_hook: Rc::new(RefCell::new(None)),
            inspect_keybind_hook: Rc::new(RefCell::new(None)),
            locale_switch_hook: Rc::new(RefCell::new(None)),
            navigate_card_hook: Rc::new(RefCell::new(None)),
            active_tab: Rc::new(RefCell::new(initial_tab)),
            toast_overlay,
            overlay_host,
            editor_dirty: Rc::new(Cell::new(false)),
            active_revert_dialog: Rc::new(Cell::new(false)),
            generation: Rc::new(Cell::new(0)),
        }
    }

    pub fn toast(&self, msg: &str) {
        let toast = libadwaita::Toast::builder()
            .title(msg)
            .timeout(3)
            .build();
        self.toast_overlay.add_toast(toast);
    }

    pub fn clear_for_rebuild(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.cards.borrow_mut().clear();
        self.flash_seq.borrow_mut().clear();
        self.theme_listeners.borrow_mut().clear();
        *self.apply_preset_hook.borrow_mut() = None;
        *self.inspect_keybind_hook.borrow_mut() = None;
        self.editor_dirty.set(false);
    }

    pub fn generation(&self) -> u64 {
        self.generation.get()
    }

    /// Run a background future on the main loop only if the UI generation has not changed
    /// (no locale/window rebuild occurred) and the coordinator's overlay host is still alive.
    pub fn spawn_scoped<T, Fut, F>(&self, runtime: &StudioRuntime, fut: Fut, on_done: F)
    where
        T: Send + 'static,
        Fut: Future<Output = T> + Send + 'static,
        F: FnOnce(T) + 'static,
    {
        let gen_ref = Rc::clone(&self.generation);
        let expected_gen = gen_ref.get();
        let host_weak = self.overlay_host.downgrade();
        runtime.spawn_on_main(fut, move |val| {
            if gen_ref.get() == expected_gen && host_weak.upgrade().is_some() {
                on_done(val);
            }
        });
    }

    pub fn register_card(
        &self,
        card_id: &'static str,
        scroller: &gtk4::ScrolledWindow,
        card: &impl IsA<gtk4::Widget>,
    ) {
        self.cards.borrow_mut().insert(
            card_id,
            (scroller.clone(), card.upcast_ref::<gtk4::Widget>().clone()),
        );
    }

    pub fn on_theme_changed(&self, listener: impl Fn(&ActiveThemeConfig) + 'static) {
        self.theme_listeners.borrow_mut().push(Box::new(listener));
    }

    pub fn notify_theme_changed(&self, cfg: &ActiveThemeConfig) {
        for cb in self.theme_listeners.borrow().iter() {
            cb(cfg);
        }
    }

    pub fn request_locale_switch(&self, locale: UiLocale) {
        let cb_opt = self.locale_switch_hook.borrow();
        if let Some(ref cb) = *cb_opt {
            cb(locale);
        }
    }

    pub fn navigate_to(&self, tab: StudioTab, card_id: &'static str) {
        let cb_opt = self.navigate_card_hook.borrow();
        if let Some(ref cb) = *cb_opt {
            cb(tab, card_id);
        }
    }

    /// Scroll `card_id`'s parent `ScrolledWindow` to bring `card_id` into focus and flash its border.
    pub fn scroll_and_flash_card(&self, card_id: &str) {
        let entry = self.cards.borrow().get(card_id).cloned();
        let Some((scroller, card)) = entry else {
            return;
        };

        card.add_css_class("jump-flash");
        let seq_key = card_id.to_string();
        let next_seq = {
            let mut map = self.flash_seq.borrow_mut();
            let val = map.get(&seq_key).copied().unwrap_or(0).wrapping_add(1);
            map.insert(seq_key.clone(), val);
            val
        };
        let scroller_clone = scroller.clone();
        let card_clone = card.clone();
        glib::timeout_add_local_once(Duration::from_millis(45), move || {
            if let Some(content) = scroller_clone.child()
                && let Some(bounds) = card_clone.compute_bounds(&content)
            {
                let vadj = scroller_clone.vadjustment();
                let target_y = f64::from(bounds.y()) - 14.0;
                vadj.set_value(target_y.max(0.0));
            }
        });

        let seq_map = Rc::clone(&self.flash_seq);
        glib::timeout_add_local_once(Duration::from_millis(950), move || {
            if seq_map.borrow().get(&seq_key).copied() == Some(next_seq) {
                card.remove_css_class("jump-flash");
            }
        });
    }
}

/// Visual tone for domain status pill badges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeKind {
    Neutral,
    Accent,
    Ok,
    Warn,
    Err,
}

/// Atomically replace sibling `nyx-badge-*` semantic classes and update badge text.
pub fn set_badge_state(lbl: &gtk4::Label, kind: BadgeKind, text: &str) {
    for cls in [
        "nyx-badge-accent",
        "nyx-badge-ok",
        "nyx-badge-warn",
        "nyx-badge-err",
    ] {
        lbl.remove_css_class(cls);
    }
    lbl.add_css_class("nyx-badge");
    match kind {
        BadgeKind::Neutral => {}
        BadgeKind::Accent => lbl.add_css_class("nyx-badge-accent"),
        BadgeKind::Ok => lbl.add_css_class("nyx-badge-ok"),
        BadgeKind::Warn => lbl.add_css_class("nyx-badge-warn"),
        BadgeKind::Err => lbl.add_css_class("nyx-badge-err"),
    }
    lbl.set_text(text);
}

/// Present a destructive confirmation dialog using `libadwaita::AlertDialog`.
pub fn confirm_destructive(
    parent: Option<&impl IsA<gtk4::Widget>>,
    heading: &str,
    body: &str,
    accept_label: &str,
    on_confirm: impl FnOnce() + 'static,
) {
    let cancel_label = if selandia_design::contains_cjk(accept_label)
        || selandia_design::contains_cjk(heading)
    {
        "取消"
    } else {
        "Cancel"
    };
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .build();
    dialog.add_response("cancel", cancel_label);
    dialog.add_response("confirm", accept_label);
    dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    let confirm_cb = RefCell::new(Some(on_confirm));
    let win_parent = parent.and_then(|w| w.root().and_then(|r| r.downcast::<gtk4::Window>().ok()));
    dialog.choose(
        win_parent.as_ref(),
        gtk4::gio::Cancellable::NONE,
        move |resp| {
            if resp == "confirm"
                && let Some(cb) = confirm_cb.borrow_mut().take()
            {
                cb();
            }
        },
    );
}

/// Set pointer cursor via GTK4 widget API (never forbidden CSS `cursor:`).
pub fn set_pointer(widget: &impl IsA<gtk4::Widget>) {
    widget.set_cursor_from_name(Some("pointer"));
}

/// Create a `gtk4::Image` guaranteed to resolve in the active `GtkIconTheme` (zero missing-glyph boxes).
pub fn safe_icon(preferred: Option<&str>, fallback: &str) -> gtk4::Image {
    if let Some(display) = gdk4::Display::default() {
        let theme = gtk4::IconTheme::for_display(&display);
        if let Some(p) = preferred
            && !p.is_empty()
            && theme.has_icon(p)
        {
            return gtk4::Image::from_icon_name(p);
        }
        if theme.has_icon(fallback) {
            return gtk4::Image::from_icon_name(fallback);
        }
    }
    gtk4::Image::from_icon_name("emblem-system-symbolic")
}

/// Create a crisp pixel-sized `gtk4::Image` supporting BOTH absolute icon file paths
/// (e.g. `/usr/share/pixmaps/*.png`, Steam/WeChat/Chrome assets) AND `GtkIconTheme` icon names
/// (exact, lowercase, or extension-stripped), with guaranteed clean fallback.
pub fn app_icon_widget(preferred: Option<&str>, fallback: &str, pixel_size: i32) -> gtk4::Image {
    let size = pixel_size.clamp(16, 64);
    let img = (|| -> Option<gtk4::Image> {
        let raw = preferred?.trim();
        if raw.is_empty() {
            return None;
        }
        if raw.contains('/') {
            let path = Path::new(raw);
            if path.is_file() {
                return Some(gtk4::Image::from_file(path));
            }
        }
        let display = gdk4::Display::default()?;
        let theme = gtk4::IconTheme::for_display(&display);
        if theme.has_icon(raw) {
            return Some(gtk4::Image::from_icon_name(raw));
        }
        let lower = raw.to_ascii_lowercase();
        if lower != raw && theme.has_icon(&lower) {
            return Some(gtk4::Image::from_icon_name(&lower));
        }
        for ext in [".png", ".svg", ".xpm", ".ico", ".webp"] {
            if let Some(stem) = raw.strip_suffix(ext) {
                if theme.has_icon(stem) {
                    return Some(gtk4::Image::from_icon_name(stem));
                }
                let stem_lower = stem.to_ascii_lowercase();
                if theme.has_icon(&stem_lower) {
                    return Some(gtk4::Image::from_icon_name(&stem_lower));
                }
            }
        }
        None
    })()
    .unwrap_or_else(|| safe_icon(None, fallback));
    img.set_pixel_size(size);
    img.set_valign(gtk4::Align::Center);
    img
}

/// Fast O(1) lookup index mapping running processes and Arch packages to their installed
/// `.desktop` application icons and localized display names.
#[derive(Debug, Clone, Default)]
pub struct DesktopAppIndex {
    by_key: HashMap<String, (Option<String>, String, Option<String>)>,
}

impl DesktopAppIndex {
    pub fn from_apps(apps: &[DesktopAppEntry]) -> Self {
        let mut by_key: HashMap<String, (Option<String>, String, Option<String>)> =
            HashMap::with_capacity(apps.len() * 4);
        for app in apps {
            let val = (app.icon.clone(), app.name_en.clone(), app.name_zh.clone());
            let mut keys: Vec<String> = Vec::with_capacity(6);
            let stem = app
                .desktop_id
                .strip_suffix(".desktop")
                .unwrap_or(&app.desktop_id)
                .to_ascii_lowercase();
            keys.push(stem.clone());
            if let Some(last_seg) = stem.rsplit('.').next()
                && last_seg != stem
                && last_seg.len() >= 2
            {
                keys.push(last_seg.to_string());
            }
            if let Some(ref wm) = app.startup_wm_class
                && !wm.trim().is_empty()
            {
                keys.push(wm.trim().to_ascii_lowercase());
            }
            if let Some(bin) = extract_primary_exec_basename(&app.exec_argv) {
                keys.push(bin);
            }
            let lower_en = app.name_en.trim().to_ascii_lowercase();
            if !lower_en.is_empty() && !lower_en.contains(' ') {
                keys.push(lower_en);
            }
            for k in keys {
                if !k.is_empty() {
                    by_key
                        .entry(k)
                        .and_modify(|existing| {
                            if existing.0.is_none() && val.0.is_some() {
                                *existing = val.clone();
                            }
                        })
                        .or_insert_with(|| val.clone());
                }
            }
        }
        Self { by_key }
    }

    /// Resolve `(icon_spec, friendly_display_name)` for a live `/proc` process entry.
    pub fn resolve_for_process(
        &self,
        proc: &ProcessEntry,
        locale: UiLocale,
    ) -> (Option<String>, Option<String>) {
        let mut candidates: Vec<String> = Vec::with_capacity(6);
        let cmd_tokens: Vec<String> = proc
            .cmdline
            .split_whitespace()
            .map(ToOwned::to_owned)
            .collect();
        if let Some(bin) = extract_primary_exec_basename(&cmd_tokens) {
            candidates.push(bin.clone());
            if let Some(stripped) = strip_common_bin_suffix(&bin) {
                candidates.push(stripped.to_string());
            }
        }
        let comm_lower = proc.name.trim().to_ascii_lowercase();
        if !comm_lower.is_empty() {
            candidates.push(comm_lower.clone());
            if let Some(stripped) = strip_common_bin_suffix(&comm_lower) {
                candidates.push(stripped.to_string());
            }
        }
        // Check cmdline fragments for well-known multi-process apps (Chrome, Antigravity, Zed, Steam, Waydroid)
        let cmd_lower = proc.cmdline.to_ascii_lowercase();
        for (needle, alias) in [
            ("/opt/google/chrome/", "google-chrome"),
            ("antigravity", "antigravity"),
            ("zed-editor", "zed"),
            ("zeditor", "zed"),
            ("steamwebhelper", "steam"),
            ("steamapps", "steam"),
            ("waydroid", "waydroid"),
            ("wechat", "wechat"),
            ("linuxqq", "qq"),
            ("discord", "discord"),
            ("obs-studio", "com.obsproject.studio"),
            ("lutris", "net.lutris.lutris"),
            ("fcitx5", "fcitx5"),
        ] {
            if cmd_lower.contains(needle) || comm_lower.contains(needle) {
                candidates.push(alias.to_string());
            }
        }

        for key in &candidates {
            if let Some((icon, name_en, name_zh)) = self.by_key.get(key) {
                let friendly = if locale.is_zh() {
                    name_zh
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(name_en.as_str())
                        .to_string()
                } else {
                    name_en.clone()
                };
                return (icon.clone(), Some(friendly));
            }
        }

        // Semantic fallback icon for CLI/system/daemon processes with no `.desktop` file
        let fallback_icon = semantic_process_icon(&comm_lower, &cmd_lower);
        (fallback_icon.map(ToOwned::to_owned), None)
    }

    /// Resolve an icon name/path for an installed Arch Linux package (`pacman`).
    pub fn resolve_icon_for_package(&self, pkg_name: &str) -> String {
        let lower = pkg_name.trim().to_ascii_lowercase();
        let stripped = strip_common_pkg_suffix(&lower);

        for candidate in [lower.as_str(), stripped] {
            if let Some((Some(icon), _, _)) = self.by_key.get(candidate) {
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
            if let Some((Some(icon), _, _)) = self.by_key.get(&a.to_ascii_lowercase()) {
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

fn extract_primary_exec_basename(argv: &[String]) -> Option<String> {
    for tok in argv {
        let t = tok.trim();
        if t.is_empty() || t.starts_with('-') || t.contains('=') {
            continue;
        }
        let base = Path::new(t)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(t)
            .to_ascii_lowercase();
        if matches!(
            base.as_str(),
            "env" | "sh" | "bash" | "fish" | "zsh" | "setsid" | "dbus-run-session" | "gamemoderun"
        ) {
            continue;
        }
        return Some(base);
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
    if comm.starts_with("selandia-") || cmdline.contains("selandia-") {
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

/// Configure single-line end-ellipsized label via Pango (never forbidden CSS `text-overflow:`).
pub fn configure_ellipsize(label: &gtk4::Label, max_chars: i32) {
    label.set_single_line_mode(true);
    label.set_ellipsize(pango::EllipsizeMode::End);
    if max_chars > 0 {
        label.set_max_width_chars(max_chars);
    }
}

/// Create a standard scrollable domain page container (`nyx-domain-page`) clamped for 4K readability.
pub fn create_domain_scroller() -> (gtk4::ScrolledWindow, gtk4::Box) {
    let scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .hexpand(true)
        .vexpand(true)
        .build();
    scroller.add_css_class("nyx-studio-viewport");

    let page_box = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    page_box.add_css_class("nyx-domain-page");
    page_box.set_hexpand(true);

    let clamp = libadwaita::Clamp::builder()
        .maximum_size(1180)
        .tightening_threshold(880)
        .hexpand(true)
        .child(&page_box)
        .build();
    scroller.set_child(Some(&clamp));
    (scroller, page_box)
}

/// Build the pure single-language editorial hero banner at the top of a domain.
pub fn build_domain_hero(
    category_overline: &str,
    title: &str,
    subtitle: &str,
    initial_badge: &str,
) -> (gtk4::Box, gtk4::Label) {
    let hero = gtk4::Box::new(gtk4::Orientation::Horizontal, 14);
    hero.add_css_class("nyx-domain-hero");
    hero.set_hexpand(true);

    let left_col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    left_col.set_hexpand(true);

    let overline = gtk4::Label::new(Some(category_overline));
    overline.add_css_class("nyx-overline");
    overline.set_halign(gtk4::Align::Start);

    let headline = gtk4::Label::new(Some(title));
    headline.add_css_class("nyx-headline");
    headline.set_halign(gtk4::Align::Start);

    let sub = gtk4::Label::new(Some(subtitle));
    sub.add_css_class("nyx-caption");
    sub.set_halign(gtk4::Align::Start);
    sub.set_wrap(true);
    sub.set_xalign(0.0);

    left_col.append(&overline);
    left_col.append(&headline);
    left_col.append(&sub);

    let badge = gtk4::Label::new(Some(initial_badge));
    badge.add_css_class("nyx-badge");
    badge.add_css_class("nyx-badge-accent");
    badge.add_css_class("nyx-tabular");
    badge.set_valign(gtk4::Align::Center);

    hero.append(&left_col);
    hero.append(&badge);
    (hero, badge)
}

/// Build a structured `.nyx-domain-card` with pure single-language header & right-hand action box.
pub fn build_section_card(
    title: &str,
    subtitle: Option<&str>,
) -> (gtk4::Box, gtk4::Box, gtk4::Box) {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    card.add_css_class("nyx-domain-card");
    card.set_hexpand(true);

    let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    header_row.set_hexpand(true);

    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    title_col.set_hexpand(true);

    let lbl_title = gtk4::Label::new(Some(title));
    lbl_title.add_css_class("nyx-section-title");
    lbl_title.set_halign(gtk4::Align::Start);
    title_col.append(&lbl_title);

    if let Some(sub_txt) = subtitle {
        let sub_lbl = gtk4::Label::new(Some(sub_txt));
        sub_lbl.add_css_class("nyx-caption");
        sub_lbl.set_halign(gtk4::Align::Start);
        sub_lbl.set_xalign(0.0);
        sub_lbl.set_wrap(true);
        title_col.append(&sub_lbl);
    }

    let header_actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    header_actions.set_valign(gtk4::Align::Center);

    header_row.append(&title_col);
    header_row.append(&header_actions);

    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    body.set_hexpand(true);

    card.append(&header_row);
    card.append(&body);

    (card, header_actions, body)
}

pub fn make_pill_button(label: &str, active: bool) -> gtk4::Button {
    let b = gtk4::Button::with_label(label);
    b.add_css_class("nyx-pill-btn");
    if active {
        b.add_css_class("active");
    }
    set_pointer(&b);
    b
}

pub fn set_pill_active(btn: &gtk4::Button, active: bool) {
    if active {
        btn.add_css_class("active");
    } else {
        btn.remove_css_class("active");
    }
}

pub fn clear_box_children(container: &gtk4::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}

pub fn labeled_field(label: &str, widget: &impl IsA<gtk4::Widget>) -> gtk4::Box {
    let col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let lbl = gtk4::Label::new(Some(label));
    lbl.add_css_class("nyx-caption");
    lbl.set_halign(gtk4::Align::Start);
    col.append(&lbl);
    col.append(widget);
    col
}
