//! 3-tier bootstrap profile metadata (`lite ⊂ standard ⊂ full`) persisted by `bootstrap.sh`
//! under `<state_dir>/bootstrap-profile.json`.
//!
//! - **Owns**: Canonical [`BootstrapProfileTier`] enum with legacy alias parsing (`minimal -> lite`,
//!   `desktop -> standard`, `gaming|creator -> full`), localized tier labels, and bounded
//!   symlink-safe read-only loader [`load_bootstrap_profile`].
//! - **Does NOT own**: Package installation or mutation (`bootstrap.sh` / `control.sh`).
//! - **Fault-isolation & safety**: Rejects symlinks via `symlink_metadata`, enforces an `8 KiB`
//!   read bound, and returns `None` cleanly when absent or malformed on manually deployed hosts.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// Relative filename written by live `bootstrap.sh` inside `$XDG_STATE_HOME/niridesk/`.
pub const BOOTSTRAP_PROFILE_FILENAME: &str = "bootstrap-profile.json";

/// Maximum accepted JSON file size to bound memory on unexpected inputs.
const MAX_BOOTSTRAP_PROFILE_BYTES: usize = 8 * 1024;
/// Maximum accepted tier slug byte length (longest canonical/legacy name is `"standard"`).
const MAX_TIER_TOKEN_BYTES: usize = 16;
/// Maximum accepted `recorded_at` timestamp string byte length.
const MAX_RECORDED_AT_BYTES: usize = 64;

/// Return `true` for the canonical 17 Unicode Bidi override/isolate and invisible format chars.
fn is_bidi_or_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strictly nested 3-tier Arch official-repository bootstrap suites (`lite ⊂ standard ⊂ full`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootstrapProfileTier {
    /// Complete lightweight desktop (`nautilus`, `loupe`, `file-roller`, core services).
    Lite,
    /// Recommended primary desktop (`lite` + browser, editors, CUPS, MangoHud, GameMode).
    Standard,
    /// Full all-in-one suite (`standard` + containers, KVM, `[multilib]` Steam, Snapper, creative).
    Full,
}

impl BootstrapProfileTier {
    /// Parse canonical 3-tier names or legacy 4-tier aliases cleanly without heap allocation.
    pub fn parse_or_legacy(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_TIER_TOKEN_BYTES {
            return None;
        }
        if trimmed.eq_ignore_ascii_case("lite") || trimmed.eq_ignore_ascii_case("minimal") {
            Some(Self::Lite)
        } else if trimmed.eq_ignore_ascii_case("standard")
            || trimmed.eq_ignore_ascii_case("desktop")
        {
            Some(Self::Standard)
        } else if trimmed.eq_ignore_ascii_case("full")
            || trimmed.eq_ignore_ascii_case("gaming")
            || trimmed.eq_ignore_ascii_case("creator")
        {
            Some(Self::Full)
        } else {
            None
        }
    }

    /// Canonical lowercase slug matching `bootstrap.sh --profile <tier>`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lite => "lite",
            Self::Standard => "standard",
            Self::Full => "full",
        }
    }

    /// Pure Simplified Chinese tier label.
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Lite => "轻量完备档",
            Self::Standard => "标准主力档",
            Self::Full => "全量旗舰档",
        }
    }

    /// Pure English tier label.
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Lite => "Lite Tier",
            Self::Standard => "Standard Tier",
            Self::Full => "Full Tier",
        }
    }
}

/// Persisted bootstrap profile record read from `<state_dir>/bootstrap-profile.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapProfileRecord {
    pub profile: BootstrapProfileTier,
    pub recorded_at: Option<String>,
}

#[derive(Deserialize)]
struct RawBootstrapProfileRecord {
    profile: String,
    #[serde(default)]
    recorded_at: Option<String>,
}

