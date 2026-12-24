//! Cross-ecosystem theme renderer and transactional disk writer facade (`ThemeTargetPaths`,
//! `write_cross_app_themes`), decomposed into four cohesive submodules under
//! `crates/niridesk-design/src/writers/`:
//! - `atomic_io`: `DesignWriteError`, symlink-safe pre-flight checks, `fsync` + `rename` writer,
//!   managed appearance block merging, and TOML/INI/Lua/comment escaping primitives.
//! - `niri_gtk_qt`: Niri `theme.kdl`, KDE `kdeglobals`, Qt6ct (`qt6ct.conf` + 22-role `QPalette`),
//!   GTK 3/4 `settings.ini` sync, and GNOME / XDG Desktop Portal settings mapping.
//! - `terminals_editors`: Alacritty `alacritty.toml`, Fish `niridesk_theme.fish`, Neovim
//!   `niridesk_palette.lua` + `/proc`-checked `SIGUSR1` hot-reload, and Yazi `theme.toml`.
//! - `im_media_monitors`: Fcitx5 `classicui` vector bundle + `classicui.conf`, `btop` theme & conf,
//!   `cava` theme, and `mpv` OSD/OSC managed appearance blocks.
//!
//! - **What this `mod.rs` owns**: `ThemeTargetPaths` layout under `$XDG_CONFIG_HOME` /
//!   `$XDG_DATA_HOME`, `write_cross_app_themes` 31-file transactional orchestration, and full
//!   backward-compatible `pub use` re-exports so `niridesk-studio`, `niridesk-shell`,
//!   `niridesk-ctl`, and `niridesk-design/src/lib.rs` require zero import changes.
//! - **Explicitly does NOT own**: Token math (`tokens.rs`, `contrast.rs`), GTK CSS generation
//!   (`gtk_css.rs`), or Niri layout/display configs (`niridesk-sys`).
//! - **Safety invariants**: Pre-flight validation rejects symlinks (`DesignWriteError::SymlinkRejected`)
//!   on `fcitx5_theme_dir` and all 31 destination files/parents plus invalid scales (`0.5..=4.0`)
//!   before mutating any file on disk, preserves user options via managed blocks/key merges, and
//!   atomically `fsync` + `rename`s every target.

pub mod atomic_io;
pub mod im_media_monitors;
pub mod niri_gtk_qt;
pub mod terminals_editors;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::gtk_css::{
    GtkVersion, generate_app_gtk_css, generate_clean_gtk3_user_css,
    generate_named_gtk3_theme_css, generate_named_gtk4_theme_css, generate_shell_gtk4_css,
};
use crate::presets::{default_preset, find_preset};
use crate::tokens::{ColorMode, ResolvedTheme};

use atomic_io::{
    atomic_write_text, read_existing_non_symlink, reject_if_symlink_target, upsert_managed_block,
};
use im_media_monitors::{sync_btop_conf, sync_fcitx5_classicui_conf};
use niri_gtk_qt::is_live_gtk4_settings_target;
use terminals_editors::is_live_nvim_palette_target;

pub use atomic_io::DesignWriteError;
pub use im_media_monitors::{
    Fcitx5ThemeBundle, render_btop_theme, render_cava_theme, render_fcitx5_theme, render_mpv_conf,
    render_mpv_osc_conf,
};
pub use niri_gtk_qt::{
    GnomePortalSettings, map_accent_to_gnome_portal_name, render_kdeglobals, render_niri_kdl,
    render_niri_kdl_with_rail_style, render_qt6ct_color_scheme, render_qt6ct_conf,
    resolve_gnome_portal_settings, sync_gnome_desktop_portal_settings, sync_gtk_settings_ini,
    sync_kdeglobals, sync_qt6ct_conf,
};
pub use terminals_editors::{
    render_alacritty_toml, render_fish_theme, render_nvim_palette_lua, render_yazi_theme_toml,
    signal_nvim_theme_reload,
};

/// Destination layout for atomic 11-application cross-ecosystem theme writing.
#[derive(Debug, Clone)]
pub struct ThemeTargetPaths {
    pub shell_gtk4_css: PathBuf,
    pub niri_theme_kdl: PathBuf,
    pub alacritty_toml: PathBuf,
    pub gtk3_css: PathBuf,
    pub gtk4_css: PathBuf,
    pub gtk3_dark_theme_css: PathBuf,
    pub gtk3_light_theme_css: PathBuf,
    pub gtk4_dark_theme_css: PathBuf,
    pub gtk4_light_theme_css: PathBuf,
    pub gtk3_settings_ini: PathBuf,
    pub gtk4_settings_ini: PathBuf,
    pub fcitx5_theme_dir: PathBuf,
    pub fcitx5_classicui_conf: PathBuf,
    pub kdeglobals: PathBuf,
    pub qt6ct_colors_conf: PathBuf,
    pub qt6ct_conf: PathBuf,
    pub btop_theme: PathBuf,
    pub btop_conf: PathBuf,
    pub cava_theme: PathBuf,
    pub mpv_conf: PathBuf,
    pub mpv_osc_conf: PathBuf,
    pub fish_theme: PathBuf,
    pub nvim_palette_lua: PathBuf,
    pub yazi_theme_toml: PathBuf,
}

