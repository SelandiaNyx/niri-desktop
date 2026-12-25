//! Desktop and session crate-root re-exports for `niridesk-sys`.
//!
//! Responsibilities:
//! - Re-exports Niri IPC/KDL, D-Bus desktop services, SNI tray, wallpaper engine/stage clients,
//!   screenshot/OCR/recorder capture, AI assistant, launcher/Omni-Ray, desktop appearance,
//!   terminal configuration, window rules, named workspaces, OOBE, rail layout, and lunar calendar
//!   APIs at the crate root via `pub use exports_desktop::*;`.
//!
//! Non-responsibilities & boundaries:
//! - Does not declare modules (all `pub mod` declarations live in `lib.rs`).
//! - Does not alter visibility, add wrappers, or execute runtime logic.
//! - Must stay in exact parity with the underlying module public APIs; no name collisions with
//!   `exports_core` or `exports_system`.

pub use crate::ai::{
    AiCancelHandle, AiChatMessage, AiConnectionSettings, AiError, AiProfile, AiProviderPreset,
    AiSessionManager, AiStreamEvent, AiWorkspaceConfig, LegacyAiConversation, ParsedStreamChunk,
    built_in_ai_profiles, load_and_migrate_ai_workspace, parse_sse_or_ndjson_line,
    redact_ai_secrets, stream_chat_completion, validate_and_classify_endpoint,
};
pub use crate::apps_and_store::{
    AppsStoreError, ColorSwatchInfo, DesktopAppEntry, GpuLaunchMode, OmniEvalResult,
    ScoredDesktopApp, UserDesktopState, eval_omni_expression, launch_desktop_app,
    launch_desktop_app_with_affinity, launch_desktop_app_with_profile,
    load_and_migrate_legacy_state, load_user_desktop_state, rank_desktop_apps, scan_desktop_apps,
};
pub use crate::capture::{
    CaptureError, OcrOutcome, PickedColorSwatch, RecordCodec, RecordFps, RecordTarget,
    RegionScreenshotOutcome, ScreenRecorderConfig, ScreenRecorderController, ScreenRecorderStatus,
    ScreenRecordingResult, ScreenshotTarget, NiriDeskCaptureDimensions, NiriDeskCaptureGeometry,
    NiriDeskCaptureJson, build_native_recorder_args, build_niridesk_capture_edit_args,
    build_niridesk_capture_ocr_args, build_niridesk_capture_region_args, capture_region_ocr,
    capture_region_screenshot, default_color_swatches_json_path, default_recordings_dir,
    default_screenshots_dir, is_niridesk_capture_available, list_installed_tesseract_langs,
    list_picked_color_swatches, load_swatches_json, open_image_in_satty, open_in_satty,
    parse_niridesk_capture_json, parse_tesseract_list_langs, pick_screen_color_and_store,
    record_picked_color_swatch, resolve_ocr_language_spec, resolve_niridesk_capture_binary,
    run_png_bytes_ocr, run_screen_ocr, trigger_niri_screenshot,
};
pub use crate::dbus_services::{
    BluetoothAdapterInfo, BluetoothDeviceInfo, BluetoothSnapshot, BluezClient, DbusServiceError,
    InhibitGuard, LogindManager, MprisController, MprisPlaybackStatus, MprisTrackInfo,
    NetworkManagerClient, NetworkStatus, POLKIT_AGENT_OBJECT_PATH, PerfOrchestrator,
    PerfPolicyConfig, PerfTransitionOutcome, PolkitAgentEvent, PolkitAgentRegistration,
    PolkitAuthPrompt, PolkitHelperOutcome, PowerProfilesClient, WifiAccessPoint, WifiSecurity,
    authenticate_polkit_cookie, is_excluded_mpris_bus_name, matches_gaming_window,
};
pub use crate::desktop_appearance::{
    CursorThemeInfo, DesktopAppearanceApplyOutcome, DesktopAppearanceSnapshot, FontCatalogSnapshot,
    GtkAppearanceSettings, IconThemeInfo, apply_cursor_theme_and_size, apply_icon_theme,
    apply_mono_font, apply_ui_font, default_gtk_settings_paths, default_icon_search_dirs,
    discover_icon_and_cursor_themes, format_gtk_font_name, parse_fc_list_fonts,
    parse_gtk_settings_ini, patch_gtk_settings_ini, patch_input_kdl_cursor,
    probe_desktop_appearance_snapshot, probe_font_catalog, read_gtk_settings_ini_at,
    scan_icon_and_cursor_themes_in, split_gtk_font_name, validate_cursor_size,
    validate_font_family_name, validate_font_size_pt, validate_theme_id, visible_icon_themes,
    write_gtk_settings_ini_at,
};
pub use crate::lunar_calendar::{LunarDate, gregorian_to_lunar, solar_term_for_date};
pub use crate::niri::{
    ConfigSnapshotMeta, DisplayOutputConfig, EdidFallbackReason, LayoutSwitchTarget, NiriAction,
    NiriCast, NiriCastKind, NiriCastTarget, NiriClient, NiriError, NiriEvent, NiriKeyboardLayouts,
    NiriKeybind, NiriLayerSurface, NiriLiveState, NiriLogicalOutput, NiriOutput, NiriOutputAction,
    NiriOutputMode, NiriOverviewState, NiriSnapshotManager, NiriTimestamp, NiriWindow,
    NiriWindowLayout, NiriWorkspace, OutputIdentityMode, OutputSelectorResolution,
    WorkspaceColumnPips, WorkspaceReference, atomic_write_kdl_validated, default_niri_config_path,
    is_placeholder_edid_serial, parse_niri_event, parse_niri_keybinds,
    render_display_settings_kdl, resolve_niri_socket, search_keybinds, validate_niri_config,
};
pub use crate::os_convergence::oobe::{
    EXISTING_USER_MARKERS, OOBE_SCHEMA_VERSION, OOBE_STATE_FILENAME, OobeEligibility, OobeState,
    detect_oobe_eligibility, detect_oobe_eligibility_in, load_oobe_state, mark_oobe_completed,
    mark_oobe_completed_in, mark_oobe_skipped, mark_oobe_skipped_in, oobe_state_path,
    save_oobe_state, should_auto_present_oobe,
};
pub use crate::os_convergence::rail_layout::{
    DeclarativeProbeKind, DeclarativeStatusCapsule, EvaluatedRailCapsule, FormattedRailClock,
    MAX_CAPSULE_INTERVAL_SECS, MAX_CAPSULE_PROBE_BYTES, MAX_DECLARATIVE_CAPSULES,
    MIN_CAPSULE_INTERVAL_SECS, RailClockFormat, RailControlSlot, RailLayoutConfig,
    default_rail_layout_path, evaluate_declarative_capsule, evaluate_declarative_capsule_in,
    evaluate_enabled_capsules, format_rail_clock, is_valid_capsule_id, is_valid_systemd_unit,
    is_valid_thermal_zone_query, restore_rail_layout_baseline,
};
pub use crate::sni_tray::{
    DBUSMENU_INTERFACE, DBUSMENU_LAYOUT_PROPERTIES, DbusMenuClient,
    SNI_DEFAULT_ITEM_OBJECT_PATH, SNI_ITEM_FDO_INTERFACE, SNI_ITEM_KDE_INTERFACE,
    SNI_WATCHER_FDO_BUS_NAME, SNI_WATCHER_KDE_BUS_NAME, SNI_WATCHER_OBJECT_PATH, SniError,
    SniIconPixmap, SniItemCategory, SniItemClient, SniItemSnapshot, SniItemStatus,
    SniScrollOrientation, SniServiceAddress, SniToolTip, SniWatcherEvent,
    StatusNotifierWatcherHandle, TrayMenuNode, TrayMenuToggleType,
    argb32_be_to_cairo_bgra8_premultiplied, argb32_be_to_rgba8_straight,
    parse_dbusmenu_layout_owned, parse_dbusmenu_layout_variant, parse_dbusmenu_structure,
    parse_sni_service_registration, select_best_sni_pixmap, split_registered_sni_id,
    strip_dbusmenu_mnemonic,
};
pub use crate::terminal_config::{
    ALACRITTY_OVERRIDES_IMPORT_STR, ALACRITTY_OVERRIDES_REL, ALACRITTY_THEME_IMPORT_STR,
    FOOT_OVERRIDES_REL, GHOSTTY_OVERRIDES_REL, InstalledTerminalInfo, KITTY_OVERRIDES_REL,
    TerminalApplyOutcome, TerminalCursorBlink, TerminalCursorShape, TerminalDecorations,
    TerminalKind, TerminalStudioPrefs, TerminalStudioState, apply_terminal_studio_prefs,
    apply_terminal_studio_prefs_in, launch_test_terminal, load_terminal_studio_prefs,
    load_terminal_studio_prefs_in, patch_alacritty_toml_imports, patch_foot_ini_include,
    patch_ghostty_config_include, patch_kitty_conf_include, probe_terminal_studio_state,
    probe_terminal_studio_state_in, render_alacritty_overrides_toml, render_foot_overrides_ini,
    render_ghostty_overrides_conf, render_kitty_overrides_conf, reset_terminal_overrides,
    reset_terminal_overrides_in, set_default_terminal_emulator, set_default_terminal_emulator_in,
};
pub use crate::wallpaper_engine::{
    AspectCategory, MAX_STAGE_TRAY_ICON_PX, PlaylistInterval, PlaylistOrder, PlaylistTrigger,
    STEAM_WORKSHOP_WALLPAPER_ENGINE_APP_ID, ScenePropertyDef, ScenePropertyKind,
    ScenePropertyOption, StageClient, StageDisplayPrefs, StageEvent, StageRailAction, StageRailApp,
    StageRailState, StageRailTrayItem, StageRailWorkspace, StageRequest, StageResponse, StageRole,
    StageSubscriber, StageWallpaperFitMode, WallpaperAudioConfig, WallpaperBackendController,
    WallpaperBackendsInstalled, WallpaperDisplayPrefs, WallpaperEnginePrefs, WallpaperError,
    WallpaperFitMode, WallpaperItem, WallpaperKind, WallpaperLibraryFilter,
    WallpaperLibrarySnapshot, WallpaperOutputOverride, WallpaperPauseState,
    WallpaperPlaylistConfig, WallpaperPlaylistEntry, WallpaperRatingFilter, WallpaperRenderAction,
    WallpaperResolution, WallpaperSelectionEntry, WallpaperSource, WallpaperStateFile,
    WallpaperToolchain, WallpaperdClient, WallpaperdEvent, WallpaperdFitMode, WallpaperdLayer,
    WallpaperdLoadRequest, WallpaperdSetFitModeRequest, WallpaperdSubscriber,
    compute_output_occlusion, compute_wallpaper_draw_rect, decode_rgba_base64,
    deduplicate_local_wallpapers_dir, default_local_wallpapers_dir, default_stage_socket_path,
    describe_standalone_media_file, discover_steam_libraries, encode_rgba_base64,
    filter_wallpaper_items, find_local_wallpaper_duplicates, import_file_to_local_wallpapers_dir,
    is_stage_supported_image, is_wallpaper_sink_input, parse_scene_properties,
    parse_vdf_library_paths, parse_workshop_project_dir, resolve_effective_fit_mode,
    resolve_suite_binary, scan_wallpaper_library, scan_wallpaper_roots_isolated,
    should_auto_mute_wallpaper,
};
pub use crate::window_rules::{
    CUSTOM_WINDOW_RULES_BEGIN_MARKER, CUSTOM_WINDOW_RULES_END_MARKER,
    CUSTOM_WINDOW_RULES_FILE_HEADER, CUSTOM_WINDOW_RULES_REL_PATH, CustomWindowRule,
    MAX_WINDOW_RULE_COLUMN_PROPORTION, MAX_WINDOW_RULE_OPACITY,
    MIN_WINDOW_RULE_COLUMN_PROPORTION, MIN_WINDOW_RULE_OPACITY, TestNotificationDeliveryMethod,
    TestNotificationOutcome, build_notify_send_args, clear_notification_history_from,
    escape_kdl_string, load_custom_window_rules, load_recent_notification_history,
    load_recent_notification_history_from, parse_custom_window_rules_from_kdl,
    render_custom_window_rules_block, save_custom_window_rules_validated,
    send_test_desktop_notification, upsert_custom_window_rules_in_kdl,
    validate_custom_window_rule, validate_window_rule_regex,
};
pub use crate::workspaces_config::{
    MAX_NAMED_WORKSPACES, MAX_WORKSPACE_NAME_CHARS, NAMED_WORKSPACES_BEGIN_MARKER,
    NAMED_WORKSPACES_END_MARKER, NAMED_WORKSPACES_FILE_HEADER, NAMED_WORKSPACES_REL_PATH,
    NamedWorkspaceSpec, load_named_workspaces, parse_named_workspaces_from_kdl,
    render_named_workspaces_block, save_named_workspaces_validated,
    upsert_named_workspaces_in_kdl, validate_named_workspaces, validate_workspaces_kdl_text,
};
