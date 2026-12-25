//! Frozen Spatial Glass v2 list/row, radio dot, segmented control, progressive disclosure,
//! tile grid, form grid, and pill button primitives.
//!
//! Responsibilities:
//! - Thin facade organizing reusable Studio UI primitives into cohesive submodules:
//!   - `list_rows`: borderless `.nd-list` containers, `.nd-row` rows, radio dots, group labels.
//!   - `segmented`: 1-of-N `SegmentedControl`, `WeakSegmentedControl`, and `build_segmented`.
//!   - `disclosure`: `GtkRevealer`-backed progressive disclosure keeping ancestor chains intact.
//!   - `grids_controls`: responsive tile grids, 2-column form grids, pill buttons, field helpers.
//!
//! Does NOT own domain-specific state, navigation routing, or system I/O.
//! Safety/lifecycle invariants:
//! - Callback closures inside `build_disclosure` capture `glib::WeakRef` handles only.
//! - `WeakSegmentedControl` stores `glib::WeakRef` handles to prevent strong widget cycles.

mod disclosure;
mod grids_controls;
mod list_rows;
mod segmented;

#[cfg(test)]
mod tests;

pub use disclosure::{build_disclosure, is_disclosure_expanded, set_disclosure_expanded};
pub use grids_controls::{
    append_tile_to_grid, build_form_grid, build_tile_grid, clear_box_children, labeled_field,
    make_pill_button, set_pill_active,
};
pub use list_rows::{ListRow, build_group_label, build_list, build_list_row, build_radio_dot};
pub use segmented::{SegmentedControl, WeakSegmentedControl, build_segmented};