/// Safely load `<state_dir>/bootstrap-profile.json`, returning `None` if absent, symlinked,
/// non-regular, oversized, or malformed (single `O_NONBLOCK | O_NOFOLLOW` open + fd `fstat`).
pub fn load_bootstrap_profile(state_dir: &Path) -> Option<BootstrapProfileRecord> {
    let path = state_dir.join(BOOTSTRAP_PROFILE_FILENAME);
    let buf = crate::fs_safe::read_string_bounded_strict(&path, MAX_BOOTSTRAP_PROFILE_BYTES, true)
        .ok()?;
    let raw: RawBootstrapProfileRecord = serde_json::from_str(&buf).ok()?;
    let profile = BootstrapProfileTier::parse_or_legacy(&raw.profile)?;
    let recorded_at = raw
        .recorded_at
        .map(|s| s.trim().to_string())
        .filter(|s| {
            !s.is_empty()
                && s.len() <= MAX_RECORDED_AT_BYTES
                && !s
                    .chars()
                    .any(|c| c.is_control() || is_bidi_or_format_char(c))
        });
    Some(BootstrapProfileRecord {
        profile,
        recorded_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "niridesk-bootstrap-tier-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn parses_canonical_tiers_and_legacy_aliases() {
        assert_eq!(
            BootstrapProfileTier::parse_or_legacy("lite"),
            Some(BootstrapProfileTier::Lite)
        );
        assert_eq!(
            BootstrapProfileTier::parse_or_legacy("minimal"),
            Some(BootstrapProfileTier::Lite)
        );
        assert_eq!(
            BootstrapProfileTier::parse_or_legacy("standard"),
            Some(BootstrapProfileTier::Standard)
        );
        assert_eq!(
            BootstrapProfileTier::parse_or_legacy("desktop"),
            Some(BootstrapProfileTier::Standard)
        );
        assert_eq!(
            BootstrapProfileTier::parse_or_legacy("FULL"),
            Some(BootstrapProfileTier::Full)
        );
        assert_eq!(
            BootstrapProfileTier::parse_or_legacy("gaming"),
            Some(BootstrapProfileTier::Full)
        );
        assert_eq!(
            BootstrapProfileTier::parse_or_legacy("creator"),
            Some(BootstrapProfileTier::Full)
        );
        assert_eq!(BootstrapProfileTier::parse_or_legacy("unknown"), None);
    }

    #[test]
    fn loader_handles_valid_missing_corrupt_and_symlink() {
        let dir = make_temp_dir("loader");
        assert_eq!(load_bootstrap_profile(&dir), None);

        let file = dir.join(BOOTSTRAP_PROFILE_FILENAME);
        fs::write(
            &file,
            r#"{"profile":"standard","recorded_at":"2026-12-23T10:00:00Z"}"#,
        )
        .expect("write profile");
        let rec = load_bootstrap_profile(&dir).expect("load valid profile");
        assert_eq!(rec.profile, BootstrapProfileTier::Standard);
        assert_eq!(rec.recorded_at.as_deref(), Some("2026-12-23T10:00:00Z"));

        fs::write(&file, r#"{"profile":"gaming"}"#).expect("write legacy alias");
        let rec_legacy = load_bootstrap_profile(&dir).expect("load legacy alias");
        assert_eq!(rec_legacy.profile, BootstrapProfileTier::Full);
        assert_eq!(rec_legacy.recorded_at, None);

        fs::write(&file, "not json").expect("write corrupt");
        assert_eq!(load_bootstrap_profile(&dir), None);

        let link_dir = make_temp_dir("symlink");
        fs::write(&file, r#"{"profile":"lite"}"#).expect("write target");
        symlink(&file, link_dir.join(BOOTSTRAP_PROFILE_FILENAME)).expect("create symlink");
        assert_eq!(load_bootstrap_profile(&link_dir), None);

        // Oversized file and hostile/oversized `recorded_at` bounds.
        fs::write(&file, vec![b' '; MAX_BOOTSTRAP_PROFILE_BYTES + 1]).expect("write oversized");
        assert_eq!(load_bootstrap_profile(&dir), None);

        fs::write(
            &file,
            r#"{"profile":"lite","recorded_at":"2026-12-23\u202E10:00:00Z"}"#,
        )
        .expect("write bidi timestamp");
        let rec_bidi = load_bootstrap_profile(&dir).expect("load bidi timestamp");
        assert_eq!(rec_bidi.recorded_at, None);

        let long_ts = "9".repeat(MAX_RECORDED_AT_BYTES + 1);
        fs::write(
            &file,
            format!(r#"{{"profile":"lite","recorded_at":"{long_ts}"}}"#),
        )
        .expect("write long timestamp");
        let rec_long = load_bootstrap_profile(&dir).expect("load long timestamp");
        assert_eq!(rec_long.recorded_at, None);

        assert_eq!(
            BootstrapProfileTier::parse_or_legacy(&"a".repeat(128)),
            None
        );

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&link_dir);
    }
}
