//! Safe Linux `/proc` process deep inspection, priority (`nice` / `pkexec renice`),
//! and `SIGSTOP`/`SIGCONT` suspend/resume governance for NiriDesk Studio.
//!
//! Designed for universal `x86_64` Arch Linux derivatives: zero shell interpolation,
//! strict UID & protected-PID guards (`pid <= 1`, self-PID never suspended/killed),
//! unprivileged `setpriority` fast-path when allowed by Linux, and Polkit `pkexec renice`
//! fallback with a 30s timeout when elevating priority.
//!
//! Submodules:
//! - [`proc_inspect`]: `/proc/<pid>` readers and pure parsers (`status`, `stat`, `cgroup`, `cmdline`).
//! - [`control`]: UID/PID safety guards, `nice`/`pkexec renice`, and `SIGSTOP`/`SIGCONT` control.

mod control;
mod proc_inspect;

pub use control::{
    build_pkexec_renice_args, set_process_nice, suspend_or_resume_process,
    verify_user_controllable_pid,
};
pub use proc_inspect::{
    ProcStatusFields, ProcessDetailInfo, inspect_process_detail, parse_proc_cgroup_path,
    parse_proc_stat_nice, parse_proc_status_fields,
};
pub(crate) use proc_inspect::{
    is_bidi_format_char, sanitize_display_text, sanitize_multiline_text,
};

#[cfg(test)]
mod tests;
