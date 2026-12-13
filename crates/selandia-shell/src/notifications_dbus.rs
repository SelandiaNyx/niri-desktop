//! Native `org.freedesktop.Notifications` D-Bus server (`zbus` 6.6),
//! broken-markup/HTML sanitizer, and strict Freedesktop urgency hint normalizer.

use std::collections::HashMap;
use std::env;

use tokio::sync::{mpsc, oneshot};
use zbus::object_server::SignalEmitter;
use zbus::{Connection, OwnedVariant, Variant};

pub const NOTIFICATIONS_BUS_NAME: &str = "org.freedesktop.Notifications";
pub const NOTIFICATIONS_OBJECT_PATH: &str = "/org/freedesktop/Notifications";

/// Maximum characters persisted per notification summary/body to bound RAM & SQLite WAL growth
/// even under 10KB+ fuzz bursts.
pub const MAX_SUMMARY_CHARS: usize = 256;
pub const MAX_BODY_CHARS: usize = 2048;

/// Standard Freedesktop `NotificationClosed` reason codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum NotificationCloseReason {
    Expired = 1,
    DismissedByUser = 2,
    ClosedByCall = 3,
    Undefined = 4,
}

/// Sanitized incoming notification request forwarded from `zbus` onto the GTK main thread.
#[derive(Debug, Clone)]
pub struct IncomingDbusNotification {
    pub app_name: String,
    pub replaces_id: u32,
    pub sync_tag: Option<String>,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub category: String,
    pub desktop_entry: String,
    pub urgency: u8,
    pub actions: Vec<(String, String)>,
    pub expire_timeout_ms: i32,
}

/// Control messages sent from `org.freedesktop.Notifications` to the shell main loop.
pub enum DbusNotificationCommand {
    Notify {
        payload: Box<IncomingDbusNotification>,
        reply_tx: oneshot::Sender<u32>,
    },
    Close {
        id: u32,
        reply_tx: oneshot::Sender<bool>,
    },
}

/// Outbound D-Bus signals emitted from the shell UI back onto `org.freedesktop.Notifications`.
#[derive(Debug, Clone)]
pub enum OutboundNotificationSignal {
    Closed {
        id: u32,
        reason: NotificationCloseReason,
    },
    ActionInvoked {
        id: u32,
        action_key: String,
    },
}

/// Normalize the `urgency` hint according to the Desktop Notifications Spec & Selandia Nyx contract:
/// - Missing or wrong `Variant` type (anything other than D-Bus byte `y` / `Variant::U8`) -> Low (`0`).
/// - Byte `0` -> Low (`0`), `1` -> Normal (`1`), `2` -> Critical (`2`).
/// - Out-of-range byte `3..=255` -> Normal (`1`).
pub fn normalize_urgency_hint(hints: &HashMap<String, OwnedVariant>) -> u8 {
    let Some(raw) = hints.get("urgency") else {
        return 0;
    };
    match &**raw {
        Variant::U8(0) => 0,
        Variant::U8(1) => 1,
        Variant::U8(2) => 2,
        Variant::U8(3..=u8::MAX) => 1,
        _ => 0,
    }
}

/// Extract optional synchronous replacement key (`x-canonical-private-synchronous` or `synchronous`).
pub fn extract_sync_tag(hints: &HashMap<String, OwnedVariant>) -> Option<String> {
    for key in [
        "x-canonical-private-synchronous",
        "synchronous",
        "x-dunst-stack-tag",
    ] {
        if let Some(val) = hints.get(key)
            && let Variant::Str(s) = &**val
        {
            let trimmed = s.as_str().trim();
            if !trimmed.is_empty() {
                return Some(trimmed.chars().take(128).collect());
            }
        }
    }
    None
}

/// Extract optional `category` string hint.
pub fn extract_category_hint(hints: &HashMap<String, OwnedVariant>) -> String {
    if let Some(val) = hints.get("category")
        && let Variant::Str(s) = &**val
    {
        return sanitize_notification_text(s.as_str(), 64);
    }
    String::new()
}

/// Extract optional `desktop-entry` string hint for SwayNC-compatible rule matching.
pub fn extract_desktop_entry_hint(hints: &HashMap<String, OwnedVariant>) -> String {
    for key in ["desktop-entry", "desktop_entry"] {
        if let Some(val) = hints.get(key)
            && let Variant::Str(s) = &**val
        {
            let clean = sanitize_notification_text(s.as_str(), 128);
            if !clean.is_empty() {
                return clean;
            }
        }
    }
    String::new()
}

