//! Embedded SVG fallback assets, disk-first asset resolution, and process-lifetime byte caches
//! for `niridesk-shell` and `niridesk-stage`.
//!
//! ## What This File Owns
//! - Embedded fallback SVG byte slices (`include_bytes!`) for:
//!   - Brand `01 | 39` vector lockups (horizontal 40×20 dark/light + vertical stacked 28×28
//!     dark/light) rendered purely via stroke/fill paths with ZERO host font dependencies.
//!   - Pure-fill symbolic AI Assistant robot icon (`niridesk-ai-assistant-symbolic.svg`, 16×16).
//!   - Pure-fill symbolic Quick Control Deck dual-slider icon (`niridesk-deck-symbolic.svg`, 16×16).
//!   - Pure-fill symbolic Instrument Strip hardware telemetry icons (`niridesk-telem-cpu-symbolic.svg`,
//!     `niridesk-telem-gpu-symbolic.svg`, `niridesk-telem-mem-symbolic.svg`, 16×16).
//! - Disk-first lookup ([`resolve_bundled_asset_path`]) honoring user-customized overrides under
//!   `$XDG_CONFIG_HOME/niri/assets/` (or trusted `$HOME/.config/niri/assets/`), falling back
//!   unconditionally to the embedded bytes on any minimal Arch Linux installation.
//!
//! ## What This File Does NOT Own
//! - SVG rasterization, Cairo/librsvg FFI, or `gdk4::MemoryTexture` construction.

use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

pub(super) const BRAND_HORIZ_DARK_SVG: &[u8] =
    include_bytes!("../../../../../../niri/assets/miku/miku-01-mark.svg");
pub(super) const BRAND_HORIZ_LIGHT_SVG: &[u8] =
    include_bytes!("../../../../../../niri/assets/miku/miku-01-mark-light.svg");
pub(super) const BRAND_VERT_DARK_SVG: &[u8] =
    include_bytes!("../../../../../../niri/assets/miku/miku-01-mark-vertical.svg");
pub(super) const BRAND_VERT_LIGHT_SVG: &[u8] =
    include_bytes!("../../../../../../niri/assets/miku/miku-01-mark-vertical-light.svg");
pub(super) const AI_ROBOT_SYMBOLIC_SVG: &[u8] =
    include_bytes!("../../../../../../niri/assets/icons/niridesk-ai-assistant-symbolic.svg");
pub(super) const DECK_SLIDERS_SYMBOLIC_SVG: &[u8] =
    include_bytes!("../../../../../../niri/assets/icons/niridesk-deck-symbolic.svg");
pub(super) const TELEM_CPU_SYMBOLIC_SVG: &[u8] =
    include_bytes!("../../../../../../niri/assets/icons/niridesk-telem-cpu-symbolic.svg");
pub(super) const TELEM_GPU_SYMBOLIC_SVG: &[u8] =
    include_bytes!("../../../../../../niri/assets/icons/niridesk-telem-gpu-symbolic.svg");
pub(super) const TELEM_MEM_SYMBOLIC_SVG: &[u8] =
    include_bytes!("../../../../../../niri/assets/icons/niridesk-telem-mem-symbolic.svg");

/// Maximum allowed byte size when reading a disk-override SVG asset (`512 KiB`).
const MAX_SVG_OVERRIDE_BYTES: usize = 512 * 1024;

/// Hardware telemetry domain glyph variants for the Instrument Strip (`CPU` / `GPU` / `MEM`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TelemGlyph {
    Cpu = 0,
    Gpu = 1,
    Mem = 2,
}

/// Resolve a bundled asset relative to `$XDG_CONFIG_HOME/niri/assets/` (or trusted
/// `$HOME/.config/niri/assets/`). Never searches `env::current_dir()` and rejects absolute or
/// traversal path components so untrusted CWDs cannot hijack bundled icons.
pub(super) fn resolve_bundled_asset_path(rel_under_assets: &str) -> Option<PathBuf> {
    let rel = Path::new(rel_under_assets);
    if rel.as_os_str().is_empty()
        || !rel.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return None;
    }
    let cfg = niridesk_sys::fs_safe::resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config").ok()?;
    let candidate = cfg.join("niri/assets").join(rel);
    candidate.is_file().then_some(candidate)
}

