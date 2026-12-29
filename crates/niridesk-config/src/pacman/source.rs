//! Prove where the fixed mirror list is actually included. Tolerate other
//! standalone repositories and opaque global options, but never follow
//! arbitrary includes or infer file provenance from a matching server URL.
//! The sibling binding module checks both exact files for save and undo.

use super::{MAX_BYTES, MIRROR_PATH, MirrorIssue, checked_line};
use std::collections::BTreeSet;

// The built-in package policy is Required TrustedOnly. Existing repository
// signatures remain byte-for-byte untouched. Refuse to activate a server
// under ambiguous or explicitly weakened package verification instead of
// trying to replay the entire order-sensitive SigLevel language here.
fn verified_signatures(value: &str) -> bool {
    !value.is_empty()
        && value.split_ascii_whitespace().all(|v| {
            matches!(
                v,
                "Required"
                    | "TrustedOnly"
                    | "PackageRequired"
                    | "PackageTrustedOnly"
                    | "DatabaseRequired"
                    | "DatabaseTrustedOnly"
                    | "DatabaseOptional"
            )
        })
}

/// pacman.conf(5) permits arbitrary nested Include and glob expansion. This
/// subset proves the exact consumer without parsing a user-chosen filename.
/// Unsupported constructs leave the original file available for inspection.
pub fn repositories(text: &str) -> Result<Vec<String>, MirrorIssue> {
    use MirrorIssue::{NotIncluded, UnsupportedConfig};
    if text.len() > MAX_BYTES {
        return Err(UnsupportedConfig);
    }
    let mut section = "";
    let mut headers = BTreeSet::new();
    let mut used = Vec::new();
    let mut architecture = false;
    let mut included = false;
    let mut direct = false;
    let mut usage = false;
    let mut eligible = true;
    for (index, line) in text.lines().enumerate() {
        if index >= 16_384 || !checked_line(line) {
            return Err(UnsupportedConfig);
        }
        let line = line.trim_matches([' ', '\t']);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // Pacman only documents comments beginning a line. Never reinterpret
        // an embedded # or an unknown continuation as an inactive suffix.
        if !line.is_ascii() || line.contains(['#', '\\']) {
            return Err(UnsupportedConfig);
        }
        if line.starts_with('[') {
            let name = line
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .ok_or(UnsupportedConfig)?;
            if name.is_empty()
                || name.len() > 64
                || !name.starts_with(|c: char| c.is_ascii_alphanumeric())
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+'))
                || headers.len() >= 128
                || !headers.insert(name)
                || section.is_empty() && name != "options"
                || name.eq_ignore_ascii_case("options") && name != "options"
            {
                return Err(UnsupportedConfig);
            }
            section = name;
            included = false;
            direct = false;
            usage = false;
            eligible = true;
            continue;
        }
        if section.is_empty() {
            return Err(UnsupportedConfig);
        }
        let (key, value) = line
            .split_once('=')
            .map(|(k, v)| (k.trim(), v.trim()))
            .unwrap_or((line, ""));
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(UnsupportedConfig);
        }
        if key == "Include" {
            if section == "options" || value != MIRROR_PATH || included || direct || !eligible {
                return Err(UnsupportedConfig);
            }
            included = true;
            used.push(section.to_owned());
        } else if section == "options" {
            // Treat unknown active options conservatively. New dialects,
            // alternate roots and transfer commands can change consumption
            // in ways this small policy cannot attest. Unrelated values are
            // opaque and never interpreted as filesystem paths.
            match key {
                "Architecture" if !architecture && matches!(value, "auto" | "x86_64") => {
                    architecture = true
                }
                "SigLevel" if verified_signatures(value) => {}
                "RootDir" if value == "/" => {}
                "UseSyslog"
                | "Color"
                | "NoProgressBar"
                | "CheckSpace"
                | "VerbosePkgLists"
                | "DisableDownloadTimeout"
                | "DisableSandbox"
                | "DisableSandboxFilesystem"
                | "DisableSandboxSyscalls"
                | "ILoveCandy"
                    if line == key => {}
                "ParallelDownloads"
                    if value.bytes().all(|b| b.is_ascii_digit())
                        && value.parse::<u32>().is_ok_and(|n| n > 0) => {}
                "DBPath" | "CacheDir" | "HookDir" | "GPGDir" | "LogFile" | "HoldPkg"
                | "IgnorePkg" | "IgnoreGroup" | "NoUpgrade" | "NoExtract" | "CleanMethod"
                | "LocalFileSigLevel" | "RemoteFileSigLevel" | "DownloadUser"
                    if !value.is_empty() => {}
                _ => return Err(UnsupportedConfig),
            }
        } else {
            match key {
                "Server" | "CacheServer" if !value.is_empty() && !included => direct = true,
                "Usage" if !usage => {
                    usage = true;
                    eligible &= value == "All";
                    if included && !eligible {
                        return Err(UnsupportedConfig);
                    }
                }
                "SigLevel" if !value.is_empty() => {
                    eligible &= verified_signatures(value);
                    if included && !eligible {
                        return Err(UnsupportedConfig);
                    }
                }
                _ => return Err(UnsupportedConfig),
            }
        }
    }
    if used.is_empty() {
        return Err(NotIncluded);
    }
    if !architecture {
        return Err(UnsupportedConfig);
    }
    Ok(used)
}