/// Pair `[action_key, localized_label, ...]` safely, ignoring any orphan trailing element
/// and sanitizing labels.
pub fn parse_dbus_actions(raw: &[String]) -> Vec<(String, String)> {
    let mut pairs = Vec::with_capacity(raw.len() / 2);
    let (pairs_slice, _) = raw.as_chunks::<2>();
    for [raw_key, raw_lbl] in pairs_slice {
        let key = raw_key.trim();
        if key.is_empty() {
            continue;
        }
        let clean_label = sanitize_notification_text(raw_lbl, 64);
        let fallback_label = if clean_label.is_empty() {
            key.chars().take(32).collect()
        } else {
            clean_label
        };
        pairs.push((key.chars().take(128).collect(), fallback_label));
        if pairs.len() >= 6 {
            break;
        }
    }
    pairs
}

/// Strip broken/unclosed HTML & Pango markup tags (`<b>`, `<span ...>`, `<script>...</script>`),
/// decode XML entities (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, `&#...;`), strip NUL and
/// bidi override codepoints, and clamp to `max_chars` clean plain-text characters.
///
/// Rendering the returned string with `GtkLabel::set_text` (`use_markup = false`) guarantees
/// **zero** `Gtk-WARNING` / `Pango-WARNING` markup errors on arbitrary fuzzed inputs.
pub fn sanitize_notification_text(raw: &str, max_chars: usize) -> String {
    if raw.is_empty() || max_chars == 0 {
        return String::new();
    }

    let mut out = String::with_capacity(raw.len().min(max_chars * 4));
    let mut char_count = 0usize;
    let mut chars = raw.chars().peekable();

    while let Some(ch) = chars.next() {
        if char_count >= max_chars {
            break;
        }

        if is_forbidden_control_or_bidi(ch) {
            continue;
        }

        if ch == '<' {
            // Check whether `<` begins an HTML/Pango tag (`<tag...`, `</tag...`, `<!...`, `<?...`).
            if let Some(&next_ch) = chars.peek()
                && (next_ch.is_ascii_alphabetic()
                    || next_ch == '/'
                    || next_ch == '!'
                    || next_ch == '?')
            {
                let mut tag_name = String::with_capacity(12);
                let mut in_tag_name = true;
                let mut closed = false;
                let mut consumed_inside = String::new();

                for inner in chars.by_ref() {
                    if inner == '>' {
                        closed = true;
                        break;
                    }
                    if in_tag_name {
                        if inner.is_ascii_alphanumeric() || inner == '/' {
                            if tag_name.len() < 16 {
                                tag_name.push(inner.to_ascii_lowercase());
                            }
                        } else {
                            in_tag_name = false;
                        }
                    }
                    if consumed_inside.len() < 256 {
                        consumed_inside.push(inner);
                    }
                }

                // Convert `<br>` / `<br/>` into a clean newline.
                if closed && (tag_name == "br" || tag_name == "br/") && !out.ends_with('\n') {
                    out.push('\n');
                    char_count += 1;
                } else if !closed {
                    // Unclosed broken tag like `<b>unclosed` or `<markup attr="unterminated>broken`:
                    // drop the broken tag opener up to whitespace, keep any trailing human text safely!
                    if let Some((_broken_head, rest)) = consumed_inside.split_once(char::is_whitespace)
                    {
                        let cleaned_rest = decode_entities_and_clean(rest, max_chars - char_count);
                        char_count += cleaned_rest.chars().count();
                        out.push_str(&cleaned_rest);
                    }
                }
                continue;
            }
        }

        if ch == '&' {
            let mut entity = String::with_capacity(10);
            let mut found_semi = false;
            while let Some(&pk) = chars.peek() {
                if pk == ';' {
                    chars.next();
                    found_semi = true;
                    break;
                }
                if pk.is_whitespace() || pk == '<' || pk == '&' || entity.len() >= 10 {
                    break;
                }
                entity.push(pk);
                chars.next();
            }

            if found_semi && let Some(decoded) = decode_xml_entity(&entity) {
                if !is_forbidden_control_or_bidi(decoded) {
                    out.push(decoded);
                    char_count += 1;
                }
                continue;
            }

            // Unknown or unterminated `&...` entity -> emit literal `&` + scanned chars (+ `;` if consumed) safely.
            out.push('&');
            char_count += 1;
            for ec in entity.chars() {
                if char_count >= max_chars {
                    break;
                }
                if !is_forbidden_control_or_bidi(ec) {
                    out.push(ec);
                    char_count += 1;
                }
            }
            if found_semi && char_count < max_chars {
                out.push(';');
                char_count += 1;
            }
            continue;
        }

        out.push(ch);
        char_count += 1;
    }

    out.trim().to_string()
}

