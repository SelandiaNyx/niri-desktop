//! Domain 4 Submodule (Sub-tab 3 `"capture"`) — Native `niridesk-capture` Region/Window/Screen
//! Screenshots & Hardware-Accelerated Video Recording (`"capture-center"`).
//!
//! - **What this module owns**: Thin facade coordinating [`ui_layout`] (widget tree) and
//!   [`wiring`] (off-thread probing, folder resolution, screenshots, and recorder toggling), plus
//!   [`format_capture_engine_badge`] and [`resolve_existing_folder_target`].
//! - **Does NOT own**: Audio mixing/profiles (`devices_profiles/`, `mixer_guard/`), screencast
//!   privacy (`screencast_control.rs`), or offline OCR & 24-color swatch history (`ocr_colors/`).
//! - **Fault-isolation boundaries**: Disables recording/capture triggers cleanly when
//!   `niridesk-capture`/`ffmpeg` is absent or `runtime.read_only_mode` is active; never blocks the
//!   GTK main thread (including folder-existence checks via `spawn_blocking`).

mod ui_layout;
mod wiring;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::{BadgeKind, DomainCoordinator};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Minimum width of each recorder option column before the grid reflows to a single column.
const REC_OPTION_COLUMN_MIN_WIDTH: i32 = 320;

pub(super) fn build_capture_record_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let native_capture_available = initial.wallpaper_library.backends.niridesk_capture;
    let widgets = ui_layout::build_capture_record_widgets(
        runtime,
        coord,
        native_capture_available,
        loc,
    );
    wiring::wire_capture_record_widgets(&widgets, runtime, coord, native_capture_available, loc);
    widgets.card
}

/// Resolve an existing directory for "Open Folder": prefer `path`, then walk its non-root
/// ancestor directories for the nearest existing directory, then `home` (only if it is an
/// existing directory), and finally `"/"`. Always execute off the GTK main thread.
pub(super) fn resolve_existing_folder_target(path: &Path, home: Option<&Path>) -> PathBuf {
    if path.is_dir() {
        return path.to_path_buf();
    }
    for ancestor in path.ancestors().skip(1) {
        if ancestor == Path::new("/") || ancestor.as_os_str().is_empty() {
            break;
        }
        if ancestor.is_dir() {
            return ancestor.to_path_buf();
        }
    }
    home.filter(|dir| dir.is_dir())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub(super) fn format_capture_engine_badge(
    native_available: bool,
    locale: UiLocale,
) -> (BadgeKind, &'static str, &'static str) {
    if native_available {
        (
            BadgeKind::Ok,
            tr(locale, "niridesk-capture 就绪", "niridesk-capture Ready"),
            tr(
                locale,
                "原生 niridesk-capture 引擎负责区域截图、即时标注与离线 OCR 识字。",
                "Native niridesk-capture engine powers region screenshots, inline annotation, and offline OCR.",
            ),
        )
    } else {
        (
            BadgeKind::Neutral,
            tr(locale, "合成器截图模式", "Compositor Capture Mode"),
            tr(
                locale,
                "当前使用 Niri 合成器原生截图与系统兼容后端。",
                "Using native Niri compositor screenshots and system fallback tools.",
            ),
        )
    }
}