impl ThemeTargetPaths {
    /// Construct isolated paths rooted under `config_home` and `data_home` (or a test sandbox).
    pub fn under_roots(config_home: impl AsRef<Path>, data_home: impl AsRef<Path>) -> Self {
        let cfg = config_home.as_ref();
        let data = data_home.as_ref();
        Self {
            shell_gtk4_css: cfg.join("niridesk/shell.css"),
            niri_theme_kdl: cfg.join("niri/theme/theme.kdl"),
            alacritty_toml: cfg.join("niri/theme/alacritty.toml"),
            gtk3_css: cfg.join("gtk-3.0/gtk.css"),
            gtk4_css: cfg.join("gtk-4.0/gtk.css"),
            gtk3_dark_theme_css: data.join("themes/NiriDesk-Dark/gtk-3.0/gtk.css"),
            gtk3_light_theme_css: data.join("themes/NiriDesk-Light/gtk-3.0/gtk.css"),
            gtk4_dark_theme_css: data.join("themes/NiriDesk-Dark/gtk-4.0/gtk.css"),
            gtk4_light_theme_css: data.join("themes/NiriDesk-Light/gtk-4.0/gtk.css"),
            gtk3_settings_ini: cfg.join("gtk-3.0/settings.ini"),
            gtk4_settings_ini: cfg.join("gtk-4.0/settings.ini"),
            fcitx5_theme_dir: data.join("fcitx5/themes/niridesk"),
            fcitx5_classicui_conf: cfg.join("fcitx5/conf/classicui.conf"),
            kdeglobals: cfg.join("kdeglobals"),
            qt6ct_colors_conf: cfg.join("qt6ct/colors/niridesk.conf"),
            qt6ct_conf: cfg.join("qt6ct/qt6ct.conf"),
            btop_theme: cfg.join("btop/themes/niridesk.theme"),
            btop_conf: cfg.join("btop/btop.conf"),
            cava_theme: cfg.join("cava/themes/niridesk"),
            mpv_conf: cfg.join("mpv/mpv.conf"),
            mpv_osc_conf: cfg.join("mpv/script-opts/osc.conf"),
            fish_theme: cfg.join("fish/conf.d/niridesk_theme.fish"),
            nvim_palette_lua: cfg.join("nvim/lua/niridesk_palette.lua"),
            yazi_theme_toml: cfg.join("yazi/theme.toml"),
        }
    }
}

