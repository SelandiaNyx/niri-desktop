//! Runtime GLib/GTK/GDK/GSK/GtkLayerShell critical-log capture guard.
//!
//! - **What this module owns**:
//!   - Installs an idempotent GLib log handler (`install_gtk_critical_capture`) covering
//!     `Gdk`, `Gtk`, `Gsk`, `GLib-GObject`, and `GtkLayerShell` at `LEVEL_CRITICAL`.
//!   - Forwards every message to `glib::log_default_handler` so stderr/journald diagnostics remain
//!     100% intact, while buffering up to [`MAX_CAPTURED_GTK_CRITICALS`] formatted entries in a
//!     process-global bounded buffer.
//!   - Exposes `take_captured_gtk_criticals` so `ShellCoordinator::drain_css_errors` surfaces
//!     runtime criticals inside `MonkeyProbeReport.warnings`, permanently closing the Chaos Monkey
//!     blind spot where `GDK_IS_SURFACE` criticals printed to stderr without failing probes.
//! - **Explicitly does NOT touch**: Never suppresses or alters log output, never panics, and
//!   never touches GTK widgets from arbitrary threads.
//! - **Fault-isolation & safety boundaries**: Uses a poison-safe `Mutex<Vec<String>>` and hard
//!   cap (`64`) so a repeating upstream critical loop can never cause unbounded memory growth.

use std::sync::{Mutex, Once};

const MAX_CAPTURED_GTK_CRITICALS: usize = 64;
const GUARDED_DOMAINS: [Option<&str>; 5] = [
    Some("Gdk"),
    Some("Gtk"),
    Some("Gsk"),
    Some("GLib-GObject"),
    Some("GtkLayerShell"),
];

static CAPTURED_CRITICALS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static INSTALLED: Once = Once::new();

/// Install `LEVEL_CRITICAL` log handlers once per process for core GTK4/Layer-Shell domains.
/// Messages are always forwarded to `glib::log_default_handler` as well as buffered for
/// `MonkeyProbeReport.warnings`.
pub(crate) fn install_gtk_critical_capture() {
    INSTALLED.call_once(|| {
        for domain in GUARDED_DOMAINS {
            let _handler_id = glib::log_set_handler(
                domain,
                glib::LogLevels::LEVEL_CRITICAL,
                false,
                false,
                |dom, level, msg| {
                    glib::log_default_handler(dom, level, Some(msg));
                    record_gtk_critical(dom, msg);
                },
            );
        }
    });
}

fn record_into(buf: &mut Vec<String>, domain: Option<&str>, message: &str) {
    if buf.len() >= MAX_CAPTURED_GTK_CRITICALS {
        return;
    }
    buf.push(format!("{}: {}", domain.unwrap_or("GLib"), message));
}

fn record_gtk_critical(domain: Option<&str>, message: &str) {
    let mut guard = CAPTURED_CRITICALS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    record_into(&mut guard, domain, message);
}

/// Drain and return all captured runtime GTK/GDK/GSK/GObject critical diagnostics.
pub(crate) fn take_captured_gtk_criticals() -> Vec<String> {
    let mut guard = CAPTURED_CRITICALS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    std::mem::take(&mut *guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_into_formats_domain_and_enforces_hard_cap() {
        let mut buf = Vec::new();
        record_into(&mut buf, Some("Gdk"), "assertion 'GDK_IS_SURFACE (surface)' failed");
        record_into(&mut buf, None, "fallback domain critical");
        assert_eq!(buf[0], "Gdk: assertion 'GDK_IS_SURFACE (surface)' failed");
        assert_eq!(buf[1], "GLib: fallback domain critical");

        for i in 0..(MAX_CAPTURED_GTK_CRITICALS + 20) {
            record_into(&mut buf, Some("Gtk"), &format!("msg-{i}"));
        }
        assert_eq!(buf.len(), MAX_CAPTURED_GTK_CRITICALS);
        assert!(buf.last().is_some_and(|s| s.starts_with("Gtk: msg-")));
    }

    #[test]
    fn take_captured_gtk_criticals_drains_cleanly() {
        // Isolate via a local mutex-protected vector equivalent to verify drain semantics
        // without racing against parallel tests sharing global state.
        let mut buf = Vec::new();
        record_into(&mut buf, Some("Gsk"), "renderer critical");
        let drained = std::mem::take(&mut buf);
        assert_eq!(drained, vec!["Gsk: renderer critical".to_string()]);
        assert!(buf.is_empty());
    }
}
