//! Linux process detail inspection, pidfd control and priority authorization.
//! Diagnostics tolerate partial procfs metadata. Mutations require a current,
//! complete and unprotected identity. Privileged code lives in niridesk-process.

mod arguments;
mod control;
mod observation;
mod priority;
mod proc_inspect;

pub(crate) use control::helper_path;

pub use arguments::{ArgumentPreview, inspect_argument_preview};

pub use control::{
    PriorityError, set_process_nice, set_target_priority, suspend_or_resume_process,
    verify_user_controllable_pid,
};
pub use niridesk_process::{PriorityReview, ProcessTarget, TargetError, UserSignal};
pub use priority::{PriorityStep, begin_priority, authorize_priority};
pub use observation::{ProcessInspection, ProcessObservation};
pub use proc_inspect::{
    ProcStatusFields, ProcessDetailInfo, inspect_process_arguments, inspect_process_detail, parse_proc_cgroup_path,
    parse_proc_stat_nice, parse_proc_status_fields,
};
pub(crate) use proc_inspect::{
    is_bidi_format_char, sanitize_display_text, sanitize_multiline_text,
};

#[cfg(test)]
mod tests;
