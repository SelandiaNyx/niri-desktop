//! Card `"kernel-modules"`: isolated drop-in policies (`99-niridesk-studio.conf` and
//! `99-niridesk-blacklist.conf`), Polkit executors, search/sort controls, and `/proc/modules`
//! async prober.
//!
//! Decomposed into cohesive submodules under `kernel_modules/modules_card/`:
//! - `polkit_exec`: autoload & blacklist Polkit transaction executors with weak status-label refs.
//! - `view_build`: card UI, search/sort controls, and weak-ref-broken button/entry/probe cycles.

mod polkit_exec;
mod view_build;

pub(in crate::domains::configs_audit) use view_build::build_kernel_modules_card;
