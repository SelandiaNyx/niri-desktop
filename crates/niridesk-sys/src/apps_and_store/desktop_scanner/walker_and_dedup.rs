//! Bounded symlink-cycle-safe `.desktop` filesystem walker, zero-TOCTOU `O_NONBLOCK` file reader,
//! and deterministic semantic duplicate folding.

use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use super::{
    DesktopAppEntry, MAX_DESKTOP_FILE_BYTES, MAX_DESKTOP_FILES_PER_ROOT, MAX_DESKTOP_SCAN_DEPTH,
    MAX_VISITED_DIRS, parse_desktop_entry_with_path, xdg_application_dirs,
};
use crate::apps_and_store::is_executable_regular_file;

/// Scan all XDG application directories, deduplicating by `desktop_id` and folding renamed/shadowed
/// semantic duplicates deterministically with user overrides winning.
pub fn scan_desktop_apps() -> Vec<DesktopAppEntry> {
    scan_desktop_apps_in(&xdg_application_dirs())
}

/// Normalize `argv[0]` to a canonical executable path when resolvable on disk (or via `PATH`),
/// ensuring `/bin/foo`, `/usr/bin/foo`, and `foo` resolve identically while never collapsing
/// distinct binaries like `/usr/bin/firefox` vs. `/usr/bin/flatpak` or `/opt/a/run` vs. `/opt/b/run`.
fn normalize_exec_bin(cmd: &str, search_path: Option<&str>) -> String {
    if cmd.is_empty() || matches!(cmd, "." | "..") || cmd.contains('\0') {
        return cmd.to_string();
    }
    if cmd.contains('/') {
        let p = Path::new(cmd);
        if let Ok(canon) = fs::canonicalize(p) {
            return canon.to_string_lossy().into_owned();
        }
        return cmd.to_string();
    }
    if let Some(paths) = search_path {
        for dir in env::split_paths(paths) {
            // Skip empty segments and relative PATH entries to avoid cwd/relative hijacking.
            if dir.as_os_str().is_empty() || !dir.is_absolute() {
                continue;
            }
            let cand = dir.join(cmd);
            if is_executable_regular_file(&cand) {
                let resolved = fs::canonicalize(&cand).unwrap_or(cand);
                return resolved.to_string_lossy().into_owned();
            }
        }
    }
    cmd.to_string()
}

/// Exact normalized-argv dedup key. Omits `name_zh` so sparse user overrides with identical `Exec=`
/// fold cleanly onto system entries; distinct args are already separated by `exec_norm`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ExactExecDupKey {
    name_en: String,
    exec_norm: Vec<String>,
    terminal: bool,
    working_dir: Option<PathBuf>,
}

/// Renamed/shadowed dedup key matching `argv[0]` plus icon and `StartupWMClass`. Omits `name_zh`
/// from the hash key so sparse (`None`) overrides still fold, while `name_zh_compatible` +
/// `bound_name_zh` prevent distinct `Name[zh_CN]` apps sharing a launcher wrapper from colliding.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RenamedShadowDupKey {
    name_en: String,
    exec_bin: String,
    icon: String,
    startup_wm_class: String,
    terminal: bool,
    working_dir: Option<PathBuf>,
}

struct ScannedCandidate {
    root_idx: usize,
    backed_by_lower_root: bool,
    entry: DesktopAppEntry,
}

struct KeptCandidate {
    cand: ScannedCandidate,
    /// First non-empty normalized `Name[zh_CN]` bound to this bucket so a sparse (`None`) entry
    /// cannot transitively merge two conflicting localized apps that share a launcher wrapper.
    bound_name_zh: Option<String>,
}

fn candidate_rank(
    c: &ScannedCandidate,
) -> (
    std::cmp::Reverse<usize>,
    bool,
    u8,
    std::cmp::Reverse<usize>,
    std::cmp::Reverse<&str>,
) {
    let e = &c.entry;
    let richness = u8::from(e.icon.is_some())
        + u8::from(e.startup_wm_class.is_some())
        + u8::from(e.name_zh.is_some())
        + u8::from(e.comment_en.is_some())
        + u8::from(!e.categories.is_empty());
    (
        std::cmp::Reverse(c.root_idx),
        c.backed_by_lower_root,
        richness,
        std::cmp::Reverse(e.desktop_id.len()),
        std::cmp::Reverse(e.desktop_id.as_str()),
    )
}

