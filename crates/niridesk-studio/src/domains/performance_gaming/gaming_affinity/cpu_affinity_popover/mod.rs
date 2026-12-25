//! Categorized CPU core affinity popover (`P-Cores`, `E-Cores`, `SMT` / `Hyper-Threading`,
//! and `Waydroid` LXC cpuset display) plus topology/binding badge formatters.
//!
//! Decomposed into cohesive submodules under `gaming_affinity/cpu_affinity_popover/`:
//! - `sanitize`: Bidi/control-char display sanitization, dynamic online CPU filtering, and
//!   overflow-safe grid coordinate helpers.
//! - `formatters`: pure single-language topology, binding, frequency, and core-group badges.
//! - `core_groups`: weak-ref popover selection state (`glib::WeakRef`), quick presets flow,
//!   and categorized P/E/HT core grid cards (zero strong GTK reference cycles).
//! - `popover`: top-level `build_cpu_affinity_popover` assembler and Waydroid note loader.
//!
//! Public surface stays identical to the original single-file module:
//! - [`format_cpu_topology_badge`]
//! - [`format_cpu_binding_button_label`]
//! - [`build_cpu_affinity_popover`]

mod core_groups;
mod formatters;
mod popover;
mod sanitize;

#[cfg(test)]
mod tests;

pub(crate) use formatters::{format_cpu_binding_button_label, format_cpu_topology_badge};
pub(super) use popover::build_cpu_affinity_popover;
