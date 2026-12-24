//! Shared architectural design system, strict single-language i18n copy validator,
//! 19 WCAG AAA (`>= 7.0:1`) contrast-verified presets, GTK 4.12 static flattened CSS generator,
//! and atomic 11-application cross-ecosystem theme writers (`theme.kdl`, `alacritty.toml`,
//! `gtk-3.0/4.0`, `fcitx5`, `kdeglobals`/`qt6ct`, `btop`, `cava`, `mpv`, `fish`,
//! `nvim/lua/niridesk_palette.lua`, `yazi/theme.toml`).

pub mod apca;
pub mod color_field;
pub mod contrast;
pub mod css_flatten;
pub mod day_night_schedule;
pub mod gtk_css;
pub mod i18n;
pub mod presets;
pub mod stage_uniforms;
pub mod telemetry_policy;
pub mod theme_pack;
pub mod tokens;
pub mod writers;

#[cfg(test)]
mod lib_tests;

pub use apca::{APCA_BODY_MIN_LC, APCA_STRONG_BODY_LC, APCA_SUBTLE_MIN_LC, apca_abs_lc, apca_lc};
pub use color_field::{
    COLOR_CACHE_SCHEMA_VERSION, ColorFieldDamper, ColorFieldDampingConfig, ColorFieldFrame,
    ContrastShieldReport, ContrastTierMetric, DampedColorOutput, DynamicThemeRequest,
    DynamicVariant, MAX_CANDIDATE_SEEDS, MAX_CHROMA_SCALE, MAX_HUE_NUDGE_DEG, MIN_CHROMA_SCALE,
    MIN_HUE_NUDGE_DEG, MIN_SEED_HUE_SEPARATION_DEG, SAMPLE_HEIGHT, SAMPLE_WIDTH,
    bhattacharyya_distance, compute_contrast_shield, default_color_cache_dir,
    extract_color_field_from_rgba, extract_or_load_cached_color_field, format_dynamic_preset_id,
    hue_distance_deg, lerp_hue_shortest_deg, nudge_and_scale_seed, parse_dynamic_preset_id,
    resolve_dynamic_theme, resolve_dynamic_theme_pair, sha256_bytes, sha256_file,
    solve_dynamic_theme_tuned,
};
pub use day_night_schedule::{
    DayNightSchedule, DayNightScheduleError, PolarState, ScheduleEvaluation, SolarWindow,
    compute_solar_window, current_local_minute_and_doy, default_schedule_path, evaluate_schedule,
    format_hhmm, load_day_night_schedule, save_day_night_schedule, utc_minute_and_doy_from_unix,
    validate_schedule,
};
pub use theme_pack::{
    MAX_THEME_PACK_BYTES, THEME_PACK_SCHEMA_VERSION, ThemePack, ThemePackError,
    decode_theme_pack_json, default_theme_packs_dir, encode_theme_pack_json, export_theme_pack,
    import_theme_pack, resolve_theme_pack, snapshot_before_apply, theme_pack_slug,
    validate_theme_pack,
};

pub use contrast::{
    AnsiPalette, ColorParseError, Rgb, WCAG_AA_NORMAL, WCAG_AAA_NORMAL, WCAG_UI_COMPONENT,
};
pub use css_flatten::{
    CssFlattenError, FORBIDDEN_GTK416_CSS_TOKENS, find_gtk416_css_tokens, flatten_gtk4_css,
    flatten_niridesk_css, format_css_color, mix_oklab_premul, parse_css_color,
};
pub use gtk_css::{
    GtkVersion, generate_adaptive_gtk4_user_css, generate_app_gtk_css,
    generate_clean_gtk3_user_css, generate_named_gtk3_theme_css, generate_named_gtk4_theme_css,
    generate_shell_gtk4_css, niridesk_css_tokens,
};
pub use i18n::{
    CopyViolation, IntoUiLocale, UiLocale, contains_cjk, is_cjk_char, tr, tr_const, tr_str,
    validate_single_language_copy,
};
pub use presets::{PRESETS, all_presets, default_preset, find_preset};
pub use stage_uniforms::{StageUiResidencePolicy, ThemeUniformBlock, UiGtkRendererPreference};
pub use tokens::{
    ColorMode, CornerGeometry, CornerProfile, DesignPreset, ElevationTokens, EyeCareMode,
    MAX_FONT_SCALE, MAX_OPACITY_OVERRIDE, MIN_FONT_SCALE, MIN_OPACITY_OVERRIDE, RawPalette,
    ResolvedTheme, SemanticRoles, TypographyPairing, resolve_opacity_override, spacing,
};
pub use writers::{
    DesignWriteError, Fcitx5ThemeBundle, GnomePortalSettings, ThemeTargetPaths,
    map_accent_to_gnome_portal_name, render_alacritty_toml, render_btop_theme, render_cava_theme,
    render_fcitx5_theme, render_fish_theme, render_kdeglobals, render_mpv_conf,
    render_mpv_osc_conf, render_niri_kdl, render_niri_kdl_with_rail_style, render_nvim_palette_lua,
    render_qt6ct_color_scheme, render_qt6ct_conf, render_yazi_theme_toml,
    resolve_gnome_portal_settings, signal_nvim_theme_reload, sync_gnome_desktop_portal_settings,
    sync_gtk_settings_ini, sync_kdeglobals, sync_qt6ct_conf, write_cross_app_themes,
    write_cross_app_themes_pair,
};
