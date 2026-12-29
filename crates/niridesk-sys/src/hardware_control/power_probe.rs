//! ZRAM runtime capacity and compression only. Keep the system supply root
//! shared with the separate identity guard. Never probe a battery, login
//! manager, maintenance unit or configured fallback as a side effect.

use crate::deep_kernel::{read_trimmed_file, read_u64_file};
use std::path::Path;

/// Isolated `zram-generator` drop-in path (preferred over mutating monolithic `/etc/systemd/zram-generator.conf`).
pub const ZRAM_GENERATOR_DROPIN_PATH: &str = niridesk_config::zram::DROPIN_PATH;
/// Legacy monolithic `zram-generator` path retained for read-only fallback detection.
pub const ZRAM_GENERATOR_CONF_PATH: &str = "/etc/systemd/zram-generator.conf";

pub(super) const POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";
const ZRAM0_SYSFS_DIR: &str = "/sys/block/zram0";

fn parse_bracketed_zram_algo(raw: &str) -> Option<String> {
    for tok in raw.split_whitespace() {
        if let Some(active) = tok.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
            && !active.is_empty()
            && active.len() <= 32
            && active
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'_'))
        {
            return Some(active.to_string());
        }
    }
    None
}

/// Current capacity in bytes and selected compression of the one managed
/// device. Never treat a configured value as a measurement. Run on a worker.
pub fn probe_zram0_runtime() -> (Option<u64>, Option<String>) {
    probe_zram0_runtime_in(Path::new(ZRAM0_SYSFS_DIR))
}

pub(super) fn probe_zram0_runtime_in(dir: &Path) -> (Option<u64>, Option<String>) {
    let bytes = read_u64_file(&dir.join("disksize")).filter(|n| *n > 0);
    let algorithm = bytes
        .and_then(|_| read_trimmed_file(&dir.join("comp_algorithm")))
        .and_then(|raw| parse_bracketed_zram_algo(&raw));
    (bytes, algorithm)
}
