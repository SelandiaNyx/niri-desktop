//! Unit tests for `niridesk_sys::arch_mirrors_bundle`.
//!
//! - **Submodule layout**:
//!   - `mirrors_and_probe`: Mirror URL safety,
//!     user session env drop-in isolation (`0o600`), bidi/SSRF/port guards, and symlink archive rejection.
//!   - `bundle_and_tar`: Portable `.tar.gz` export/preview/import round-trips, anti-Tar-Slip matrix,
//!     duplicate manifest entry rejection, gzip-bomb limit, FIFO/length/env guards, and symlink dir skip.
//!   - `bundle_guards` / `mirror_and_env`: Extended pure-Rust edge-case test suites.

mod bundle_and_tar;
mod bundle_guards;
mod bundle_paths;
mod bundle_review;
mod mirror_and_env;
mod mirrors_and_probe;
