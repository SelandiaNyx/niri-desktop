//! Stateful in-memory model for the mock NiriDesk shell daemon (`FaultInjection`,
//! `MockDaemonState`, clipboard ring, theme validation, and `/proc/self` RSS/FD readers).
//!
//! Does NOT own D-Bus services ([`super::dbus_mocks`]) or IPC routing ([`super::request_handler`]).

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::pin::Pin;
use std::time::Instant;

const MAX_PROC_STATUS_BYTES: u64 = 64 * 1024;

use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, find_preset, generate_shell_gtk4_css,
};
use niridesk_ipc::{
    DockEdge, MonkeyProbeReport, RailStyle, ShellStateSnapshot, ShellSurface, SurfaceAction,
    UiLocale,
};
use zbus::export::futures_core::Stream;

pub(super) async fn next_stream_item<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    std::future::poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

/// Optional fault-injection toggles verifying that `run_monkey_suite` catches regressions.
#[derive(Debug, Clone, Default)]
pub struct FaultInjection {
    pub steal_focus_on_osd: bool,
    pub emit_css_warning: bool,
    pub synthetic_rss_leak_kib: u64,
    pub synthetic_fd_leak: u32,
}

#[derive(Debug, Clone)]
pub struct StoredClipboardItem {
    pub mime_type: String,
    pub byte_len: usize,
    pub is_valid_png: bool,
    pub preview: String,
}

#[derive(Debug, Clone)]
pub struct RegisteredMockSniItem {
    pub registered_id: String,
    pub owner: String,
}

#[derive(Debug)]
pub struct MockDaemonState {
    pub started_at: Instant,
    pub base_rss_kib: u64,
    pub base_open_fds: u32,
    pub snapshot: ShellStateSnapshot,
    pub open_interactive: BTreeSet<String>,
    pub transient_osd_active: bool,
    pub transient_toast_active: bool,
    pub clipboard_ring: VecDeque<StoredClipboardItem>,
    pub notifications: HashMap<u32, (String, String, u8)>,
    pub next_notification_id: u32,
    pub dbus_notify_calls: usize,
    pub dbus_close_calls: usize,
    pub sni_items: Vec<RegisteredMockSniItem>,
    pub warnings: Vec<String>,
    pub faults: FaultInjection,
    pub night_light_enabled: bool,
    pub night_light_kelvin: u16,
}

impl MockDaemonState {
    pub(super) fn new(faults: FaultInjection) -> Self {
        let snapshot = ShellStateSnapshot {
            // This mock has an explicit synthetic display. Real shells start unknown.
            brightness_percent: 100,
            focused_app_id: Some("Alacritty".to_string()),
            focused_title: Some("user@arch:~".to_string()),
            ..ShellStateSnapshot::default()
        };
        Self {
            started_at: Instant::now(),
            base_rss_kib: read_self_rss_kib(),
            base_open_fds: read_self_open_fds(),
            snapshot,
            open_interactive: BTreeSet::new(),
            transient_osd_active: false,
            transient_toast_active: false,
            clipboard_ring: VecDeque::with_capacity(64),
            notifications: HashMap::new(),
            next_notification_id: 1,
            dbus_notify_calls: 0,
            dbus_close_calls: 0,
            sni_items: Vec::new(),
            warnings: Vec::new(),
            faults,
            night_light_enabled: false,
            night_light_kelvin: 4200,
        }
    }

    pub(super) fn sync_snapshot_surfaces(&mut self) {
        self.snapshot.uptime_ms =
            u64::try_from(self.started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.snapshot.open_surfaces = self.open_interactive.iter().cloned().collect();
        self.snapshot.tray_item_count = self.sni_items.len() as u32;
    }

    pub(super) fn mapped_surfaces(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.open_interactive.len() + 7);
        if self.snapshot.rail_visible {
            // Mirror `niridesk-shell`'s Spatial Glass v2 island visibility contract so offline
            // Stage 5 assertions verify real `FloatingIslands` vs `UnifiedSpine` topology.
            out.push("niridesk-rail".to_string());
            if self.snapshot.rail_style == RailStyle::FloatingIslands {
                if self.snapshot.running_window_count > 0 {
                    out.push("niridesk-rail-apps".to_string());
                }
                out.push("niridesk-rail-center".to_string());
                if self.snapshot.rail_show_telemetry || self.snapshot.tray_item_count > 0 {
                    out.push("niridesk-rail-telemetry".to_string());
                }
                out.push("niridesk-rail-end".to_string());
            }
        }
        out.extend(self.open_interactive.iter().cloned());
        if self.transient_osd_active {
            out.push("niridesk-osd".to_string());
        }
        if self.transient_toast_active {
            out.push("niridesk-toast".to_string());
        }
        out
    }

