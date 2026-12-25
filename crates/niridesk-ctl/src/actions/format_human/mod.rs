//! Strictly single-language (`zh_CN` / `en_US`) human-readable formatting for `niridesk-ctl`
//! daemon responses, status readouts, streamed events, and Chaos Monkey suite reports.
//!
//! - **Owns**: Thin facade re-exporting formatting helpers split across:
//!   - `labels`: Surface/preset localization, ack message mapping, and `ErrorCode` names.
//!   - `status`: `perf-status`, `cast status`, and `record status` summary formatters.
//!   - `response`: `DaemonResponse` human formatting and stdout/stderr JSON/human printer.
//!   - `events`: Streamed `DaemonEvent` and `MonkeySuiteReport` formatters.
//! - **Does NOT own**: IPC transport (`dispatch.rs`), app launching (`launcher.rs`), or color picking.
//! - **Copy invariant**: Guards against mixed-language leakage (`zh_CN` validates via
//!   `niridesk_design::validate_single_language_copy`; `en_US` rejects residual CJK).
//! - **Dependency boundary**: Zero GTK and zero `niridesk-sys` dependencies.

mod events;
mod labels;
mod response;
mod status;

#[cfg(test)]
mod tests;

pub use events::format_event_human;
pub(super) use events::format_monkey_report_human;
pub use response::format_response_human;
pub(super) use response::print_response;
pub use status::{
    format_cast_status_human, format_perf_status_human, format_record_status_human,
};