fn exact_exec_dup_key(entry: &DesktopAppEntry, search_path: Option<&str>) -> ExactExecDupKey {
    let mut exec_norm = Vec::with_capacity(entry.exec_argv.len());
    if let Some((first, rest)) = entry.exec_argv.split_first() {
        exec_norm.push(normalize_exec_bin(first, search_path));
        exec_norm.extend(rest.iter().cloned());
    }
    ExactExecDupKey {
        name_en: entry.name_en.trim().to_ascii_lowercase(),
        exec_norm,
        terminal: entry.terminal,
        working_dir: entry.working_dir.clone(),
    }
}

fn normalize_name_zh(entry: &DesktopAppEntry) -> Option<String> {
    entry
        .name_zh
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
}

fn name_zh_compatible(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(lhs), Some(rhs)) => lhs == rhs,
        _ => true,
    }
}

fn renamed_shadow_dup_key(
    entry: &DesktopAppEntry,
    search_path: Option<&str>,
) -> Option<RenamedShadowDupKey> {
    let first = entry.exec_argv.first()?;
    let icon = entry.icon.as_deref()?.trim();
    let wm = entry.startup_wm_class.as_deref()?.trim();
    if icon.is_empty() || wm.is_empty() {
        return None;
    }
    Some(RenamedShadowDupKey {
        name_en: entry.name_en.trim().to_ascii_lowercase(),
        exec_bin: normalize_exec_bin(first, search_path),
        icon: icon.to_ascii_lowercase(),
        startup_wm_class: wm.to_ascii_lowercase(),
        terminal: entry.terminal,
        working_dir: entry.working_dir.clone(),
    })
}

/// Scan an explicit list of `.desktop` search roots in override priority order.
pub fn scan_desktop_apps_in(search_dirs: &[PathBuf]) -> Vec<DesktopAppEntry> {
    let env_path = env::var_os("PATH");
    let search_path = env_path.as_ref().and_then(|p| p.to_str());

    let canonical_roots: HashSet<PathBuf> = search_dirs
        .iter()
        .filter(|r| r.is_dir())
        .map(|r| fs::canonicalize(r).unwrap_or_else(|_| r.to_path_buf()))
        .collect();
    let mut per_root_files: Vec<Vec<(String, PathBuf)>> = Vec::with_capacity(search_dirs.len());
    let mut id_max_root: HashMap<String, usize> = HashMap::new();

    for (root_idx, root) in search_dirs.iter().enumerate() {
        let mut files = Vec::new();
        if root.is_dir() {
            // Scope visited canonical dirs per root so a symlink inside an earlier root cannot
            // suppress traversal of a later root, while still preventing symlink loops within each root.
            let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
            collect_desktop_files(
                root,
                root,
                0,
                &mut visited_dirs,
                &canonical_roots,
                &mut files,
            );
            // Sort deterministically so filesystem hash order never picks random duplicate winners.
            files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            for (desktop_id, _) in &files {
                id_max_root
                    .entry(desktop_id.clone())
                    .and_modify(|max_idx| *max_idx = (*max_idx).max(root_idx))
                    .or_insert(root_idx);
            }
        }
        per_root_files.push(files);
    }

    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut candidates: Vec<ScannedCandidate> = Vec::new();

    for (root_idx, files) in per_root_files.into_iter().enumerate() {
        for (desktop_id, path) in files {
            // Preserve exact XDG `desktop_id` shadowing (including `Hidden=true`/`NoDisplay=true`).
            if !seen_ids.insert(desktop_id.clone()) {
                continue;
            }
            if let Some(content) = read_bounded_desktop_file(&path)
                && let Some(entry) =
                    parse_desktop_entry_with_path(&desktop_id, &path, &content, search_path)
            {
                let backed_by_lower_root = id_max_root
                    .get(&desktop_id)
                    .is_some_and(|&max_idx| max_idx > root_idx);
                candidates.push(ScannedCandidate {
                    root_idx,
                    backed_by_lower_root,
                    entry,
                });
            }
        }
    }

    // Fold semantic duplicates deterministically while preserving distinct apps.
    let mut kept: Vec<KeptCandidate> = Vec::with_capacity(candidates.len());
    let mut by_exact: HashMap<ExactExecDupKey, usize> = HashMap::new();
    let mut by_renamed: HashMap<RenamedShadowDupKey, Vec<usize>> = HashMap::new();

    for cand in candidates {
        let exact_key = exact_exec_dup_key(&cand.entry, search_path);
        let renamed_key = renamed_shadow_dup_key(&cand.entry, search_path);
        let norm_zh = normalize_name_zh(&cand.entry);

        let existing_idx = by_exact.get(&exact_key).copied().or_else(|| {
            renamed_key.as_ref().and_then(|rk| {
                by_renamed.get(rk).and_then(|slots| {
                    slots.iter().copied().find(|&slot_idx| {
                        name_zh_compatible(
                            norm_zh.as_deref(),
                            kept[slot_idx].bound_name_zh.as_deref(),
                        )
                    })
                })
            })
        });

        if let Some(idx) = existing_idx {
            let slot = &mut kept[idx];
            if candidate_rank(&cand) > candidate_rank(&slot.cand) {
                slot.cand = cand;
            }
            if slot.bound_name_zh.is_none() {
                slot.bound_name_zh = norm_zh;
            }
            by_exact.entry(exact_key).or_insert(idx);
            if let Some(rk) = renamed_key {
                let slots = by_renamed.entry(rk).or_default();
                if !slots.contains(&idx) {
                    slots.push(idx);
                }
            }
        } else {
            let idx = kept.len();
            kept.push(KeptCandidate {
                cand,
                bound_name_zh: norm_zh,
            });
            by_exact.insert(exact_key, idx);
            if let Some(rk) = renamed_key {
                by_renamed.entry(rk).or_default().push(idx);
            }
        }
    }

    let mut apps: Vec<DesktopAppEntry> = kept.into_iter().map(|k| k.cand.entry).collect();
    apps.sort_by_cached_key(|a| a.name_en.to_lowercase());
    apps
}