/// Atomically write all 11 cross-ecosystem application themes:
/// 1. Shell GTK4 CSS (`niridesk/shell.css`)
/// 2. Niri (`niri/theme/theme.kdl`)
/// 3. Alacritty (`niri/theme/alacritty.toml`)
/// 4. GTK 3 & GTK 4 / Libadwaita (`gtk-3.0/gtk.css`, `gtk-4.0/gtk.css`)
/// 5. Fcitx5 (`fcitx5/themes/niridesk/*`)
/// 6. Qt6ct & KDE (`kdeglobals`, `qt6ct/colors/niridesk.conf`, `qt6ct/qt6ct.conf` — Fusion + Papirus)
/// 7. btop (`btop/themes/niridesk.theme`, non-destructive `btop/btop.conf`)
/// 8. cava (`cava/themes/niridesk`)
/// 9. mpv (`mpv/mpv.conf`, `mpv/script-opts/osc.conf` preserving user options) & Fish (`fish/conf.d/niridesk_theme.fish`)
/// 10. Neovim (`nvim/lua/niridesk_palette.lua` + non-blocking `SIGUSR1` live hot-reload when targeting live user config)
/// 11. Yazi v26.9.1 (`yazi/theme.toml`, omitting `[icon]` to retain built-in Nerd Font icons)
///
/// Uses explicit Dark and Light [`ResolvedTheme`] instances so dynamic wallpaper themes and custom
/// palettes never fall back to `default_preset()` when generating opposite-polarity GTK themes.
pub fn write_cross_app_themes_pair(
    dark_theme: &ResolvedTheme,
    light_theme: &ResolvedTheme,
    active_is_dark: bool,
    targets: &ThemeTargetPaths,
    output_scale: f64,
) -> Result<Vec<PathBuf>, DesignWriteError> {
    let theme = if active_is_dark {
        dark_theme
    } else {
        light_theme
    };
    // Pre-flight validation & rendering so invalid scale/symlink never causes partial writes.
    let fcitx = render_fcitx5_theme(theme, output_scale)?;
    if let Ok(meta) = fs::symlink_metadata(&targets.fcitx5_theme_dir)
        && meta.file_type().is_symlink()
    {
        return Err(DesignWriteError::SymlinkRejected(
            targets.fcitx5_theme_dir.clone(),
        ));
    }

    let existing_btop_conf = read_existing_non_symlink(&targets.btop_conf)?;
    let existing_classicui_conf = read_existing_non_symlink(&targets.fcitx5_classicui_conf)?;
    let existing_mpv_conf = read_existing_non_symlink(&targets.mpv_conf)?;
    let existing_osc_conf = read_existing_non_symlink(&targets.mpv_osc_conf)?;
    let existing_gtk3_ini = read_existing_non_symlink(&targets.gtk3_settings_ini)?;
    let existing_gtk4_ini = read_existing_non_symlink(&targets.gtk4_settings_ini)?;
    let existing_kdeglobals = read_existing_non_symlink(&targets.kdeglobals)?;
    let existing_qt6ct_conf = read_existing_non_symlink(&targets.qt6ct_conf)?;

    let btop_conf_merged = sync_btop_conf(existing_btop_conf.as_deref());
    let classicui_conf_merged =
        sync_fcitx5_classicui_conf(existing_classicui_conf.as_deref(), &fcitx.classicui_keys);
    let mpv_conf_merged =
        upsert_managed_block(existing_mpv_conf.as_deref(), &render_mpv_conf(theme));
    let osc_conf_merged =
        upsert_managed_block(existing_osc_conf.as_deref(), &render_mpv_osc_conf(theme));
    let gtk3_ini_merged =
        sync_gtk_settings_ini(existing_gtk3_ini.as_deref(), theme, GtkVersion::Gtk3);
    let gtk4_ini_merged =
        sync_gtk_settings_ini(existing_gtk4_ini.as_deref(), theme, GtkVersion::Gtk4);
    let kdeglobals_merged = sync_kdeglobals(existing_kdeglobals.as_deref(), theme);
    let qt6ct_conf_merged =
        sync_qt6ct_conf(existing_qt6ct_conf.as_deref(), theme, &targets.qt6ct_colors_conf);

    let mut pairs: Vec<(PathBuf, String)> = Vec::with_capacity(31);
    pairs.extend([
        (
            targets.shell_gtk4_css.clone(),
            generate_shell_gtk4_css(theme),
        ),
        (targets.niri_theme_kdl.clone(), render_niri_kdl(theme)),
        (targets.alacritty_toml.clone(), render_alacritty_toml(theme)),
        (
            targets.gtk3_css.clone(),
            generate_clean_gtk3_user_css(theme),
        ),
        (
            targets.gtk4_css.clone(),
            generate_app_gtk_css(theme, GtkVersion::Gtk4),
        ),
        (
            targets.gtk3_dark_theme_css.clone(),
            generate_named_gtk3_theme_css(dark_theme),
        ),
        (
            targets.gtk3_light_theme_css.clone(),
            generate_named_gtk3_theme_css(light_theme),
        ),
        (
            targets.gtk4_dark_theme_css.clone(),
            generate_named_gtk4_theme_css(dark_theme),
        ),
        (
            targets.gtk4_light_theme_css.clone(),
            generate_named_gtk4_theme_css(light_theme),
        ),
        (targets.gtk3_settings_ini.clone(), gtk3_ini_merged),
        (targets.gtk4_settings_ini.clone(), gtk4_ini_merged),
        (targets.kdeglobals.clone(), kdeglobals_merged),
        (
            targets.qt6ct_colors_conf.clone(),
            render_qt6ct_color_scheme(theme),
        ),
        (targets.qt6ct_conf.clone(), qt6ct_conf_merged),
        (targets.btop_theme.clone(), render_btop_theme(theme)),
        (targets.btop_conf.clone(), btop_conf_merged),
        (targets.cava_theme.clone(), render_cava_theme(theme)),
        (targets.mpv_conf.clone(), mpv_conf_merged),
        (targets.mpv_osc_conf.clone(), osc_conf_merged),
        (targets.fish_theme.clone(), render_fish_theme(theme)),
        (targets.fcitx5_classicui_conf.clone(), classicui_conf_merged),
        (
            targets.nvim_palette_lua.clone(),
            render_nvim_palette_lua(theme),
        ),
        (
            targets.yazi_theme_toml.clone(),
            render_yazi_theme_toml(theme),
        ),
    ]);
    for (filename, content) in fcitx.files {
        pairs.push((targets.fcitx5_theme_dir.join(filename), content));
    }

    for (path, _) in &pairs {
        reject_if_symlink_target(path)?;
    }

    // Snapshot previous contents before mutating so a mid-batch write error rolls back all
    // earlier targets instead of leaving a half-applied cross-ecosystem theme.
    let mut rollback: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::with_capacity(pairs.len());
    for (path, _) in &pairs {
        let prev = atomic_io::read_existing_non_symlink_bytes(path)?;
        rollback.push((path.clone(), prev));
    }

    let mut written = Vec::with_capacity(pairs.len());
    for (idx, (path, content)) in pairs.into_iter().enumerate() {
        if let Err(err) = atomic_write_text(&path, &content) {
            for (prev_path, prev_bytes) in rollback.into_iter().take(idx).rev() {
                match prev_bytes {
                    Some(bytes) => {
                        if let Ok(text) = String::from_utf8(bytes) {
                            let _ = atomic_write_text(&prev_path, &text);
                        }
                    }
                    None => {
                        let _ = fs::remove_file(&prev_path);
                    }
                }
            }
            return Err(err);
        }
        written.push(path);
    }

    if is_live_gtk4_settings_target(&targets.gtk4_settings_ini) {
        sync_gnome_desktop_portal_settings(theme);
        signal_fcitx5_theme_reload();
    }

    if is_live_nvim_palette_target(&targets.nvim_palette_lua) {
        signal_nvim_theme_reload();
    }

    Ok(written)
}

