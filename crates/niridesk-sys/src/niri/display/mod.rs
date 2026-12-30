//! Safe output control for Studio. Keep protocol translation, live changes and
//! persistence together so preview, cancellation and undo use the same rules.
//! No GTK objects and no privileged operations belong here.

mod document;
mod fallback;
mod files;
mod guard;
mod live;
mod model;
mod patch;
mod plan;
mod recovery;
pub(super) mod reload;
mod session;
mod transform;

pub use model::{
    DisplayContext, DisplayEdit, DisplayError, DisplayTarget, PreviewOutcome, PreviewRequest,
    RefreshPolicy,
};
pub use transform::OutputTransform;

pub use session::display_context;

pub use guard::{CONFIRM_TIME, GUARD_ARG, preview_display, run_preview_helper};

#[cfg(test)]
mod tests;
