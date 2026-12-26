//! Runtime introspection, surface open-state predicates, CSS/GTK error draining, and
//! `MonkeyProbeReport` assembly for `ShellCoordinator`.
//!
//! Responsibilities:
//! - Drain captured CSS parsing errors and GLib/GTK runtime criticals into `model.gtk_warnings`.
//! - Expose cheap open-state predicates for every spatial surface and floating rail island.
//! - Rate-limit wireless battery refresh dispatches and mirror open surfaces onto the IPC snapshot.
//! - Enumerate mapped surface namespaces, count live GTK4 widgets, and assemble `MonkeyProbeReport`.
//!
//! Non-responsibilities:
//! - Does not mutate layer-shell visibility or input regions (`surfaces_lifecycle`).
//! - Does not own surface construction (`bootstrap`) or IPC request dispatch (`ipc_dispatch`).

use std::time::{Duration, Instant};

use niridesk_ipc::MonkeyProbeReport;
use niridesk_sys::ProcessHealth;

use super::{ShellCoordinator, gtk_log_guard};
use crate::state::BackendCommand;
use crate::surfaces::count_real_widgets;

const MAX_GTK_WARNINGS: usize = 256;

/// Return `true` when `key` identifies one of the 5 floating Spatial Rail islands.
#[inline]
pub(super) fn is_rail_surface_key(key: &str) -> bool {
    matches!(
        key,
        "niridesk-rail"
            | "niridesk-rail-apps"
            | "niridesk-rail-center"
            | "niridesk-rail-telemetry"
            | "niridesk-rail-end"
    )
}

/// Decide whether a wireless battery refresh should be dispatched given ephemerality and throttle.
#[inline]
fn should_refresh_wireless(
    last_refresh: Option<Instant>,
    min_interval: Duration,
    ephemeral: bool,
) -> bool {
    !ephemeral && last_refresh.is_none_or(|t| t.elapsed() >= min_interval)
}

/// Pure assembler turning sampled process health, warnings, and surface metrics into a probe report.
fn assemble_monkey_report(
    warnings: &[String],
    health: ProcessHealth,
    mapped_surfaces: Vec<String>,
    widget_count: u32,
    dispatch_latency_us: u64,
) -> MonkeyProbeReport {
    MonkeyProbeReport {
        ok: warnings.is_empty(),
        rss_kib: health.rss_kib,
        open_fds: health.open_fds,
        mapped_surfaces,
        widget_count,
        last_dispatch_latency_us: dispatch_latency_us,
        dropped_frames: 0,
        warnings: warnings.to_vec(),
    }
}

impl ShellCoordinator {
    pub(super) fn drain_css_errors(&mut self) {
        let mut errs = self.css_errors.borrow_mut();
        if !errs.is_empty() {
            let remaining = MAX_GTK_WARNINGS.saturating_sub(self.model.gtk_warnings.len());
            if remaining > 0 {
                self.model.gtk_warnings.extend(errs.drain(..).take(remaining));
            } else {
                errs.clear();
            }
        }
        drop(errs);
        let runtime_criticals = gtk_log_guard::take_captured_gtk_criticals();
        if !runtime_criticals.is_empty() {
            let remaining = MAX_GTK_WARNINGS.saturating_sub(self.model.gtk_warnings.len());
            if remaining > 0 {
                self.model
                    .gtk_warnings
                    .extend(runtime_criticals.into_iter().take(remaining));
            }
        }
    }

    #[inline]
    pub fn is_rail_open(&self) -> bool {
        self.model.snapshot.rail_visible
    }

    #[inline]
    pub fn is_quick_deck_open(&self) -> bool {
        self.open_interactive.contains("niridesk-deck")
    }

    #[inline]
    pub fn is_dynamic_island_open(&self) -> bool {
        self.open_interactive.contains("niridesk-island")
    }

    #[inline]
    pub fn is_omniray_open(&self) -> bool {
        self.open_interactive.contains("niridesk-omniray")
    }

    #[inline]
    pub fn is_notif_drawer_open(&self) -> bool {
        self.open_interactive.contains("niridesk-notifications")
    }

    #[inline]
    pub fn is_ai_drawer_open(&self) -> bool {
        self.open_interactive.contains("niridesk-ai")
    }

    #[inline]
    pub fn is_power_open(&self) -> bool {
        self.open_interactive.contains("niridesk-power")
    }

    #[inline]
    pub fn is_polkit_open(&self) -> bool {
        self.open_interactive.contains("niridesk-polkit") && self.polkit.is_open()
    }

    #[inline]
    pub fn is_passkey_open(&self) -> bool {
        self.open_interactive.contains("niridesk-passkey") && self.passkey.is_open()
    }

    pub(super) fn is_surface_key_open(&self, key: &str) -> bool {
        if is_rail_surface_key(key) {
            return self.is_rail_open() && self.rail.island_should_be_visible(key);
        }
        match key {
            "niridesk-deck" => self.is_quick_deck_open(),
            "niridesk-island" => self.is_dynamic_island_open(),
            "niridesk-omniray" => self.is_omniray_open(),
            "niridesk-notifications" => self.is_notif_drawer_open(),
            "niridesk-ai" => self.is_ai_drawer_open(),
            "niridesk-power" => self.is_power_open(),
            "niridesk-polkit" => self.is_polkit_open(),
            "niridesk-passkey" => self.is_passkey_open(),
            _ => false,
        }
    }

