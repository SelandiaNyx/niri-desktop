//! Categorized CPU core affinity editor (`P-Cores`, `E-Cores`, `SMT` / `Hyper-Threading`,
//! and `Waydroid` LXC cpuset display) plus topology/binding badge formatters.
//!
//! Decomposed into cohesive submodules under `gaming_affinity/cpu_editor/`:
//! - `sanitize`: Bidi/control-char display sanitization, dynamic online CPU filtering, and
//!   overflow-safe grid coordinate helpers.
//! - `formatters`: pure single-language topology, binding, frequency, and core-group badges.
//! - `core_groups`: weak-ref editor selection state (`glib::WeakRef`), quick presets flow,
//!   and categorized P/E/HT core grid cards (zero strong GTK reference cycles).
//! - `editor`: launch preference editor and shared logical CPU selector.
//! - `waydroid`: authorized runtime controls for a live payload or Android package.
//!
//! Public surface stays identical to the original single-file module:
//! - [`format_cpu_topology_badge`]
//! - [`format_cpu_binding_button_label`]
//! - [`build_cpu_editor`]

mod core_groups;
mod editor;
mod formatters;
mod sanitize;
pub(in crate::domains) mod waydroid;

#[cfg(test)]
mod tests;

pub(in crate::domains) use editor::build_cpu_editor;
pub(crate) use formatters::{format_cpu_binding_button_label, format_cpu_topology_badge};
