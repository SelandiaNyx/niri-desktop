//! Unit tests for `niridesk-ctl doctor` covering PII redaction, leak auditing, `.tar.gz`
//! bundle integrity, D3cold-safe sysfs topology, CLI parsing, and single-language copy purity.
//!
//! - **Owns**: Module wiring and shared imports/fixtures re-exported to sibling test modules
//!   (`bundle_and_archive`, `probes_and_format`, `hardening_tests`).
//! - **Does NOT own**: Live host mutations or network calls.
//! - **Safety boundary**: All temporary files and directories are cleaned up at test exit.

use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use super::*;

use bundle_and_archive::{sample_ctx, sample_report, temp_dir};

mod bundle_and_archive;
mod hardening_tests;
mod support;
mod probes_and_format;
