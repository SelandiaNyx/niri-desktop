//! Inspect Linux metadata in bounded work without opening capture devices.
//! Visible V4L2 handles and running ALSA streams are observations, not proof
//! of access or its absence. Names stay in memory and never become audit logs.

use std::fs;
use std::path::{Path, PathBuf};

use super::firmware_usb_trust::sanitize_single_line;
use crate::fs_safe::read_string_bounded_strict;

mod policy;
pub use policy::*;

const MAX_FDS_PER_PID: usize = 512;
const MAX_TOTAL_FDS: usize = 32_768;
const MAX_ROOT_ENTRIES: usize = 4096;
const MAX_V4L2_NODES: usize = 64;
const MAX_MEDIA_HOLDERS: usize = 128;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MediaCoverage {
    #[default]
    Unavailable,
    Partial,
    /// Kernel visibility can itself be restricted (for example hidepid).
    /// This means no local errors were seen, never a complete inventory.
    Visible,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaPrivacyKind {
    Microphone,
    Camera,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ActiveMediaHolder {
    /// Zero means the ALSA owner was not reported.
    pub pid: u32,
    pub comm: String,
    pub resource: String,
    pub kind: MediaPrivacyKind,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct MediaPrivacySnapshot {
    pub cameras: Vec<String>,
    pub video_coverage: MediaCoverage,
    pub active_camera_holders: Vec<ActiveMediaHolder>,
    pub holder_coverage: MediaCoverage,
    pub active_mic_streams: Vec<ActiveMediaHolder>,
    pub audio_coverage: MediaCoverage,
    /// This is only the presence of a kernel module entry; the configuration
    /// and the availability of actual cameras are separate observations.
    pub uvcvideo_loaded: Option<bool>,
}

struct Scan<T> {
    items: Vec<T>,
    coverage: MediaCoverage,
    remaining: usize,
}

impl<T> Scan<T> {
    fn new(remaining: usize) -> Self {
        Self {
            items: vec![],
            coverage: MediaCoverage::Visible,
            remaining,
        }
    }

    fn partial(&mut self) {
        self.coverage = MediaCoverage::Partial;
    }

    /// Charge every directory record, including malformed or irrelevant
    /// names. Limiting only the collected hits would leave scans unbounded.
    fn entries(&mut self, path: &Path, root: bool, per_dir: usize) -> Vec<PathBuf> {
        let mut files = Vec::new();
        if self.remaining == 0 {
            self.partial();
            return files;
        }
        let Ok(entries) = fs::read_dir(path) else {
            self.coverage = if root {
                MediaCoverage::Unavailable
            } else {
                MediaCoverage::Partial
            };
            return files;
        };
        for (position, entry) in entries.enumerate() {
            if self.remaining == 0 || position == per_dir {
                self.partial();
                break;
            }
            self.remaining -= 1;
            match entry {
                Ok(record) => files.push(record.path()),
                Err(_) => self.partial(),
            }
        }
        files
    }
}

fn numbered(path: &Path, prefix: &str, suffix: &str) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let n = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then(|| name.to_owned())
}

fn video_nodes(root: &Path) -> Scan<String> {
    let mut scan = Scan::new(MAX_ROOT_ENTRIES);
    for path in scan.entries(root, true, MAX_ROOT_ENTRIES) {
        let Some(node) = numbered(&path, "video", "") else {
            continue;
        };
        if scan.items.len() >= MAX_V4L2_NODES {
            scan.partial();
            break;
        }
        let label = read_string_bounded_strict(&path.join("name"), 4096, false)
            .ok()
            .map(|name| sanitize_single_line(&name, 128))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| {
                scan.partial();
                node
            });
        // A camera can expose multiple nodes; different devices can have the
        // same label. Only a count of visible video nodes is defensible.
        scan.items.push(label);
    }
    scan.items.sort();
    scan
}

impl Scan<ActiveMediaHolder> {
    fn owner(&mut self, root: &Path, pid: u32) -> String {
        if pid != 0 {
            let path = root.join(pid.to_string()).join("comm");
            if let Ok(raw) = read_string_bounded_strict(&path, 4096, false) {
                let label = sanitize_single_line(&raw, 64);
                if !label.is_empty() {
                    return label;
                }
            }
        }
        self.partial();
        String::new()
    }

    fn sorted(mut self) -> Self {
        self.items
            .sort_by(|a, b| a.pid.cmp(&b.pid).then_with(|| a.resource.cmp(&b.resource)));
        self
    }
}

fn camera_holders(root: &Path) -> Scan<ActiveMediaHolder> {
    let mut scan = Scan::<ActiveMediaHolder>::new(MAX_ROOT_ENTRIES);
    let pids = scan.entries(root, true, MAX_ROOT_ENTRIES);
    scan.remaining = MAX_TOTAL_FDS;
    'process: for process in pids {
        let Some(pid) = numbered(&process, "", "").and_then(|p| p.parse::<u32>().ok()) else {
            continue;
        };
        if scan.remaining == 0 || scan.items.len() == MAX_MEDIA_HOLDERS {
            scan.partial();
            break;
        }
        for link in scan.entries(&process.join("fd"), false, MAX_FDS_PER_PID) {
            let Ok(path) = fs::read_link(link) else {
                scan.partial();
                continue;
            };
            let Some(resource) = path.to_str().filter(|p| {
                p.strip_prefix("/dev/video")
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
            }) else {
                continue;
            };
            if scan
                .items
                .iter()
                .any(|h| h.pid == pid && h.resource == resource)
            {
                continue;
            }
            if scan.items.len() == MAX_MEDIA_HOLDERS {
                scan.partial();
                break 'process;
            }
            let comm = scan.owner(root, pid);
            scan.items.push(ActiveMediaHolder {
                pid,
                comm,
                resource: resource.to_owned(),
                kind: MediaPrivacyKind::Camera,
            });
        }
    }
    scan.sorted()
}

