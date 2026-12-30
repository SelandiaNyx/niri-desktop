//! Full candidate validation in a private scratch tree. Only copies from the
//! already captured include graph are staged. Child stderr may embed private
//! configuration lines, so validation reports only a typed error category.

use super::manager::{TOTAL, invalid};
use crate::{
    cmd_env::{SessionEnvScope, sanitized_std_command},
    niri::includes::Tree,
    polkit::run_command_output_bounded_sync,
    system_ops::create_unique_stage_dir,
};
use std::{
    collections::BTreeMap,
    io::{self, ErrorKind},
    path::Path,
    time::{Duration, Instant},
};

pub(super) type Proposed<'a> = BTreeMap<&'a Path, Option<&'a str>>;

pub(super) fn validate(tree: &Tree, proposed: &Proposed<'_>, start: Instant) -> io::Result<()> {
    let mut stage = create_unique_stage_dir("niridesk-backup-review")?;
    let mut remaining = TOTAL;
    // The policy freezes every include and every unreviewed byte in a
    // mixed file. Optional slots may be absent, never arbitrary additions.
    for (path, image) in tree.members() {
        let bytes = match proposed.get(path.as_path()) {
            Some(replacement) => replacement.map(str::as_bytes),
            None => image.as_ref().map(|old| old.data.as_slice()),
        };
        let Some(data) = bytes else {
            continue;
        };
        remaining = remaining.checked_sub(data.len()).ok_or_else(invalid)?;
        stage.create_input(path, data)?;
    }
    stage.seal()?;
    let timeout = Duration::from_secs(25)
        .checked_sub(start.elapsed())
        .ok_or(ErrorKind::TimedOut)?
        .min(Duration::from_secs(5));
    let mut cmd = sanitized_std_command("niri", SessionEnvScope::Minimal)?;
    let root = stage.bind(&mut cmd)?;
    cmd.args(["validate", "-c"]).arg(root.join("config.kdl"));
    let output = run_command_output_bounded_sync(cmd, timeout, 1024 * 1024, "niri validate")
        .map_err(|_| invalid())?;
    if !output.status.success() {
        return Err(invalid());
    }
    stage.verify()
}
