//! Modular XDG `.desktop` application indexer, bilingual fuzzy/frecency ranker,
//! multi-vendor GPU/CPU-pinned detached launcher, Omni-Ray expression/unit/color evaluator,
//! and read-only `$XDG_STATE_HOME` legacy state loader/migrator for `niridesk-sys`.
//!
//! Decomposed into cohesive, fault-isolated submodules under `crates/niridesk-sys/src/apps_and_store/`:
//! - `desktop_scanner/`: XDG + Flatpak `.desktop` directory discovery, symlink-loop-safe bounded
//!   file scanning (`256 KiB`, `O_NONBLOCK` + fd metadata), Freedesktop INI parsing (`TryExec`,
//!   `OnlyShowIn`, `NotShowIn`, `zh_CN`/`zh` localization, Bidi sanitization), and `Exec=` field-code
//!   tokenization.
//! - `frecency_rank`: Bilingual (`zh_CN` + `en_US`) subsequence/word-boundary fuzzy matcher
//!   combined with SQLite time-decayed `AppFrecency` scoring.
//! - `launch_spec`: Dynamic multi-vendor DRM GPU offload env resolver (`NVIDIA` PRIME vs
//!   Mesa `DRI_PRIME`/`MESA_VK_DEVICE_SELECT`), `AppLaunchProfile` wrapper composition
//!   (`gamemoderun`/`mangohud`/Wayland/validated custom env), terminal emulator wrapping,
//!   `systemd-run --user --scope --slice=app.slice` builder, and `setsid()` + `sched_setaffinity()`
//!   detached process spawner.
//! - `omniray_colors`: CSS color literal/function parser (`#RGB`/`#RRGGBB`/`#RRGGBBAA`, `rgb()`,
//!   `rgba()`, `hsl()`, `hsla()`) and pure-Rust sRGB <-> HSL / OKLab -> OKLCH perceptual converter.
//! - `omniray_dev`: Pure-Rust offline developer/sysadmin utilities (`chmod`, IPv4 CIDR, Base64,
//!   RFC 3986 URL encode/decode, SHA-256, and CSPRNG UUID v4).
//! - `omniray_emoji`: Compact `&'static` `.rodata` bilingual (`zh_CN` + `en_US`) emoji, arrow,
//!   math/UI glyph, and kaomoji picker table.
//! - `omniray_eval`: Omni-Ray calculator entry point, base (`hex`/`bin`/`oct`/`dec`), zero-network
//!   timestamp/world-clock, and physical unit/temperature/frame-rate conversions, plus depth-guarded
//!   recursive-descent `MathParser`.
//! - `omniray_snippets`: Fault-isolated `$XDG_CONFIG_HOME/niridesk/snippets.json` store with
//!   `0o600` atomic writes, dynamic `{{date}}`/`{{time}}`/`{{datetime}}`/`{{clipboard}}` expansion,
//!   and inline `;+ key = text` / `;- key` command parsing.
//! - `state_store`: Read-only `$XDG_STATE_HOME/niridesk/*.json` state hydration and
//!   idempotent one-shot SQLite `notification_history.json` migrator.
//!
//! Explicitly does NOT own SQLite WAL persistence (`db.rs`) or `/proc`/DRM hardware discovery
//! (`hardware.rs`, `system_ops`). This `mod.rs` owns ONLY `AppsStoreError`, shared executable-lookup
//! helpers, and 100% backward-compatible `pub use` exports so callers require zero import edits.

pub mod desktop_scanner;
pub mod frecency_rank;
pub mod instances;
mod launch;
pub mod launch_spec;
pub use launch::{LaunchAdjustment,LaunchError,LaunchReport,launch_current_desktop_app};
pub mod omniray_colors;
pub mod omniray_dev;
pub mod omniray_emoji;
pub mod omniray_eval;
pub mod omniray_snippets;
pub mod state_store;

#[cfg(test)]
mod tests;

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use thiserror::Error;

use crate::db::StoreError;

pub(crate) use desktop_scanner::current_launcher;
pub use desktop_scanner::{
    DesktopAppEntry, parse_desktop_entry_str, parse_xdg_exec_argv, scan_desktop_apps,
    scan_desktop_apps_in, xdg_application_dirs,
};
pub use frecency_rank::{ScoredDesktopApp, rank_desktop_apps};
pub use launch_spec::{
    GpuLaunchMode, launch_desktop_app, launch_desktop_app_with_affinity,
    launch_desktop_app_with_profile,
};
pub use omniray_colors::ColorSwatchInfo;
pub use omniray_emoji::{EMOJI_TABLE, EmojiCategory, EmojiEntry, search_emojis};
pub use omniray_eval::{OmniEvalResult, eval_omni_expression};
pub use omniray_snippets::{
    SnippetCommand, SnippetEntry, default_snippets, edit_snippet_in, expand_snippet_now, expand_snippet_template,
    is_valid_snippet_key, load_snippets, load_snippets_from, local_tz_offset_secs,
    parse_snippet_command, remove_snippet_in, save_snippets_to, search_snippets,
    snippets_config_path, upsert_snippet_in,
};
pub use state_store::{
    MigratedAppearanceState, MigratedLanguageState, MigratedNightLightState,
    MigratedPerformanceState, MigratedPowerState, MigratedWallpaperState, UserDesktopState,
    WallpaperAudioPrefs, WallpaperPlaylist, WallpaperPlaylistItem, WallpaperSelection,
    load_and_migrate_legacy_state, load_user_desktop_state, load_user_desktop_state_from,
};

#[derive(Debug, Error)]
pub enum AppsStoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("store error: {0}")]
    Store(#[from] StoreError),

    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("invalid desktop Exec command for {0}")]
    InvalidExec(String),
}

/// Check whether `candidate` is a regular file with at least one POSIX execute bit set.
pub(crate) fn is_executable_regular_file(candidate: &Path) -> bool {
    fs::metadata(candidate)
        .is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
}

/// Search a colon-separated `PATH` string for an executable regular file named `bin`.
///
/// Rejects empty, `.`, `..`, NUL-containing, or slash-containing binary names, and skips empty
/// or non-absolute `PATH` segments to prevent accidental resolution relative to the current
/// working directory.
pub(crate) fn executable_in_path(bin: &str, search_path: Option<&str>) -> bool {
    if bin.is_empty()
        || bin == "."
        || bin == ".."
        || bin.contains('/')
        || bin.contains('\0')
    {
        return false;
    }
    let Some(path_var) = search_path else {
        return false;
    };
    env::split_paths(path_var)
        .filter(|dir| !dir.as_os_str().is_empty() && dir.is_absolute())
        .any(|dir| is_executable_regular_file(&dir.join(bin)))
}
