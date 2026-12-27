//! Pure-Rust vector annotation engine, pixel-level privacy redaction (Pixelate Mosaic & Separable
//! Box Blur), hit-testing/selection, PangoCairo text shaping, and full Undo/Redo stack rendered
//! onto Cairo `ImageSurface`.
//!
//! - **Submodule layout**:
//!   - `model.rs` — Geometry (`Point`, `Rgba`), swatches, tools, shapes & `AnnotationItem`.
//!   - `document.rs` — `AnnotationDocument` undo/redo stack, selection & callout numbering.
//!   - `redaction.rs` — Irreversible pixel mosaic & 3-pass separable box blur kernels.
//!   - `render.rs` — Cairo vector painting & safe `libpangocairo-1.0` FFI wrappers.
//!   - `tests.rs` — Undo/redo & checkerboard redaction unit tests.
//! - **Explicitly does NOT own**: GTK4 windowing, layer shell lifecycle, or Wayland screencopy
//!   (`overlay/`, `output.rs`).

mod document;
mod model;
mod pango_guard;
mod redaction;
mod render;

pub use document::AnnotationDocument;
pub use model::{
    ANNOTATION_SWATCH_LABELS_ZH, ANNOTATION_SWATCHES, AnnotationItem, AnnotationShape, Point,
    RedactionMode, Rgba, STROKE_WIDTH_PRESETS, ToolKind, localized_swatch_label,
};
pub use redaction::{apply_blur_region, apply_pixelate_region};
pub(crate) use render::{create_pango_layout_styled, show_pango_layout};
pub use render::{
    build_redacted_base_surface, paint_annotation_shape, paint_selection_highlight,
    render_annotated_surface, rounded_rect_path,
};

#[cfg(test)]
mod tests;
