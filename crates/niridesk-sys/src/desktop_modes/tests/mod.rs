//! Unit tests for `desktop_modes` profiles, Undo snapshots, diff planner, state sync, and RGB runner.
//!
//! - **Owns**: Module facade and shared `sample_shell` helper for `presets_and_state` and
//!   `rollback_and_edges` test submodules.
//! - **Does NOT own**: Live `niridesk-shell` IPC or hardware HID access.

use niridesk_ipc::{PerfMode, RailStyle, ShellStateSnapshot};

mod presets_and_state;
mod rollback_and_edges;

pub(super) fn sample_shell() -> ShellStateSnapshot {
    ShellStateSnapshot {
        dnd_enabled: false,
        idle_inhibited: false,
        rail_visible: true,
        rail_style: RailStyle::FloatingIslands,
        rail_show_telemetry: true,
        perf_mode: PerfMode::Balanced,
        perf_auto: true,
        ..ShellStateSnapshot::default()
    }
}
