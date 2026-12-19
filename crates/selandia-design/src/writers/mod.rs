//! Cross-ecosystem theme renderer and transactional disk writer facade (`ThemeTargetPaths`,
//! `write_cross_app_themes`), decomposed into four cohesive submodules under
//! `crates/selandia-design/src/writers/`:
//! - `atomic_io`: `DesignWriteError`, symlink-safe pre-flight checks, `fsync` + `rename` writer,
//!   managed appearance block merging, and TOML/INI/Lua/comment escaping primitives.
//! - `niri_gtk_qt`: Niri `theme.kdl`, KDE `kdeglobals`, Qt6ct (`qt6ct.conf` + 22-role `QPalette`),
//!   GTK 3/4 `settings.ini` sync, and GNOME / XDG Desktop Portal settings mapping.
//! - `terminals_editors`: Alacritty `alacritty.toml`, Fish `selandia_theme.fish`, Neovim
//!   `selandia_palette.lua` + `/proc`-checked `SIGUSR1` hot-reload, and Yazi `theme.toml`.
//! - `im_media_monitors`: Fcitx5 `classicui` vector bundle + `classicui.conf`, `btop` theme & conf,
//!   `cava` theme, and `mpv` OSD/OSC managed appearance blocks.
//!
//! - **What this `mod.rs` owns**: `ThemeTargetPaths` layout under `$XDG_CONFIG_HOME` /
//!   `$XDG_DATA_HOME`, `write_cross_app_themes` 31-file transactional orchestration, and full
//!   backward-compatible `pub use` re-exports so `selandia-studio`, `selandia-shell`,
//!   `selandia-ctl`, and `selandia-design/src/lib.rs` require zero import changes.
//! - **Explicitly does NOT own**: Token math (`tokens.rs`, `contrast.rs`), GTK CSS generation
//!   (`gtk_css.rs`), or Niri layout/display configs (`selandia-sys`).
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
            shell_gtk4_css: cfg.join("selandia-niri/shell.css"),
            niri_theme_kdl: cfg.join("niri/theme/theme.kdl"),
            alacritty_toml: cfg.join("niri/theme/alacritty.toml"),
            gtk3_css: cfg.join("gtk-3.0/gtk.css"),
            gtk4_css: cfg.join("gtk-4.0/gtk.css"),
            gtk3_dark_theme_css: data.join("themes/Selandia-Dark/gtk-3.0/gtk.css"),
            gtk3_light_theme_css: data.join("themes/Selandia-Light/gtk-3.0/gtk.css"),
            gtk4_dark_theme_css: data.join("themes/Selandia-Dark/gtk-4.0/gtk.css"),
            gtk4_light_theme_css: data.join("themes/Selandia-Light/gtk-4.0/gtk.css"),
            gtk3_settings_ini: cfg.join("gtk-3.0/settings.ini"),
            gtk4_settings_ini: cfg.join("gtk-4.0/settings.ini"),
            fcitx5_theme_dir: data.join("fcitx5/themes/selandia-nyx"),
            fcitx5_classicui_conf: cfg.join("fcitx5/conf/classicui.conf"),
            kdeglobals: cfg.join("kdeglobals"),
            qt6ct_colors_conf: cfg.join("qt6ct/colors/selandia-nyx.conf"),
            qt6ct_conf: cfg.join("qt6ct/qt6ct.conf"),
            btop_theme: cfg.join("btop/themes/selandia-nyx.theme"),
            btop_conf: cfg.join("btop/btop.conf"),
            cava_theme: cfg.join("cava/themes/selandia-nyx"),
            mpv_conf: cfg.join("mpv/mpv.conf"),
            mpv_osc_conf: cfg.join("mpv/script-opts/osc.conf"),
            fish_theme: cfg.join("fish/conf.d/selandia_theme.fish"),
            nvim_palette_lua: cfg.join("nvim/lua/selandia_palette.lua"),
            yazi_theme_toml: cfg.join("yazi/theme.toml"),
        }
    }
}

