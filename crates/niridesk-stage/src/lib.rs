//! Zero-GTK single-EGL/GLES 3.2 optical stage daemon for NiriDesk (Phase 2).
//!
//! # Architecture & Locked Constraints
//! 1. **Single EGL/GLES 3.2 backend** (zero `tiny-skia` dual backend).
//! 2. **Resident GTK UI satellite default, Vulkan-first** (`BalancedResident` + `VulkanFirst`;
//!    Eco on-demand mode is strictly manual opt-in).
//! 3. **Mandatory `adaptive_fade`** via [`physics::AdaptiveRefractionController`] feeding
//!    `ThemeUniformBlock::from_resolved_theme` (strict zero bleed when `window_adjacent == true`).
//! 4. **Mandatory `eglSwapInterval(0)` + `wl_surface::frame` pacing + explicit `main_device`
//!    render-node verification** (never `eglSwapInterval(1)`).
//!
//! # Module Map
//! - [`cli`]: CLI parsing (`--self-test`, `--smoke-nested`, daemon defaults).
//! - [`physics`]: Exact closed-form analytical springs and `AdaptiveRefractionController`.
//! - [`layout`]: Single tight-edge layout, `exclusive_zone` invariant, squircle scanline blur masks.
//! - [`shaders`]: Pure GLSL ES 3.20 shader strings and CPU reference SDF/smooth-union math.
//! - [`ffi`]: Zero-`bindgen` C FFI (`libEGL`, `libGLESv2`, `libwayland-egl`) + lazy `dlopen` loaders.
//! - [`egl_device`]: Explicit `main_device` EGL selection, DRM FD hygiene, `GbmDeviceProbe`.
//! - [`gpu_pipeline`]: Single-context Dual-Kawase blur pyramid, async PBO color-field, rail renderer.
//! - [`ipc_server`]: Pure non-blocking Unix-domain NDJSON IPC server polled inside `libc::poll()`.
//! - [`wayland_host`]: Pure `wayland-client` event loop, `--smoke-nested` harness, and daemon mode.
//! - [`rail`]: 5-island spatial rail layout, telemetry cells, and GL overlay pass.
//! - [`sanitize`]: Shared canonical 17-char Unicode Bidi / invisible format predicate.
//! - [`self_test`]: Headless-safe 10-check architectural invariant verifier.

pub mod cli;
pub mod egl_device;
pub mod ffi;
pub mod gpu_pipeline;
pub mod ipc_server;
pub mod layout;
pub mod output_manager;
pub mod overlay_layout;
pub mod physics;
pub mod rail;
pub(crate) mod sanitize;
pub mod self_test;
pub mod shaders;
pub mod wayland_host;

pub use cli::{
    STAGE_HELP, SmokeNestedOptions, StageDaemonOptions, StageEdge, StageRunMode, parse_stage_cli,
};
pub use egl_device::{
    GbmDeviceProbe, StageEglContext, StageWindowSurface, probe_gbm_platform_availability,
};
pub use gpu_pipeline::{PipelineTelemetry, StageGpuPipeline};
pub use ipc_server::StageIpcServer;
pub use layout::{
    IntRect, PointerHitResult, StagePillSpec, StageSurfaceGeometry, compute_rail_layout,
};
pub use output_manager::{OutputDescriptor, OutputManager, OutputReconcilePlan};
pub use overlay_layout::{TooltipPlacement, build_osd_scene, build_tooltip_scene};
pub use physics::{AdaptiveRefractionController, AnalyticalSpring, SpringParams};
pub use self_test::{SelfTestCheck, StageSelfTestReport, run_self_test};
pub use wayland_host::{StageSmokeReport, run_daemon, run_smoke_nested};
