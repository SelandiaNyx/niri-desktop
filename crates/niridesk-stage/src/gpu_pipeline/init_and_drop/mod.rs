//! Lifecycle, shader compilation, wallpaper texture upload, telemetry accessors, and `Drop`
//! teardown for [`StageGpuPipeline`](super::StageGpuPipeline).
//!
//! # Submodules
//! - [`programs`]: shader program compilation/linking, `ThemeUniformBlock` binding, and uniform lookup.
//! - [`init`]: `StageGpuPipeline::new` / `new_for_role` core handle allocation and partial-init cleanup.
//! - [`wallpaper_state`]: wallpaper upload/reload, display prefs, PBO polling, and telemetry accessors.
//! - [`teardown`]: pyramid FBO release helper and ordered `Drop` GL resource teardown.
//!
//! # Safety & Invariants
//! - All constructors and `Drop` require the owning GLES 3.0+ context to be current on the thread.

mod init;
mod programs;
mod teardown;
mod wallpaper_state;

#[cfg(test)]
mod tests;