    pub(super) fn widget_count(&self) -> u32 {
        let base = if self.snapshot.rail_visible {
            let style_bonus = match self.snapshot.rail_style {
                RailStyle::FloatingIslands => 8,
                RailStyle::UnifiedSpine => 0,
            };
            38 + style_bonus + self.snapshot.tray_item_count * 2
        } else {
            0
        };
        let interactive = (self.open_interactive.len() as u32) * 42;
        let osd = u32::from(self.transient_osd_active) * 6;
        let toast = u32::from(self.transient_toast_active) * 8;
        base + interactive + osd + toast
    }

    pub(super) fn set_surface_visibility(
        &mut self,
        surface: &ShellSurface,
        action: SurfaceAction,
    ) -> bool {
        if let ShellSurface::Osd(_) = surface {
            self.transient_osd_active = !matches!(action, SurfaceAction::Close);
            if self.faults.steal_focus_on_osd && self.transient_osd_active {
                self.snapshot.focused_app_id = Some("niridesk-osd".to_string());
            }
            return self.transient_osd_active;
        }

        let ns = surface.namespace().to_string();
        let now_open = match action {
            SurfaceAction::Open => {
                self.open_interactive.insert(ns);
                true
            }
            SurfaceAction::Close => {
                self.open_interactive.remove(&ns);
                false
            }
            SurfaceAction::Toggle => {
                if self.open_interactive.contains(&ns) {
                    self.open_interactive.remove(&ns);
                    false
                } else {
                    self.open_interactive.insert(ns);
                    true
                }
            }
        };
        self.sync_snapshot_surfaces();
        now_open
    }

    pub(super) fn ingest_clipboard(
        &mut self,
        mime_type: String,
        payload: Vec<u8>,
    ) -> Option<StoredClipboardItem> {
        if mime_type == "x-kde-passwordManagerHint" {
            return None;
        }
        let is_valid_png = mime_type == "image/png"
            && payload.len() >= 57
            && payload.starts_with(b"\x89PNG\r\n\x1a\n")
            && payload.ends_with(b"\x00\x00\x00\x00IEND\xaeB`\x82");

        let preview = if mime_type.starts_with("image/") {
            if is_valid_png {
                let w = u32::from_be_bytes([payload[16], payload[17], payload[18], payload[19]]);
                let h = u32::from_be_bytes([payload[20], payload[21], payload[22], payload[23]]);
                format!("[PNG {w}x{h} · {}B]", payload.len())
            } else {
                format!("[corrupt/raw {} · {}B]", mime_type, payload.len())
            }
        } else {
            let lossy = String::from_utf8_lossy(&payload);
            lossy.chars().filter(|&c| c != '\0').take(48).collect()
        };

        // Bounded 64-entry ring so 2 MiB blobs never accumulate unboundedly in RAM.
        if self.clipboard_ring.len() >= 64 {
            self.clipboard_ring.pop_front();
        }
        let item = StoredClipboardItem {
            mime_type,
            byte_len: payload.len(),
            is_valid_png,
            preview,
        };
        self.clipboard_ring.push_back(item.clone());
        Some(item)
    }

    // Retained: mirrors flat optional theme overrides dispatched from `request_handler.rs`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_theme_v2(
        &mut self,
        preset_opt: Option<&str>,
        dark_opt: Option<bool>,
        eye_care_opt: Option<&str>,
        corner_opt: Option<&str>,
        rail_edge_opt: Option<DockEdge>,
        locale_opt: Option<UiLocale>,
        opacity_override: Option<f32>,
        font_scale: Option<f32>,
    ) -> Result<(), String> {
        let target_id = preset_opt.unwrap_or(&self.snapshot.active_theme_preset);
        let Some(preset) = find_preset(target_id) else {
            return Err(format!("unknown theme preset '{target_id}'"));
        };
        let eye_mode = match eye_care_opt {
            Some(raw) => EyeCareMode::from_slug(raw)
                .ok_or_else(|| format!("unknown eye_care mode '{raw}'"))?,
            None => EyeCareMode::Comfort,
        };
        let corner_override = match corner_opt {
            Some(raw) => Some(
                CornerProfile::from_slug(raw)
                    .ok_or_else(|| format!("unknown corner_profile '{raw}'"))?,
            ),
            None => None,
        };

        let dark = dark_opt.unwrap_or(self.snapshot.dark_mode);
        let mode = if dark {
            ColorMode::Dark
        } else {
            ColorMode::Light
        };

        // Exercise real `niridesk-design` WCAG AAA resolution + GTK 4.12 flattened CSS generation on every cycle!
        let mut resolved =
            preset.resolve_with_overrides(mode, eye_mode, false, opacity_override, font_scale);
        if let Some(cp) = corner_override {
            resolved = resolved.with_corner_profile(cp);
        }
        let css = generate_shell_gtk4_css(&resolved);
        if !css.contains(".nd-rail")
            || !css.contains(".nd-rail.edge-top")
            || !css.contains(".nd-tray-pod")
            || !css.contains(".nd-ai-drawer")
            || css.contains("backdrop-filter")
            || !niridesk_design::find_gtk416_css_tokens(&css).is_empty()
        {
            self.warnings
                .push(format!("invalid generated GTK4 CSS for preset {}", preset.id));
        }
        if self.faults.emit_css_warning {
            self.warnings.push(
                "Gtk-WARNING: Theme parsing error: injected synthetic CSS fault".to_string(),
            );
        }

        self.snapshot.active_theme_preset = preset.id.to_string();
        self.snapshot.dark_mode = dark;
        if let Some(edge) = rail_edge_opt {
            self.snapshot.rail_edge = edge;
        }
        if let Some(loc) = locale_opt {
            self.snapshot.locale = loc;
        }
        Ok(())
    }

    pub(super) fn build_report(&self, latency_us: u64) -> MonkeyProbeReport {
        let active_ring_kib: u64 = self
            .clipboard_ring
            .iter()
            .map(|item| (item.byte_len as u64) / 1024)
            .sum();
        let active_surface_fds = self.open_interactive.len() as u32;
        MonkeyProbeReport {
            ok: self.warnings.is_empty(),
            rss_kib: self
                .base_rss_kib
                .saturating_add(active_ring_kib)
                .saturating_add(self.faults.synthetic_rss_leak_kib),
            open_fds: self
                .base_open_fds
                .saturating_add(active_surface_fds)
                .saturating_add(self.faults.synthetic_fd_leak),
            mapped_surfaces: self.mapped_surfaces(),
            widget_count: self.widget_count(),
            last_dispatch_latency_us: latency_us,
            dropped_frames: 0,
            warnings: self.warnings.clone(),
        }
    }
}

