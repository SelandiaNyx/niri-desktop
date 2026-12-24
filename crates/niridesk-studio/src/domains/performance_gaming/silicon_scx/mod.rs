//! Domain 6 Submodule — Live `sched_ext` (`scx`) Kernel Scheduler Switcher, CPU Silicon
//! Governor / EPP / Turbo Boost Controls, and GPU PCIe / ReBAR / Vulkan / VA-API Depth Strip.
//!
//! Decomposed into cohesive leaf submodules:
//! - `formatters`: Sysfs scaling driver probe, localized labels, PCIe Gen / ReBAR formatters.
//! - `scx_card_widgets`: Card `"perf-scx-silicon"` widget tree and `sched_ext` Polkit switcher.
//! - `snapshot_sync`: Live snapshot updater (governor/EPP pill rebuilds, Turbo switch, async probe).
//! - `gpu_depth_strip`: Embedded GPU PCIe / ReBAR / Vulkan / VA-API depth strip.
//! - `tests`: Single-language copy and PCIe/ReBAR helper unit tests.
//!
//! - **Explicitly does NOT touch**: Never invokes blocking probes on the UI thread, never runs
//!   Polkit commands in `read_only_mode`, and never hardcodes CPU/GPU topologies (Rule 1).

mod formatters;
mod gpu_depth_strip;
mod scx_card_widgets;
mod snapshot_sync;
#[cfg(test)]
mod tests;

pub use formatters::{
    effective_epp_for_ui, format_pcie_link_summary, format_rebar_badge, localized_epp_label,
    localized_governor_label, localized_governor_label_for, pcie_speed_to_gen, scx_pill_label,
};
pub use gpu_depth_strip::build_gpu_depth_strip;
pub use scx_card_widgets::build_scx_silicon_card;