    pub(super) fn maybe_refresh_wireless_batteries(&mut self, min_interval: Duration) {
        if should_refresh_wireless(self.last_wireless_refresh, min_interval, self.model.ephemeral) {
            self.last_wireless_refresh = Some(Instant::now());
            self.backend.send(BackendCommand::RefreshWirelessBatteries);
        }
    }

    pub(super) fn sync_snapshot_surfaces(&mut self) {
        self.model.refresh_uptime();
        self.model.snapshot.open_surfaces = self.open_interactive.iter().cloned().collect();
    }

    /// Return namespaces of all currently mapped/open spatial surfaces (including all 5 floating rail islands).
    pub fn mapped_surface_namespaces(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.open_interactive.len() + 7);
        if self.is_rail_open() {
            for (key, _win) in self.rail.keyed_windows() {
                if self.rail.island_should_be_visible(key) {
                    out.push(key.to_string());
                }
            }
        }
        out.extend(self.open_interactive.iter().cloned());
        if self.osd.is_active() {
            out.push("niridesk-osd".to_string());
        }
        if self.toast.is_active() {
            out.push("niridesk-toast".to_string());
        }
        out
    }

    /// Count active GTK4 widgets across currently open/mapped spatial surfaces.
    pub fn mapped_widget_count(&self) -> u32 {
        let mut total = 0u32;
        if self.is_rail_open() {
            total = total.saturating_add(self.rail.widget_count());
        }
        if self.is_quick_deck_open() {
            total = total.saturating_add(count_real_widgets(&self.quick_deck.window));
        }
        if self.is_dynamic_island_open() {
            total = total.saturating_add(count_real_widgets(&self.dynamic_island.window));
        }
        if self.is_omniray_open() {
            total = total.saturating_add(count_real_widgets(&self.omniray.window));
        }
        if self.is_notif_drawer_open() {
            total = total.saturating_add(count_real_widgets(&self.notif_drawer.window));
        }
        if self.is_ai_drawer_open() {
            total = total.saturating_add(count_real_widgets(&self.ai_drawer.window));
        }
        if self.is_power_open() {
            total = total.saturating_add(count_real_widgets(&self.power.window));
        }
        if self.is_polkit_open() {
            total = total.saturating_add(count_real_widgets(&self.polkit.window));
        }
        if self.is_passkey_open() {
            total = total.saturating_add(count_real_widgets(&self.passkey.window));
        }
        if self.osd.is_active() {
            total = total.saturating_add(count_real_widgets(&self.osd.window));
        }
        if self.toast.is_active() {
            total = total.saturating_add(count_real_widgets(&self.toast.window));
        }
        if self.studio_logical_open {
            total = total.saturating_add(64);
        }
        total
    }

    /// Assemble a live `MonkeyProbeReport` combining `/proc/self` health, widget tree counts,
    /// and any collected GTK CSS warnings.
    pub fn build_monkey_report(&mut self, dispatch_latency_us: u64) -> MonkeyProbeReport {
        self.drain_css_errors();
        let health = ProcessHealth::sample_self().unwrap_or(ProcessHealth {
            pid: std::process::id(),
            rss_kib: 0,
            threads: 1,
            open_fds: 0,
        });
        assemble_monkey_report(
            &self.model.gtk_warnings,
            health,
            self.mapped_surface_namespaces(),
            self.mapped_widget_count(),
            dispatch_latency_us,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_rail_surface_key_matches_only_five_rail_islands() {
        for key in [
            "niridesk-rail",
            "niridesk-rail-apps",
            "niridesk-rail-center",
            "niridesk-rail-telemetry",
            "niridesk-rail-end",
        ] {
            assert!(is_rail_surface_key(key), "expected {key} to be a rail key");
        }
        for key in [
            "niridesk-deck",
            "niridesk-island",
            "niridesk-omniray",
            "niridesk-rail-unknown",
        ] {
            assert!(
                !is_rail_surface_key(key),
                "expected {key} not to be a rail key"
            );
        }
    }

    #[test]
    fn should_refresh_wireless_respects_ephemeral_and_interval() {
        let interval = Duration::from_secs(10);
        assert!(should_refresh_wireless(None, interval, false));
        assert!(!should_refresh_wireless(None, interval, true));

        let just_now = Some(Instant::now());
        assert!(!should_refresh_wireless(just_now, interval, false));

        let expired = Instant::now().checked_sub(Duration::from_secs(15));
        assert!(should_refresh_wireless(expired, interval, false));
    }

    #[test]
    fn assemble_monkey_report_marks_ok_only_without_warnings() {
        let health = ProcessHealth {
            pid: 42,
            rss_kib: 12_345,
            threads: 4,
            open_fds: 19,
        };
        let clean = assemble_monkey_report(
            &[],
            health,
            vec!["niridesk-rail".to_string()],
            88,
            250,
        );
        assert!(clean.ok);
        assert_eq!(clean.rss_kib, 12_345);
        assert_eq!(clean.open_fds, 19);
        assert_eq!(clean.widget_count, 88);
        assert_eq!(clean.last_dispatch_latency_us, 250);
        assert_eq!(clean.mapped_surfaces, vec!["niridesk-rail"]);

        let warned = assemble_monkey_report(
            &["css warn".to_string()],
            health,
            Vec::new(),
            0,
            10,
        );
        assert!(!warned.ok);
        assert_eq!(warned.warnings, vec!["css warn"]);
    }
}