/// Read a virtual `/proc` text file with a strict byte ceiling (`File::open` without `O_NOFOLLOW`,
/// since `/proc/self/*` entries are procfs magic files/symlinks). Returns `None` on I/O error,
/// oversized content (`> max_bytes`), or invalid UTF-8.
fn read_proc_file_bounded(path: &Path, max_bytes: u64) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() as u64 > max_bytes {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn parse_vm_rss_kib(status: &str) -> Option<u64> {
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:")
            && let Some(kib) = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
        {
            return Some(kib);
        }
    }
    None
}

fn read_self_rss_kib() -> u64 {
    let Some(status) = read_proc_file_bounded(Path::new("/proc/self/status"), MAX_PROC_STATUS_BYTES)
    else {
        return 16_384;
    };
    parse_vm_rss_kib(&status).unwrap_or(16_384)
}

fn read_self_open_fds() -> u32 {
    fs::read_dir("/proc/self/fd")
        .map(|entries| entries.count() as u32)
        .unwrap_or(24)
}

#[cfg(test)]
mod tests {
    use super::{MAX_PROC_STATUS_BYTES, parse_vm_rss_kib, read_proc_file_bounded};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempFile(PathBuf);
    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn temp_path(tag: &str) -> TempFile {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        TempFile(std::env::temp_dir().join(format!(
            "nd-mock-state-{}-{tag}-{id}",
            std::process::id()
        )))
    }

    #[test]
    fn read_proc_file_bounded_enforces_limit_utf8_and_reads_proc_self_status() {
        let ok = temp_path("exact");
        assert!(fs::write(&ok.0, b"abcd").is_ok());
        assert_eq!(read_proc_file_bounded(&ok.0, 4).as_deref(), Some("abcd"));

        let over = temp_path("over");
        assert!(fs::write(&over.0, b"abcde").is_ok());
        assert_eq!(read_proc_file_bounded(&over.0, 4), None);

        let bad_utf8 = temp_path("utf8");
        assert!(fs::write(&bad_utf8.0, [0xff, 0xfe]).is_ok());
        assert_eq!(read_proc_file_bounded(&bad_utf8.0, 16), None);

        let missing = temp_path("missing");
        assert_eq!(read_proc_file_bounded(&missing.0, 16), None);

        let status = Path::new("/proc/self/status");
        if status.exists() {
            let raw = read_proc_file_bounded(status, MAX_PROC_STATUS_BYTES);
            assert!(raw.as_deref().is_some_and(|s| s.contains("VmRSS:") || s.contains("Pid:")));
        }
    }

    #[test]
    fn parse_vm_rss_kib_handles_valid_malformed_and_missing_lines() {
        assert_eq!(parse_vm_rss_kib("Name:\tfoo\nVmRSS:\t   43210 kB\n"), Some(43_210));
        assert_eq!(parse_vm_rss_kib("VmRSS:\tbad\nVmRSS:\t512 kB\n"), Some(512));
        assert_eq!(parse_vm_rss_kib("VmSize:\t1024 kB\n"), None);
    }
}