/// Backward-compatible single-theme wrapper around [`write_cross_app_themes_pair`].
///
/// Automatically resolves the opposite polarity for both static presets and `dynamic:<variant>:<hex>`
/// themes without silently falling back to `default_preset()`.
pub fn write_cross_app_themes(
    theme: &ResolvedTheme,
    targets: &ThemeTargetPaths,
    output_scale: f64,
) -> Result<Vec<PathBuf>, DesignWriteError> {
    let build_opposite_polarity = |target_mode: ColorMode| -> ResolvedTheme {
        let mut alt = if let Some((variant, seed)) =
            crate::color_field::parse_dynamic_preset_id(&theme.preset_id)
        {
            crate::color_field::resolve_dynamic_theme(&crate::color_field::DynamicThemeRequest {
                seed,
                variant,
                mode: target_mode,
                eye_care: theme.eye_care,
                corner_profile: theme.corner_profile,
                reduced_motion: theme.reduced_motion,
                opacity_override: theme.opacity_override,
                font_scale: Some(theme.font_scale),
                optical_frost_ring: theme.optical_frost_ring,
            })
        } else {
            let preset_ref = find_preset(&theme.preset_id).unwrap_or_else(default_preset);
            preset_ref
                .resolve_with_overrides(
                    target_mode,
                    theme.eye_care,
                    theme.reduced_motion,
                    theme.opacity_override,
                    Some(theme.font_scale),
                )
                .with_corner_profile(theme.corner_profile)
                .with_optical_frost_ring(theme.optical_frost_ring)
        };
        alt = alt.with_icon_theme(theme.icon_theme_override.clone());
        alt.ui_sans_family = theme.ui_sans_family.clone();
        alt.cjk_fallback_family = theme.cjk_fallback_family.clone();
        alt.display_family = theme.display_family.clone();
        alt.mono_family = theme.mono_family.clone();
        alt.base_size_px = theme.base_size_px;
        alt.mono_size_pt = theme.mono_size_pt;
        alt
    };
    let (dark_theme, light_theme) = if theme.mode.is_dark() {
        (theme.clone(), build_opposite_polarity(ColorMode::Light))
    } else {
        (build_opposite_polarity(ColorMode::Dark), theme.clone())
    };
    write_cross_app_themes_pair(
        &dark_theme,
        &light_theme,
        theme.mode.is_dark(),
        targets,
        output_scale,
    )
}

/// Non-blocking best-effort Fcitx5 live theme reload (`fcitx5-remote -r`) so switching presets
/// or Dark/Light updates candidate popup colors immediately without restarting the IME daemon.
///
/// Only runs when writing to live user config (`!cfg!(test)`) and degrades silently if `fcitx5`
/// or `fcitx5-remote` is not installed/running on a minimal Arch setup.
static FCITX5_RELOAD_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

fn signal_fcitx5_theme_reload() {
    if cfg!(test) {
        return;
    }
    let _ = atomic_io::spawn_single_flight_bounded(
        &FCITX5_RELOAD_IN_FLIGHT,
        "niridesk-fcitx5-reap",
        "fcitx5-remote".to_string(),
        &["-r"],
        Duration::from_secs(2),
    );
}

#[cfg(test)]
mod tests;