/// Read a `.desktop` file without TOCTOU races or FIFO hangs (follows legitimate Flatpak/user
/// symlinks while verifying `is_file()` and `len <= MAX_DESKTOP_FILE_BYTES` on the opened fd).
pub(super) fn read_bounded_desktop_file(path: &Path) -> Option<String> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_DESKTOP_FILE_BYTES as u64 {
        return None;
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(MAX_DESKTOP_FILE_BYTES));
    file.take((MAX_DESKTOP_FILE_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > MAX_DESKTOP_FILE_BYTES {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn collect_desktop_files(
    root: &Path,
    dir: &Path,
    depth: usize,
    visited_dirs: &mut HashSet<PathBuf>,
    canonical_roots: &HashSet<PathBuf>,
    out: &mut Vec<(String, PathBuf)>,
) {
    if depth > MAX_DESKTOP_SCAN_DEPTH
        || visited_dirs.len() >= MAX_VISITED_DIRS
        || out.len() >= MAX_DESKTOP_FILES_PER_ROOT
    {
        return;
    }
    // Canonicalizing before insert catches both direct and nested symlink directory loops.
    let canonical = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    // Do not let a symlink inside one root capture another configured root's files under a
    // prefixed `desktop_id`; each root is scanned independently under its own `visited_dirs`.
    if depth > 0 && canonical_roots.contains(&canonical) {
        return;
    }
    if !visited_dirs.insert(canonical) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_DESKTOP_FILES_PER_ROOT {
            break;
        }
        let path = entry.path();
        if let Ok(ft) = entry.file_type()
            && ft.is_symlink()
            && fs::metadata(&path).is_err()
        {
            continue;
        }
        if path.is_dir() {
            collect_desktop_files(root, &path, depth + 1, visited_dirs, canonical_roots, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("desktop")
            && let Ok(rel) = path.strip_prefix(root)
        {
            // XDG Desktop ID replaces subdirectory `/` with `-`
            let id = rel.to_string_lossy().replace('/', "-");
            out.push((id, path));
        }
    }
}
