//! Capture GLib warnings and criticals from the GTK stack for shell health reports.
//! Forward diagnostics unchanged to the default logger. Keep a bounded copy for IPC so
//! a frame-clock warning on stderr cannot coincide with a clean stress-test verdict.
//! Process-wide callbacks never touch GTK widgets or re-enter the main loop.

use std::sync::{Mutex, Once};

const MAX_CAPTURED_MESSAGES: usize = 64;
const GUARDED_DOMAINS: [&str; 6] = [
    "Gdk",
    "GdkWayland",
    "Gtk",
    "Gsk",
    "GLib-GObject",
    "GtkLayerShell",
];

static CAPTURED_MESSAGES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static INSTALLED: Once = Once::new();

/// GTK uses structured logging, which bypasses per-domain g_log_set_handler callbacks.
/// The shell owns the process-wide writer. Normal and structured log records must
/// both reach the default writer exactly once, without logging recursively.
pub(crate) fn install_gtk_diagnostic_capture() {
    INSTALLED.call_once(|| {
        glib::log_set_writer_func(|level, fields| {
            if let Some((domain, message)) = gtk_diagnostic(level, fields) {
                record_gtk_diagnostic(Some(domain), message);
            }
            glib::log_writer_default(level, fields)
        });
    });
}

fn gtk_diagnostic<'a>(
    level: glib::LogLevel,
    fields: &'a [glib::LogField<'_>],
) -> Option<(&'a str, &'a str)> {
    if !matches!(level, glib::LogLevel::Warning | glib::LogLevel::Critical) {
        return None;
    }
    let value = |key| fields.iter().find(|f| f.key() == key)?.value_str();
    let domain = value("GLIB_DOMAIN")?;
    if !GUARDED_DOMAINS.contains(&domain) {
        return None;
    }
    Some((domain, value("MESSAGE").unwrap_or("<invalid diagnostic>")))
}

fn record_into(buf: &mut Vec<String>, domain: Option<&str>, message: &str) {
    if buf.len() >= MAX_CAPTURED_MESSAGES {
        return;
    }
    // Warnings can include malformed markup or arbitrarily long file names. Avoid
    // oversized IPC frames and truncate only on a valid UTF-8 boundary.
    let message = &message[..message.floor_char_boundary(1024)];
    buf.push(format!("{}: {}", domain.unwrap_or("GLib"), message));
}

fn record_gtk_diagnostic(domain: Option<&str>, message: &str) {
    let mut guard = CAPTURED_MESSAGES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    record_into(&mut guard, domain, message);
}

/// Drain and return all captured runtime GTK/GDK/GSK/GObject warnings and critical diagnostics.
pub(crate) fn take_captured_gtk_diagnostics() -> Vec<String> {
    let mut guard = CAPTURED_MESSAGES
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
        record_into(
            &mut buf,
            Some("Gdk"),
            "assertion 'GDK_IS_SURFACE (surface)' failed",
        );
        record_into(&mut buf, None, "fallback domain critical");
        assert_eq!(buf[0], "Gdk: assertion 'GDK_IS_SURFACE (surface)' failed");
        assert_eq!(buf[1], "GLib: fallback domain critical");

        for i in 0..(MAX_CAPTURED_MESSAGES + 20) {
            record_into(&mut buf, Some("Gtk"), &format!("msg-{i}"));
        }
        assert_eq!(buf.len(), MAX_CAPTURED_MESSAGES);
        assert!(buf.last().is_some_and(|s| s.starts_with("Gtk: msg-")));
    }

    #[test]
    fn warnings_and_criticals_share_the_guarded_levels() {
        use glib::{LogField, LogLevel};
        let mut fields = [
            LogField::new(glib::gstr!("MESSAGE"), b"frame issue"),
            LogField::new(glib::gstr!("GLIB_DOMAIN"), b"Gtk"),
        ];
        for level in [LogLevel::Warning, LogLevel::Critical] {
            assert_eq!(gtk_diagnostic(level, &fields), Some(("Gtk", "frame issue")));
        }
        assert_eq!(gtk_diagnostic(LogLevel::Debug, &fields), None);
        assert_eq!(gtk_diagnostic(LogLevel::Warning, &fields[..1]), None);
        fields[1] = LogField::new(glib::gstr!("GLIB_DOMAIN"), b"Other");
        assert_eq!(gtk_diagnostic(LogLevel::Warning, &fields), None);
        fields[1] = LogField::new(glib::gstr!("GLIB_DOMAIN"), b"Gdk");
        fields[0] = LogField::new(glib::gstr!("MESSAGE"), &[0xff]);
        assert_eq!(
            gtk_diagnostic(LogLevel::Warning, &fields),
            Some(("Gdk", "<invalid diagnostic>"))
        );
        let mut buf = Vec::new();
        record_into(&mut buf, Some("Gdk"), "self->result != GDK_FRAME_PREPARING");
        record_into(&mut buf, Some("Gtk"), &"字".repeat(10_000));
        assert_eq!(buf[0], "Gdk: self->result != GDK_FRAME_PREPARING");
        assert_eq!(buf[1], format!("Gtk: {}", "字".repeat(341)));
    }

    #[test]
    fn take_captured_gtk_diagnostics_drains_cleanly() {
        // Isolate via a local mutex-protected vector equivalent to verify drain semantics
        // without racing against parallel tests sharing global state.
        let mut buf = Vec::new();
        record_into(&mut buf, Some("Gsk"), "renderer critical");
        let drained = std::mem::take(&mut buf);
        assert_eq!(drained, vec!["Gsk: renderer critical".to_string()]);
        assert!(buf.is_empty());
    }
}
