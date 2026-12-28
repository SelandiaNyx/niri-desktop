//! Offline-only discovery of locally installed foreign packages. The public selection
//! can be narrowed by row, never extended with arbitrary names or replaced by a new
//! inventory between the consent dialog and an optional AUR lookup.

use super::{InstalledForeignPkg, PACMAN_CMD_TIMEOUT, parse_pacman_qm_output};
use crate::cmd_env::{SessionEnvScope, sanitized_tokio_command};
use crate::polkit::run_command_output_bounded_async;
use crate::system_ops::SystemOpsError;

const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug)]
pub struct ForeignInventory(Vec<InstalledForeignPkg>);

/// Only an explicit selection can cross the online API boundary. Neither this type
/// nor ForeignInventory can be deserialized or constructed from arbitrary public data.
#[derive(Debug)]
pub struct ForeignSelection(pub(super) Vec<InstalledForeignPkg>);

impl ForeignInventory {
    pub fn packages(&self) -> &[InstalledForeignPkg] {
        &self.0
    }

    pub fn select(mut self, mask: &[bool]) -> Option<ForeignSelection> {
        if mask.len() != self.0.len() || !mask.contains(&true) {
            return None;
        }
        let mut mask = mask.iter();
        self.0.retain(|_| mask.next() == Some(&true));
        Some(ForeignSelection(self.0))
    }
}

fn parse(
    status: Option<i32>,
    bytes: &[u8],
    diagnostic: &[u8],
) -> Result<ForeignInventory, SystemOpsError> {
    let invalid =
        || SystemOpsError::CommandFailed("could not verify the local foreign package list".into());
    // pacman -Qm exits 1 with no records for a clean system. A failed command
    // with a diagnostic is not positive evidence of zero installed packages.
    if status == Some(1) && bytes.is_empty() && diagnostic.is_empty() {
        return Ok(ForeignInventory(Vec::new()));
    }
    if status != Some(0) || bytes.len() >= MAX_BYTES || !bytes.ends_with(b"\n") {
        return Err(invalid());
    }
    let records = std::str::from_utf8(bytes).map_err(|_| invalid())?;
    let mut output = parse_pacman_qm_output(records);
    if output.len() != records.lines().count()
        || records.lines().zip(&output).any(|(line, pkg)| {
            !line
                .split_ascii_whitespace()
                .eq([pkg.name.as_str(), pkg.version.as_str()])
        })
    {
        return Err(invalid());
    }
    output.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    if output.windows(2).any(|p| p[0].name == p[1].name) {
        return Err(invalid());
    }
    Ok(ForeignInventory(output))
}

pub async fn probe_foreign_inventory() -> Result<ForeignInventory, SystemOpsError> {
    let mut cmd = sanitized_tokio_command("pacman", SessionEnvScope::Minimal)
        .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?;
    cmd.args(["-Qm", "--"]);
    let output = run_command_output_bounded_async(cmd, PACMAN_CMD_TIMEOUT, MAX_BYTES, "pacman -Qm")
        .await
        .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?;
    parse(output.status.code(), &output.stdout, &output.stderr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_names_are_a_strict_subset_of_a_fixed_local_snapshot() {
        let original = || parse(Some(0), b"private-tool 1-1\nbrowser-bin 3-1\n", b"").unwrap();
        for mask in [&[][..], &[true], &[false, false], &[true, true, true]] {
            assert!(original().select(mask).is_none());
        }
        let selection = original().select(&[true, false]).unwrap();
        assert_eq!(selection.0.len(), 1);
        assert_eq!(selection.0[0].name, "browser-bin");
        assert_eq!(selection.0[0].version, "3-1");
    }

    #[test]
    fn missing_diagnostics_and_incomplete_data_are_distinct() {
        assert!(parse(Some(1), b"", b"").unwrap().packages().is_empty());
        assert!(parse(Some(1), b"", b"broken database").is_err());
        for bad in [
            b"".as_slice(),
            b"one 1",
            b"foo 1\nfoo 2\n",
            b"-Sy 1\n",
            b"bad \xff\n",
            b"one 1 extra\n",
        ] {
            assert!(parse(Some(0), bad, b"").is_err());
        }
        assert!(parse(Some(0), &vec![b'\n'; MAX_BYTES], b"").is_err());
    }
}