fn status_value<'a>(raw: &'a str, field: &str) -> Option<&'a str> {
    raw.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == field).then(|| value.trim())
    })
}

fn alsa_streams(asound: &Path, root: &Path) -> Scan<ActiveMediaHolder> {
    let mut scan = Scan::new(MAX_ROOT_ENTRIES);
    'card: for card in scan.entries(asound, true, 256) {
        let Some(card_name) = numbered(&card, "card", "") else {
            continue;
        };
        for pcm in scan.entries(&card, false, 256) {
            let Some(pcm_name) = numbered(&pcm, "pcm", "c") else {
                continue;
            };
            for sub in scan.entries(&pcm, false, 256) {
                let Some(sub_name) = numbered(&sub, "sub", "") else {
                    continue;
                };
                let Ok(raw) = read_string_bounded_strict(&sub.join("status"), 4096, false) else {
                    scan.partial();
                    continue;
                };
                match status_value(&raw, "state") {
                    Some("RUNNING") => {}
                    Some(
                        "OPEN" | "SETUP" | "PREPARED" | "XRUN" | "DRAINING" | "PAUSED"
                        | "SUSPENDED" | "DISCONNECTED",
                    ) => continue,
                    _ if raw.trim() == "closed" => continue,
                    _ => {
                        scan.partial();
                        continue;
                    }
                }
                if scan.items.len() == MAX_MEDIA_HOLDERS {
                    scan.partial();
                    break 'card;
                }
                let pid = status_value(&raw, "owner_pid")
                    .and_then(|p| p.parse::<u32>().ok())
                    .unwrap_or_default();
                let comm = scan.owner(root, pid);
                scan.items.push(ActiveMediaHolder {
                    pid,
                    comm,
                    resource: format!("{card_name}/{pcm_name}/{sub_name}"),
                    kind: MediaPrivacyKind::Microphone,
                });
            }
        }
    }
    scan.sorted()
}

pub fn scan_v4l2_cameras_in(root: &Path) -> Vec<String> {
    video_nodes(root).items
}

pub fn scan_camera_holders_in(root: &Path) -> Vec<ActiveMediaHolder> {
    camera_holders(root).items
}

pub fn scan_alsa_capture_in(asound: &Path, root: &Path) -> Vec<ActiveMediaHolder> {
    alsa_streams(asound, root).items
}

pub(super) fn inspect(sys: &Path, proc_root: &Path) -> MediaPrivacySnapshot {
    let nodes = video_nodes(&sys.join("class/video4linux"));
    let video = camera_holders(proc_root);
    let audio = alsa_streams(&proc_root.join("asound"), proc_root);
    let uvcvideo_loaded = sys
        .join("module/uvcvideo")
        .try_exists()
        .ok()
        .and_then(|seen| {
            // Missing sysfs is different from an enumerated but absent module.
            (seen || sys.join("module").is_dir()).then_some(seen)
        });
    MediaPrivacySnapshot {
        cameras: nodes.items,
        video_coverage: nodes.coverage,
        active_camera_holders: video.items,
        holder_coverage: video.coverage,
        active_mic_streams: audio.items,
        audio_coverage: audio.coverage,
        uvcvideo_loaded,
    }
}

pub async fn probe_media_privacy_snapshot() -> MediaPrivacySnapshot {
    tokio::task::spawn_blocking(|| inspect(Path::new("/sys"), Path::new("/proc")))
        .await
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
