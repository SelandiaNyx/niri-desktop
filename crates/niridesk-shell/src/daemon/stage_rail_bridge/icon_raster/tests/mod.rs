//! Deterministic pure-Rust security, hashing, resize, and bounded-decoding tests for
//! `stage_rail_bridge::icon_raster`.
//!
//! - `raster_and_svg`: path/symlink guards, SVG/raster size caps, icon theme lookup, bilinear resize.
//! - `cache_and_bounds`: SNI tray validation/clamping, UI icon spec hashing, app/slot resolvers.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

mod cache_and_bounds;
mod raster_and_svg;

pub(super) struct TempDir(PathBuf);

impl TempDir {
    pub(super) fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "niridesk-icon-raster-{tag}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create unique temp dir");
        Self(path)
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn minimal_solid_svg(color: &str) -> Vec<u8> {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\" viewBox=\"0 0 16 16\">\
         <rect width=\"16\" height=\"16\" fill=\"{color}\"/></svg>"
    )
    .into_bytes()
}
