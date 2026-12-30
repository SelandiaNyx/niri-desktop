//! Signal wiring and off-thread task orchestration for Domain 4 card `"capture-center"`.
//!
//! - **What this module owns**: Thin facade coordinating cohesive sub-modules:
//!   - `config_sync`: Reviewed `screen-recorder.json` load/save/undo and option-control bindings.
//!   - `probe`: Off-thread binary availability and authoritative daemon `recording_active` probe.
//!   - `screenshots`: Off-thread output-folder launch and region/window/screen screenshot actions.
//!   - `recorder`: Single-owner `niridesk-shell` recording toggle with local offline fallback.
//!   - `sanitize`: Whitespace-first bounded Bidi/control sanitization and localized copy helpers.
//! - **Does NOT own**: Widget construction (`ui_layout.rs`).
//! - **Lifecycle safety**: All async completion callbacks downgrade captured GTK widget handles
//!   (including `SegmentedControl::downgrade`) via `glib::WeakRef` to eliminate strong cycles,
//!   and keep blocking filesystem I/O off the GTK main thread via `spawn_blocking`.

mod config_sync;
mod probe;
mod recorder;
mod sanitize;
mod screenshots;
mod session;
mod targets;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use niridesk_ipc::UiLocale;

use super::ui_layout::CaptureRecordWidgets;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

#[cfg(test)]
pub(super) use sanitize::format_open_folder_error_toast;

/// Wire all signal handlers and initial off-thread probes for `"capture-center"`.
pub(super) fn wire_capture_record_widgets(
    w: &CaptureRecordWidgets,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    native_capture_available: bool,
    loc: UiLocale,
) {
    let controls = recorder::Controls::new(w, runtime.read_only_mode || runtime.gallery, loc);
    let targets = targets::Picker::wire(w, runtime, coord, controls.clone(), loc);
    config_sync::wire_config_load_and_options(w, runtime, coord, targets, controls.clone(), loc);
    probe::wire_availability_probe(
        w,
        runtime,
        coord,
        native_capture_available,
        controls.clone(),
        loc,
    );

    let last_capture_dir: Rc<RefCell<PathBuf>> = Rc::new(RefCell::new(PathBuf::new()));
    screenshots::wire_open_folder_and_screenshots(w, runtime, coord, &last_capture_dir, loc);
    recorder::wire_recording_toggle(w, runtime, coord, last_capture_dir, controls, loc);
}
