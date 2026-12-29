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

use std::env;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let p = env::temp_dir().join(format!("niridesk-{tag}-{}-{nanos}", std::process::id()));
    // Never adopt or delete a pre-existing path, even for a throwaway archive.
    fs::DirBuilder::new().mode(0o700).create(&p).unwrap();
    p
}
