//! Domain 6 Submodule — Windows-Style Grouped Process Tree Renderer & Batch Group Controls.
//!
//! Organizes [`actions`], [`formatters`], [`tree_render`], [`group_row`], and [`group_popover`].
//! Does NOT own the outer `"perf-processes"` card/toolbar (`task_manager/`) or `/proc` polling
//! (`niridesk-sys`). Dynamic names carry `"nd-user-content"`. Searches use no launch arguments.

mod actions;
mod formatters;
mod group_popover;
mod group_row;
mod tree_render;

#[cfg(test)]
mod tests;

pub(super) use self::tree_render::populate_grouped_process_tree;