fn decode_entities_and_clean(fragment: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    for c in fragment.chars() {
        if count >= max_chars {
            break;
        }
        if !is_forbidden_control_or_bidi(c) && c != '<' && c != '>' {
            out.push(c);
            count += 1;
        }
    }
    out
}

fn decode_xml_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            u32::from_str_radix(&entity[2..], 16)
                .ok()
                .and_then(char::from_u32)
        }
        _ if entity.starts_with('#') => entity[1..].parse::<u32>().ok().and_then(char::from_u32),
        _ => None,
    }
}

fn is_forbidden_control_or_bidi(ch: char) -> bool {
    if ch == '\0' {
        return true;
    }
    if ch.is_control() && !matches!(ch, '\n' | '\t') {
        return true;
    }
    matches!(
        ch,
        '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}'
    )
}

/// D-Bus object served at `/org/freedesktop/Notifications`.
pub struct NotificationsDbusObject {
    cmd_tx: mpsc::UnboundedSender<DbusNotificationCommand>,
}

impl NotificationsDbusObject {
    pub fn new(cmd_tx: mpsc::UnboundedSender<DbusNotificationCommand>) -> Self {
        Self { cmd_tx }
    }
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl NotificationsDbusObject {
    async fn get_capabilities(&self) -> Vec<String> {
        vec![
            "actions".to_string(),
            "action-icons".to_string(),
            "body".to_string(),
            "body-hyperlinks".to_string(),
            "body-markup".to_string(),
            "icon-static".to_string(),
            "persistence".to_string(),
        ]
    }

    async fn get_server_information(&self) -> (String, String, String, String) {
        (
            "selandia-shell".to_string(),
            "SelandiaNyx".to_string(),
            env!("CARGO_PKG_VERSION").to_string(),
            "1.2".to_string(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        app_name: &str,
        replaces_id: u32,
        app_icon: &str,
        summary: &str,
        body: &str,
        actions: Vec<String>,
        hints: HashMap<String, OwnedVariant>,
        expire_timeout: i32,
    ) -> zbus::fdo::Result<u32> {
        let urgency = normalize_urgency_hint(&hints);
        let sync_tag = extract_sync_tag(&hints);
        let category = extract_category_hint(&hints);
        let desktop_entry = extract_desktop_entry_hint(&hints);
        let clean_app = sanitize_notification_text(app_name, 64);
        let clean_icon = sanitize_notification_text(app_icon, 128);
        let clean_summary = sanitize_notification_text(summary, MAX_SUMMARY_CHARS);
        let clean_body = sanitize_notification_text(body, MAX_BODY_CHARS);
        let action_pairs = parse_dbus_actions(&actions);

        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(DbusNotificationCommand::Notify {
                payload: Box::new(IncomingDbusNotification {
                    app_name: clean_app,
                    replaces_id,
                    sync_tag,
                    app_icon: clean_icon,
                    summary: clean_summary,
                    body: clean_body,
                    category,
                    desktop_entry,
                    urgency,
                    actions: action_pairs,
                    expire_timeout_ms: expire_timeout,
                }),
                reply_tx,
            })
            .map_err(|_| zbus::fdo::Error::Failed("notification shell loop closed".into()))?;

        reply_rx
            .await
            .map_err(|_| zbus::fdo::Error::Failed("notification ID reply dropped".into()))
    }

    async fn close_notification(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        id: u32,
    ) -> zbus::fdo::Result<()> {
        let (reply_tx, reply_rx) = oneshot::channel();
        let _ = self.cmd_tx.send(DbusNotificationCommand::Close { id, reply_tx });
        if reply_rx.await.unwrap_or(false) {
            let _ = Self::notification_closed(
                &emitter,
                id,
                NotificationCloseReason::ClosedByCall as u32,
            )
            .await;
        }
        Ok(())
    }

    #[zbus(signal)]
    pub async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    pub async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

/// Spawn the `org.freedesktop.Notifications` D-Bus service on the active session bus
/// (gracefully degrading if D-Bus session bus is absent or owned by another service in non-replace mode).
pub async fn spawn_notifications_dbus_server(
    cmd_tx: mpsc::UnboundedSender<DbusNotificationCommand>,
    mut signal_rx: mpsc::UnboundedReceiver<OutboundNotificationSignal>,
) -> Option<Connection> {
    if env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        tracing::info!("DBUS_SESSION_BUS_ADDRESS unset; skipping org.freedesktop.Notifications registration");
        return None;
    }

    let iface = NotificationsDbusObject::new(cmd_tx);
    let conn = match zbus::connection::Builder::session()
        .name(NOTIFICATIONS_BUS_NAME)
        .serve_at(NOTIFICATIONS_OBJECT_PATH, iface)
        .build()
        .await
    {
        Ok(c) => c,
        Err(err) => {
            tracing::warn!(
                ?err,
                "org.freedesktop.Notifications unavailable or already owned on session bus"
            );
            return None;
        }
    };

    let sig_conn = conn.clone();
    tokio::spawn(async move {
        while let Some(sig) = signal_rx.recv().await {
            let Ok(iface_ref) = sig_conn
                .object_server()
                .interface::<_, NotificationsDbusObject>(NOTIFICATIONS_OBJECT_PATH)
                .await
            else {
                continue;
            };
            let emitter = iface_ref.signal_emitter();
            match sig {
                OutboundNotificationSignal::Closed { id, reason } => {
                    let _ =
                        NotificationsDbusObject::notification_closed(emitter, id, reason as u32)
                            .await;
                }
                OutboundNotificationSignal::ActionInvoked { id, action_key } => {
                    let _ =
                        NotificationsDbusObject::action_invoked(emitter, id, &action_key).await;
                }
            }
        }
    });

    Some(conn)
}

#[cfg(test)]
mod tests {
    use zbus::Str;

    use super::*;

    #[test]
    fn normalizes_urgency_hints_strictly_per_contract() {
        let empty = HashMap::new();
        assert_eq!(normalize_urgency_hint(&empty), 0, "missing -> Low 0");

        let make_map = |v: Variant<'static>| -> HashMap<String, OwnedVariant> {
            let mut m = HashMap::new();
            m.insert("urgency".to_string(), OwnedVariant::try_from(v).unwrap());
            m
        };

        assert_eq!(normalize_urgency_hint(&make_map(Variant::U8(0))), 0);
        assert_eq!(normalize_urgency_hint(&make_map(Variant::U8(1))), 1);
        assert_eq!(normalize_urgency_hint(&make_map(Variant::U8(2))), 2);
        assert_eq!(
            normalize_urgency_hint(&make_map(Variant::U8(3))),
            1,
            "byte 3 -> Normal 1"
        );
        assert_eq!(
            normalize_urgency_hint(&make_map(Variant::U8(255))),
            1,
            "byte 255 -> Normal 1"
        );

        // Wrong Variant types MUST normalize to Low 0 without panicking
        assert_eq!(normalize_urgency_hint(&make_map(Variant::Bool(true))), 0);
        assert_eq!(normalize_urgency_hint(&make_map(Variant::I32(2))), 0);
        assert_eq!(
            normalize_urgency_hint(&make_map(Variant::Str(Str::from_static("critical")))),
            0
        );
    }

    #[test]
    fn sanitizes_broken_pango_markup_bidi_nul_and_10kb_cjk_emoji_cleanly() {
        assert_eq!(sanitize_notification_text("", 256), "");
        assert_eq!(
            sanitize_notification_text("<b>Hello &amp; World</b>", 256),
            "Hello & World"
        );
        assert_eq!(
            sanitize_notification_text("Line 1<br/>Line 2", 256),
            "Line 1\nLine 2"
        );

        // Unclosed broken Pango/XML tags from Monkey Stage 3
        let toxic =
            "<b>unclosed<&<span foreground='bad'>夜序猫娘通知洪泛测试🧪👨‍👩‍👧‍👦\u{202e}<script>x</script></i>";
        let clean = sanitize_notification_text(toxic, 256);
        assert!(clean.contains("夜序猫娘通知洪泛测试"));
        assert!(!clean.contains('\u{202e}'), "bidi override must be stripped");
        assert!(!clean.contains("<b>"));
        assert!(!clean.contains("<script>"));

        let unterminated = "<markup attr=\"unterminated>broken &amp; &unknown; entity</bad>";
        let clean2 = sanitize_notification_text(unterminated, 256);
        assert!(clean2.contains("broken & &unknown; entity"));

        // Odd action array safety
        let actions = parse_dbus_actions(&[
            "default".to_string(),
            "打开 &amp; <b>查看</b>".to_string(),
            "orphan_trailing_key".to_string(),
        ]);
        assert_eq!(
            actions,
            vec![("default".to_string(), "打开 & 查看".to_string())]
        );
    }
}