/// Atomically write all 11 cross-ecosystem application themes:
/// 1. Shell GTK4 CSS (`selandia-niri/shell.css`)
/// 2. Niri (`niri/theme/theme.kdl`)
/// 3. Alacritty (`niri/theme/alacritty.toml`)
/// 4. GTK 3 & GTK 4 / Libadwaita (`gtk-3.0/gtk.css`, `gtk-4.0/gtk.css`)
/// 5. Fcitx5 (`fcitx5/themes/selandia-nyx/*`)
/// 6. Qt6ct & KDE (`kdeglobals`, `qt6ct/colors/selandia-nyx.conf`, `qt6ct/qt6ct.conf` — Fusion + Papirus)
/// 7. btop (`btop/themes/selandia-nyx.theme`, non-destructive `btop/btop.conf`)
/// 8. cava (`cava/themes/selandia-nyx`)
/// 9. mpv (`mpv/mpv.conf`, `mpv/script-opts/osc.conf` preserving user options) & Fish (`fish/conf.d/selandia_theme.fish`)
/// 10. Neovim (`nvim/lua/selandia_palette.lua` + non-blocking `SIGUSR1` live hot-reload when targeting live user config)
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
        let prev = match fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(DesignWriteError::SymlinkRejected(path.clone()));
            }
            Ok(meta) if meta.is_file() => fs::read(path).ok(),
            _ => None,
        };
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
fn signal_fcitx5_theme_reload() {
    if cfg!(test) {
        return;
    }
    if let Ok(mut child) = std::process::Command::new("fcitx5-remote")
        .arg("-r")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        // Reap `fcitx5-remote` off the caller thread so long-lived `selandia-shell` never leaks zombies.
        let _ = std::thread::Builder::new()
            .name("selandia-fcitx5-reap".to_string())
            .spawn(move || {
                let _ = child.wait();
            });
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::atomic_io::{MANAGED_BEGIN, escape_quoted_string, sanitize_ini_unquoted};
    use super::*;
    use crate::contrast::Rgb;
    use crate::presets::all_presets;
    use crate::tokens::{ColorMode, EyeCareMode};

    #[test]
    fn write_cross_app_themes_preflight_prevents_partial_writes_and_concurrent_collisions() {
        let sandbox = std::env::temp_dir().join(format!(
            "selandia-preflight-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let targets = ThemeTargetPaths::under_roots(sandbox.join("config"), sandbox.join("data"));
        let theme =
            crate::presets::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);

        // Invalid scale must fail BEFORE creating or modifying any target file.
        assert!(matches!(
            write_cross_app_themes(&theme, &targets, f64::NAN),
            Err(DesignWriteError::InvalidScale(_))
        ));
        assert!(!targets.niri_theme_kdl.exists());
        assert!(!targets.shell_gtk4_css.exists());

        // Symlinked fcitx5 file must fail BEFORE modifying earlier files.
        fs::create_dir_all(&targets.fcitx5_theme_dir).unwrap();
        let decoy = sandbox.join("decoy.conf");
        fs::write(&decoy, "decoy").unwrap();
        std::os::unix::fs::symlink(&decoy, targets.fcitx5_theme_dir.join("theme.conf")).unwrap();
        assert!(matches!(
            write_cross_app_themes(&theme, &targets, 1.25),
            Err(DesignWriteError::SymlinkRejected(_))
        ));
        assert!(!targets.niri_theme_kdl.exists());

        // Concurrent threads writing to the same sandbox must all succeed cleanly.
        let targets2 = ThemeTargetPaths::under_roots(sandbox.join("c2"), sandbox.join("d2"));
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    write_cross_app_themes(&theme, &targets2, 1.25).expect("concurrent write ok");
                });
            }
        });

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn writers_escape_quoted_strings_and_sanitize_ini_tokens() {
        assert_eq!(
            escape_quoted_string("JetBrains \"Nyx\"\\Mono\n\t\r"),
            "JetBrains \\\"Nyx\\\"\\\\Mono\\n\\t\\r"
        );
        assert_eq!(
            sanitize_ini_unquoted("Noto, Sans=Mono\n\r"),
            "Noto SansMono"
        );

        let mut theme =
            crate::presets::default_preset().resolve(ColorMode::Dark, EyeCareMode::Comfort, false);
        theme.mono_family = "JetBrains \"Nyx\"\\Mono".to_string();
        theme.cjk_fallback_family = "Noto Sans \"CJK\"\\SC".to_string();

        let toml = render_alacritty_toml(&theme);
        assert!(toml.contains(r#"family = "JetBrains \"Nyx\"\\Mono""#));

        let mpv_block = render_mpv_conf(&theme);
        assert!(mpv_block.contains(r#"osd-font="Noto Sans \"CJK\"\\SC""#));
    }

    #[test]
    fn cross_app_light_and_dark_themes_meet_contrast_floors_across_all_presets() {
        for preset in all_presets() {
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let theme = preset.resolve(mode, EyeCareMode::Comfort, false);
                let bg = theme.roles.background;

                // 1. Alacritty ANSI normal/bright palette contrast vs terminal background
                let alacritty = render_alacritty_toml(&theme);
                let extract_toml_hex = |section: &str, key: &str| -> Rgb {
                    let body = alacritty.split(section).nth(1).expect(section);
                    let line = body
                        .lines()
                        .find(|l| l.starts_with(&format!("{key} = \"")))
                        .unwrap_or_else(|| panic!("missing {section}.{key}"));
                    let hex_pos = line.find('#').expect("hex");
                    Rgb::from_hex(&line[hex_pos..hex_pos + 7]).unwrap()
                };
                for color_key in ["red", "green", "yellow", "blue", "magenta", "cyan"] {
                    let norm = extract_toml_hex("[colors.normal]", color_key);
                    let bright = extract_toml_hex("[colors.bright]", color_key);
                    assert!(
                        norm.contrast_ratio(bg) >= 4.5,
                        "Alacritty normal.{color_key} contrast failed for {} {:?}",
                        preset.id,
                        mode
                    );
                    assert!(
                        bright.contrast_ratio(bg) >= 4.5,
                        "Alacritty bright.{color_key} contrast failed for {} {:?}",
                        preset.id,
                        mode
                    );
                }

                // 2. btop text & graph colors vs terminal background
                let btop = render_btop_theme(&theme);
                for key in [
                    "main_fg",
                    "title",
                    "hi_fg",
                    "inactive_fg",
                    "temp_start",
                    "temp_mid",
                    "temp_end",
                    "cpu_start",
                    "cpu_mid",
                    "cpu_end",
                    "free_start",
                    "free_mid",
                    "used_start",
                    "used_mid",
                    "download_start",
                    "upload_start",
                ] {
                    let line = btop
                        .lines()
                        .find(|l| l.starts_with(&format!("theme[{key}]=\"#")))
                        .unwrap_or_else(|| panic!("missing btop {key}"));
                    let hex_pos = line.find('#').unwrap();
                    let col = Rgb::from_hex(&line[hex_pos..hex_pos + 7]).unwrap();
                    assert!(
                        col.contrast_ratio(bg) >= 4.5,
                        "btop theme[{key}] contrast ({:.2}) < 4.5 for {} {:?}",
                        col.contrast_ratio(bg),
                        preset.id,
                        mode
                    );
                }

                // 3. Fish syntax colors vs terminal background & selection contrast
                let fish = render_fish_theme(&theme);
                for var in [
                    "fish_color_normal",
                    "fish_color_command",
                    "fish_color_keyword",
                    "fish_color_quote",
                    "fish_color_escape",
                    "fish_color_error",
                    "fish_color_host_remote",
                    "fish_color_autosuggestion",
                ] {
                    let line = fish
                        .lines()
                        .find(|l| l.starts_with(&format!("set --global {var} ")))
                        .unwrap_or_else(|| panic!("missing {var}"));
                    let hex = line.split_whitespace().nth(3).unwrap();
                    let col = Rgb::from_hex(&format!("#{hex}")).unwrap();
                    assert!(
                        col.contrast_ratio(bg) >= 4.5,
                        "Fish {var} contrast ({:.2}) < 4.5 for {} {:?}",
                        col.contrast_ratio(bg),
                        preset.id,
                        mode
                    );
                }
                let sel_line = fish
                    .lines()
                    .find(|l| l.starts_with("set --global fish_color_selection "))
                    .unwrap();
                let sel_fg =
                    Rgb::from_hex(&format!("#{}", sel_line.split_whitespace().nth(3).unwrap()))
                        .unwrap();
                let sel_bg_token = sel_line.split("--background=").nth(1).unwrap();
                let sel_bg = Rgb::from_hex(&format!("#{}", sel_bg_token.trim())).unwrap();
                assert!(
                    sel_fg.contrast_ratio(sel_bg) >= 7.0,
                    "Fish selection contrast < 7.0 for {} {:?}",
                    preset.id,
                    mode
                );
            }
        }
    }

    #[test]
    fn write_cross_app_themes_is_byte_identical_idempotent_in_dark_and_light() {
        let sandbox = std::env::temp_dir().join(format!(
            "selandia-writers-idempotent-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        for mode in [ColorMode::Dark, ColorMode::Light] {
            let mode_root = sandbox.join(mode.as_str());
            let targets =
                ThemeTargetPaths::under_roots(mode_root.join("config"), mode_root.join("data"));
            let theme = crate::presets::default_preset().resolve(mode, EyeCareMode::Comfort, false);

            // Seed user files with custom options to test idempotency of non-destructive merges too.
            let mpv_dir = targets.mpv_conf.parent().unwrap();
            fs::create_dir_all(mpv_dir).unwrap();
            fs::write(&targets.mpv_conf, "hwdec=vaapi\nvolume=80\n").unwrap();

            let osc_dir = targets.mpv_osc_conf.parent().unwrap();
            fs::create_dir_all(osc_dir).unwrap();
            fs::write(&targets.mpv_osc_conf, "layout=bottombar\n").unwrap();

            let btop_dir = targets.btop_conf.parent().unwrap();
            fs::create_dir_all(btop_dir).unwrap();
            fs::write(
                &targets.btop_conf,
                "vim_keys = True\ncolor_theme = \"old\"\n",
            )
            .unwrap();

            let fcitx_dir = targets.fcitx5_classicui_conf.parent().unwrap();
            fs::create_dir_all(fcitx_dir).unwrap();
            fs::write(
                &targets.fcitx5_classicui_conf,
                "Vertical Candidate List=False\nTheme=default\n",
            )
            .unwrap();

            let first_paths = write_cross_app_themes(&theme, &targets, 1.25).expect("first write");
            assert_eq!(first_paths.len(), 31, "expected 31 managed files");
            let first_bytes: Vec<(PathBuf, Vec<u8>)> = first_paths
                .iter()
                .map(|p| (p.clone(), fs::read(p).expect("read first run")))
                .collect();

            let second_paths =
                write_cross_app_themes(&theme, &targets, 1.25).expect("second write");
            assert_eq!(first_paths, second_paths);
            for (path, before) in &first_bytes {
                let after = fs::read(path).expect("read second run");
                assert_eq!(
                    before,
                    &after,
                    "non-idempotent write detected on {} in {:?} mode",
                    path.display(),
                    mode
                );
            }
        }

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn all_18_presets_cross_app_writers_emit_valid_syntax_without_nan_or_injection() {
        for preset in all_presets() {
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let mut theme = preset.resolve(mode, EyeCareMode::Comfort, false);

                // Verify all 18 presets x Dark/Light render cleanly with zero NaN/Inf.
                let outputs = [
                    ("niri", render_niri_kdl(&theme)),
                    ("alacritty", render_alacritty_toml(&theme)),
                    ("kdeglobals", render_kdeglobals(&theme)),
                    ("qt6ct_scheme", render_qt6ct_color_scheme(&theme)),
                    (
                        "qt6ct_conf",
                        render_qt6ct_conf(&theme, Path::new("/tmp/selandia-nyx.conf")),
                    ),
                    ("btop", render_btop_theme(&theme)),
                    ("cava", render_cava_theme(&theme)),
                    ("mpv_conf", render_mpv_conf(&theme)),
                    ("mpv_osc", render_mpv_osc_conf(&theme)),
                    ("fish", render_fish_theme(&theme)),
                    ("nvim", render_nvim_palette_lua(&theme)),
                    ("yazi", render_yazi_theme_toml(&theme)),
                ];
                for (name, text) in &outputs {
                    let has_float_artifact = text
                        .split(|c: char| !c.is_ascii_alphanumeric())
                        .any(|tok| matches!(tok, "NaN" | "inf" | "Inf" | "Infinity"));
                    assert!(
                        !has_float_artifact,
                        "floating point artifact found in {name} for {} {:?}",
                        preset.id, mode
                    );
                }
                assert!(
                    outputs[0].1.contains("insert-hint {") && outputs[0].1.contains("angle=135"),
                    "missing theme-synced insert-hint in Niri KDL for {} {:?}",
                    preset.id,
                    mode
                );
                assert_eq!(
                    render_niri_kdl(&theme),
                    outputs[0].1,
                    "render_niri_kdl must be byte-identical idempotent for {} {:?}",
                    preset.id,
                    mode
                );

                // Alacritty TOML: balanced quotes on non-comment lines & required sections.
                let alacritty = &outputs[1].1;
                for sec in [
                    "[general]",
                    "[window]",
                    "[font]",
                    "[colors.primary]",
                    "[colors.normal]",
                    "[colors.bright]",
                ] {
                    assert!(alacritty.contains(sec), "missing {sec} in Alacritty TOML");
                }
                for line in alacritty.lines() {
                    let trimmed = line.trim();
                    if trimmed.is_empty() || trimmed.starts_with('#') {
                        continue;
                    }
                    let unescaped = trimmed.replace("\\\"", "");
                    assert_eq!(
                        unescaped.matches('"').count() % 2,
                        0,
                        "unbalanced quotes in Alacritty TOML line `{line}`"
                    );
                }

                // Fish syntax: valid `set --global` & 6-hex token sanity.
                let fish = &outputs[9].1;
                assert!(fish.contains("status is-interactive; or exit 0"));
                assert!(
                    fish.lines()
                        .any(|l| l.starts_with("set --global fish_color_selection "))
                );

                // Fcitx5 bundle: theme.conf + 7 well-formed SVGs.
                let fcitx = render_fcitx5_theme(&theme, 1.25).expect("fcitx5 bundle");
                assert_eq!(fcitx.files.len(), 8);
                for (fname, content) in &fcitx.files {
                    if fname.ends_with(".svg") {
                        assert!(content.starts_with("<svg ") && content.ends_with("</svg>"));
                    }
                }

                // Adversarial injection check on font families, preset_id & metadata labels.
                theme.preset_id = "bad\"\\\n[Injected]\nos.execute('evil')\r\t\0".into();
                theme.mono_family = "Hack \"Nyx\"\\Mono\n=evil".into();
                theme.cjk_fallback_family = "Noto \"CJK\"\r\n,Font=1".into();
                theme.label_en = "Bad\n[Injected]=True".into();
                theme.label_zh = "恶意\r\n[段]=1".into();

                let adv_toml = render_alacritty_toml(&theme);
                assert!(adv_toml.contains(r#"family = "Hack \"Nyx\"\\Mono\n=evil""#));
                let adv_kde = render_kdeglobals(&theme);
                assert!(!adv_kde.contains("\n[Injected]"));
                let adv_qt6ct =
                    render_qt6ct_conf(&theme, Path::new("/tmp/selandia \"bad\"\n.conf"));
                assert!(adv_qt6ct.contains(r#"fixed="Hack \"Nyx\"\\Mono\n=evil,"#));
                assert!(adv_qt6ct.contains(r#"color_scheme_path="/tmp/selandia \"bad\"\n.conf""#));
                let adv_mpv = render_mpv_conf(&theme);
                assert!(adv_mpv.contains(r#"osd-font="Noto \"CJK\"\r\n,Font=1""#));
                let adv_fcitx = render_fcitx5_theme(&theme, 1.25).expect("adv fcitx");
                assert!(!adv_fcitx.files["theme.conf"].contains("\n[Injected]"));
                assert!(!adv_fcitx.files["theme.conf"].contains("\n[段]"));
                let adv_nvim = render_nvim_palette_lua(&theme);
                assert!(!adv_nvim.contains("\nos.execute("));
                assert!(
                    adv_nvim.contains(
                        r#"preset_id = "bad\"\\\n[Injected]\nos.execute('evil')\r\t\000","#
                    )
                );
                let adv_yazi = render_yazi_theme_toml(&theme);
                assert!(!adv_yazi.contains("\n[Injected]"));
                assert!(!adv_yazi.contains("\n[icon]"));
            }
        }
    }

    #[test]
    fn multi_archetype_25_file_roundtrip_scales_validates_and_preserves_custom_blocks() {
        let sandbox = std::env::temp_dir().join(format!(
            "selandia-writers-archetypes-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let has_niri = Command::new("niri")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        let has_fish = Command::new("fish")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());

        let archetypes = [
            ("nyx_architectural", 0.90_f32, 0.88_f32),
            ("glacier_tactile", 1.20_f32, 1.00_f32),
            ("obsidian_hud", 1.15_f32, 0.92_f32),
        ];

        for (preset_id, font_scale, opacity) in archetypes {
            let preset = crate::presets::find_preset(preset_id).expect("preset");
            for mode in [ColorMode::Dark, ColorMode::Light] {
                let case_root = sandbox.join(format!("{preset_id}-{}", mode.as_str()));
                let targets =
                    ThemeTargetPaths::under_roots(case_root.join("config"), case_root.join("data"));

                // Pre-seed user blocks in mpv.conf & alacritty.toml.
                fs::create_dir_all(targets.mpv_conf.parent().unwrap()).unwrap();
                fs::write(&targets.mpv_conf, "hwdec=vaapi\nvolume=75\n").unwrap();
                fs::create_dir_all(targets.alacritty_toml.parent().unwrap()).unwrap();
                fs::write(&targets.alacritty_toml, "[user_seed]\nkeep = false\n").unwrap();

                let theme = preset.resolve_with_overrides(
                    mode,
                    EyeCareMode::Comfort,
                    false,
                    Some(opacity),
                    Some(font_scale),
                );
                let first = write_cross_app_themes(&theme, &targets, 1.25).expect("first write");
                assert_eq!(first.len(), 31);
                let first_bytes: Vec<Vec<u8>> = first
                    .iter()
                    .map(|p| fs::read(p).expect("read first"))
                    .collect();

                let second = write_cross_app_themes(&theme, &targets, 1.25).expect("second write");
                assert_eq!(first, second);
                for (path, before) in second.iter().zip(first_bytes.iter()) {
                    assert!(path.is_file(), "missing {}", path.display());
                    let after = fs::read(path).expect("read second");
                    assert_eq!(before, &after, "non-idempotent write at {}", path.display());
                    let parent = path.parent().unwrap();
                    let leftovers = fs::read_dir(parent)
                        .unwrap()
                        .filter_map(Result::ok)
                        .any(|e| e.file_name().to_string_lossy().contains(".tmp-"));
                    assert!(!leftovers, "leftover .tmp file in {}", parent.display());
                }

                let mpv_after = fs::read_to_string(&targets.mpv_conf).unwrap();
                assert!(mpv_after.contains("hwdec=vaapi\nvolume=75"));
                assert!(mpv_after.contains(MANAGED_BEGIN));

                let alac_after = fs::read_to_string(&targets.alacritty_toml).unwrap();
                assert!(alac_after.contains(&format!("opacity = {opacity:.2}")));
                assert!(!alac_after.contains("[user_seed]"));

                if has_niri {
                    let niri_chk = Command::new("niri")
                        .args(["validate", "-c"])
                        .arg(&targets.niri_theme_kdl)
                        .output()
                        .expect("run niri validate");
                    assert!(
                        niri_chk.status.success(),
                        "niri validate failed for {preset_id} {:?}: {}",
                        mode,
                        String::from_utf8_lossy(&niri_chk.stderr)
                    );
                }

                if has_fish {
                    let fish_chk = Command::new("fish")
                        .args(["--no-execute"])
                        .arg(&targets.fish_theme)
                        .output()
                        .expect("run fish --no-execute");
                    assert!(
                        fish_chk.status.success(),
                        "fish --no-execute failed for {preset_id} {:?}: {}",
                        mode,
                        String::from_utf8_lossy(&fish_chk.stderr)
                    );
                }
            }
        }

        let _ = fs::remove_dir_all(&sandbox);
    }

    #[test]
    fn custom_icon_theme_and_corner_profile_survive_cross_app_writes() {
        let theme = default_preset()
            .resolve_with_overrides(ColorMode::Dark, EyeCareMode::Comfort, false, Some(0.91), Some(1.1))
            .with_corner_profile(crate::CornerProfile::SoftTactile)
            .with_icon_theme(Some("Tela-dark".to_string()));

        let portal = resolve_gnome_portal_settings(&theme);
        assert_eq!(portal.icon_theme, "Tela-dark");
        assert!(render_kdeglobals(&theme).contains("Theme=Tela-dark"));
        assert!(
            render_qt6ct_conf(&theme, Path::new("/tmp/selandia-nyx.conf"))
                .contains("icon_theme=Tela-dark")
        );
        assert!(
            sync_gtk_settings_ini(None, &theme, GtkVersion::Gtk4)
                .contains("gtk-icon-theme-name=Tela-dark")
        );
    }

    #[test]
    fn optical_frost_ring_and_dynamic_pair_write_all_31_files_without_static_fallback() {
        let req = crate::color_field::DynamicThemeRequest {
            seed: Rgb::hex("#ff2a85"),
            variant: crate::color_field::DynamicVariant::AnimePop,
            mode: ColorMode::Dark,
            eye_care: EyeCareMode::Standard,
            corner_profile: crate::CornerProfile::SoftTactile,
            reduced_motion: false,
            opacity_override: None,
            font_scale: Some(1.0),
            optical_frost_ring: true,
        };
        let (dark_theme, light_theme) = crate::color_field::resolve_dynamic_theme_pair(&req);
        let dark_kdl = render_niri_kdl(&dark_theme);
        let light_kdl = render_niri_kdl(&light_theme);
        assert!(dark_kdl.contains(r##"active-color "#ffffff94""##));
        assert!(light_kdl.contains(r##"active-color "#101e247a""##));
        let focus_block = dark_kdl
            .split("focus-ring {")
            .nth(1)
            .and_then(|s| s.split('}').next())
            .unwrap();
        assert!(!focus_block.contains("active-gradient"));

        let sandbox =
            std::env::temp_dir().join(format!("selandia-dynamic-pair-{}", std::process::id()));
        let _ = fs::remove_dir_all(&sandbox);
        let targets = ThemeTargetPaths::under_roots(sandbox.join("cfg"), sandbox.join("data"));
        let written = write_cross_app_themes_pair(&dark_theme, &light_theme, true, &targets, 1.25)
            .expect("dynamic pair write succeeds");
        assert_eq!(written.len(), 31);

        let dark_gtk4 = fs::read_to_string(&targets.gtk4_dark_theme_css).unwrap();
        let light_gtk4 = fs::read_to_string(&targets.gtk4_light_theme_css).unwrap();
        assert!(dark_gtk4.contains(&dark_theme.roles.accent.to_hex()));
        assert!(light_gtk4.contains(&light_theme.roles.accent.to_hex()));
        assert!(!light_gtk4.contains("nyx_architectural"));

        if Command::new("niri").arg("--version").output().is_ok() {
            let chk = Command::new("niri")
                .args(["validate", "-c"])
                .arg(&targets.niri_theme_kdl)
                .output()
                .expect("run niri validate");
            assert!(
                chk.status.success(),
                "niri validate failed for optical frost ring KDL: {}",
                String::from_utf8_lossy(&chk.stderr)
            );
        }

        let _ = fs::remove_dir_all(&sandbox);
    }
}