fn load_override_or_embedded(rel: &str, embedded: &[u8]) -> Vec<u8> {
    if let Some(path) = resolve_bundled_asset_path(rel)
        && let Ok(bytes) =
            niridesk_sys::fs_safe::read_bytes_bounded_strict(&path, MAX_SVG_OVERRIDE_BYTES, false)
        && !bytes.is_empty()
    {
        return bytes;
    }
    embedded.to_vec()
}

/// Select the appropriate `01 | 39` brand SVG bytes (disk override if present, else embedded)
/// matching horizontal vs vertical rail geometry and dark vs light color polarity.
///
/// Bytes are cached once per process via `OnceLock` so theme/edge hot-swaps incur zero disk I/O.
pub(crate) fn load_brand_svg_bytes(vertical: bool, dark: bool) -> &'static [u8] {
    static HORIZ_DARK: OnceLock<Vec<u8>> = OnceLock::new();
    static HORIZ_LIGHT: OnceLock<Vec<u8>> = OnceLock::new();
    static VERT_DARK: OnceLock<Vec<u8>> = OnceLock::new();
    static VERT_LIGHT: OnceLock<Vec<u8>> = OnceLock::new();

    let (slot, rel, embedded): (&OnceLock<Vec<u8>>, &str, &[u8]) = match (vertical, dark) {
        (false, true) => (&HORIZ_DARK, "miku/miku-01-mark.svg", BRAND_HORIZ_DARK_SVG),
        (false, false) => (
            &HORIZ_LIGHT,
            "miku/miku-01-mark-light.svg",
            BRAND_HORIZ_LIGHT_SVG,
        ),
        (true, true) => (
            &VERT_DARK,
            "miku/miku-01-mark-vertical.svg",
            BRAND_VERT_DARK_SVG,
        ),
        (true, false) => (
            &VERT_LIGHT,
            "miku/miku-01-mark-vertical-light.svg",
            BRAND_VERT_LIGHT_SVG,
        ),
    };
    slot.get_or_init(|| load_override_or_embedded(rel, embedded))
}

/// Load the bundled pure-fill symbolic AI robot SVG (disk override if present, else embedded).
pub(crate) fn load_ai_robot_svg_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| {
        load_override_or_embedded(
            "icons/niridesk-ai-assistant-symbolic.svg",
            AI_ROBOT_SYMBOLIC_SVG,
        )
    })
}

/// Load the bundled pure-fill symbolic Quick Deck dual-slider SVG (disk override if present, else embedded).
pub(crate) fn load_deck_sliders_svg_bytes() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| {
        load_override_or_embedded("icons/niridesk-deck-symbolic.svg", DECK_SLIDERS_SYMBOLIC_SVG)
    })
}

/// Load a bundled pure-fill symbolic telemetry glyph SVG (disk override if present, else embedded).
pub(crate) fn load_telem_svg_bytes(glyph: TelemGlyph) -> &'static [u8] {
    static CPU_BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    static GPU_BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    static MEM_BYTES: OnceLock<Vec<u8>> = OnceLock::new();

    let (slot, rel, embedded): (&OnceLock<Vec<u8>>, &str, &[u8]) = match glyph {
        TelemGlyph::Cpu => (
            &CPU_BYTES,
            "icons/niridesk-telem-cpu-symbolic.svg",
            TELEM_CPU_SYMBOLIC_SVG,
        ),
        TelemGlyph::Gpu => (
            &GPU_BYTES,
            "icons/niridesk-telem-gpu-symbolic.svg",
            TELEM_GPU_SYMBOLIC_SVG,
        ),
        TelemGlyph::Mem => (
            &MEM_BYTES,
            "icons/niridesk-telem-mem-symbolic.svg",
            TELEM_MEM_SYMBOLIC_SVG,
        ),
    };
    slot.get_or_init(|| load_override_or_embedded(rel, embedded))
}
