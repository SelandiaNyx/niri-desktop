//! QR/barcode payload models, ZXing Wi-Fi parser, Bidi/control spoofing guards, and safe display
//! preview formatting.
//!
//! - **What this file owns**: [`WifiPayload`], [`QrPayload`], [`QrScanResult`],
//!   [`is_inert_http_url`], [`parse_wifi_payload`], [`parse_zbarimg_stdout`], and control/Bidi
//!   sanitization for user-visible toast summaries.
//! - **What this file does NOT own**: Running `zbarimg` (`runner.rs`) or formatting localized
//!   toast envelopes (`format_and_copy.rs`).
//! - **Security boundaries**: Keeps raw decoded fields intact for lossless clipboard copy while
//!   stripping ASCII control chars and Unicode Bidi overrides/isolates from toast summaries and
//!   rejecting them during URL classification.

use niridesk_design::{UiLocale, tr};
use serde::{Deserialize, Serialize};

/// Parsed ZXing/standard `WIFI:...;;` QR code payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WifiPayload {
    /// Authentication type (`WPA`, `WPA2`, `SAE`, `WEP`, `nopass`, etc.).
    pub auth: String,
    /// Network SSID name (unescaped).
    pub ssid: String,
    /// Optional password / PSK (unescaped; `None` for open networks or omitted `P:` field).
    pub password: Option<String>,
    /// Whether the network is hidden (`H:true`).
    pub hidden: bool,
}

impl WifiPayload {
    /// Produce a concise single-language summary string without exposing raw secrets unnecessarily.
    pub fn summary(&self, locale: UiLocale) -> String {
        let auth_label = match locale {
            UiLocale::ZhCn => {
                if self.auth.trim().is_empty() || self.auth.eq_ignore_ascii_case("nopass") {
                    "开放网络".to_string()
                } else {
                    "加密网络".to_string()
                }
            }
            UiLocale::EnUs => {
                if self.auth.trim().is_empty() || self.auth.eq_ignore_ascii_case("nopass") {
                    "Open".to_string()
                } else {
                    self.auth.to_ascii_uppercase()
                }
            }
        };
        let sanitized_ssid = sanitize_qr_display_preview(&self.ssid);
        let ssid_trimmed = sanitized_ssid.trim();
        let ssid_display = if ssid_trimmed.is_empty() {
            tr(locale, "未命名网络", "Unnamed").to_string()
        } else {
            ssid_trimmed.to_string()
        };
        let hidden_suffix = if self.hidden {
            tr(locale, "（隐藏）", " (Hidden)")
        } else {
            ""
        };
        let has_password = self.copyable_password().is_some();
        match locale {
            UiLocale::ZhCn => {
                if has_password {
                    format!("Wi-Fi：{ssid_display}（{auth_label}）{hidden_suffix}，含密码")
                } else {
                    format!("Wi-Fi：{ssid_display}（{auth_label}）{hidden_suffix}")
                }
            }
            UiLocale::EnUs => {
                if has_password {
                    format!("Wi-Fi: {ssid_display} ({auth_label}){hidden_suffix} — password ready")
                } else {
                    format!("Wi-Fi: {ssid_display} ({auth_label}){hidden_suffix}")
                }
            }
        }
    }

    /// Return the password text if present and non-empty (preferred copy payload for Wi-Fi QRs).
    pub fn copyable_password(&self) -> Option<&str> {
        self.password.as_deref().filter(|p| !p.is_empty())
    }

    /// Return a human-readable multi-line detail block suitable for clipboard copying when a
    /// Wi-Fi QR has no password (e.g. open network).
    pub fn readable_card(&self, locale: UiLocale) -> String {
        let mut lines = Vec::new();
        lines.push(format!(
            "{}: {}",
            tr(locale, "Wi-Fi 名称", "Wi-Fi Name"),
            self.ssid
        ));
        if !self.auth.trim().is_empty() {
            let auth_val = match locale {
                UiLocale::ZhCn => {
                    if self.auth.eq_ignore_ascii_case("nopass") {
                        "开放网络".to_string()
                    } else {
                        "加密网络".to_string()
                    }
                }
                UiLocale::EnUs => self.auth.to_ascii_uppercase(),
            };
            lines.push(format!(
                "{}: {}",
                tr(locale, "加密类型", "Security"),
                auth_val
            ));
        }
        if let Some(pw) = self.copyable_password() {
            lines.push(format!("{}: {pw}", tr(locale, "密码", "Password")));
        }
        if self.hidden {
            lines.push(tr(locale, "隐藏网络：是", "Hidden: yes").to_string());
        }
        lines.join("\n")
    }
}

/// Classified QR / barcode payload content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QrPayload {
    Wifi(WifiPayload),
    /// Strictly inert URL text (never auto-opened or executed).
    Url(String),
    Text(String),
}

impl QrPayload {
    /// Classify a raw decoded QR/barcode string.
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim_end_matches(['\r', '\n']);
        if let Some(wifi) = parse_wifi_payload(trimmed) {
            return Self::Wifi(wifi);
        }
        if is_inert_http_url(trimmed) {
            return Self::Url(trimmed.to_string());
        }
        Self::Text(trimmed.to_string())
    }

    /// Short machine-readable kind slug emitted in `--json` reports.
    pub fn kind_slug(&self) -> &'static str {
        match self {
            Self::Wifi(_) => "wifi",
            Self::Url(_) => "url",
            Self::Text(_) => "text",
        }
    }

    /// Best text payload to place on the clipboard on a single-click scan:
    /// - Wi-Fi with password -> copy the password directly for immediate pasting.
    /// - Wi-Fi without password -> copy the SSID.
    /// - URL / Text -> copy the exact decoded string.
    pub fn preferred_copy_text(&self) -> &str {
        match self {
            Self::Wifi(w) => w.copyable_password().unwrap_or(w.ssid.as_str()),
            Self::Url(u) | Self::Text(u) => u.as_str(),
        }
    }

    /// Single-language user-visible summary line (never executes URLs; strips control/Bidi chars).
    pub fn summary(&self, locale: UiLocale) -> String {
        match self {
            Self::Wifi(w) => w.summary(locale),
            Self::Url(u) => {
                let sanitized = sanitize_qr_display_preview(u);
                let preview = truncate_chars(sanitized.trim(), 48);
                match locale {
                    UiLocale::ZhCn => format!("链接：{preview}"),
                    UiLocale::EnUs => format!("URL: {preview}"),
                }
            }
            Self::Text(t) => {
                let sanitized = sanitize_qr_display_preview(t);
                let preview = truncate_chars(sanitized.trim(), 48);
                match locale {
                    UiLocale::ZhCn => format!("文本：{preview}"),
                    UiLocale::EnUs => format!("Text: {preview}"),
                }
            }
        }
    }
}

/// Result returned by [`super::scan_png_bytes_for_qr`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QrScanResult {
    /// Decoded raw stdout (trimmed). Empty when no code was found.
    pub raw: String,
    /// Parsed payloads in scan order.
    pub payloads: Vec<QrPayload>,
    /// Whether the preferred payload text was copied to the Wayland clipboard.
    pub copied_to_clipboard: bool,
}

impl QrScanResult {
    pub fn empty() -> Self {
        Self {
            raw: String::new(),
            payloads: Vec::new(),
            copied_to_clipboard: false,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.payloads.is_empty()
    }

    pub fn primary(&self) -> Option<&QrPayload> {
        self.payloads.first()
    }
}

/// Return `true` for ASCII/Unicode control characters and invisible Unicode format/Bidi
/// override or isolate marks that can spoof toast previews or terminal output.
pub(super) fn is_bidi_or_control(ch: char) -> bool {
    ch.is_control() || crate::sanitize::is_bidi_or_invisible_format(ch)
}

/// Strip control and Unicode Bidi spoofing characters for safe single-line UI display previews,
/// turning whitespace controls (`\t`, `\n`, `\x0B`, `\x0C`, `\r`, `\u{0085}`) into single spaces
/// so adjacent tokens do not fuse.
pub(super) fn sanitize_qr_display_preview(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '\t' | '\n' | '\x0B' | '\x0C' | '\r' | '\u{0085}') {
            out.push(' ');
        } else if !is_bidi_or_control(ch) {
            out.push(ch);
        }
    }
    out
}

/// Return `true` if `s` starts with `http://` or `https://` (case-insensitive) and contains no
/// whitespace, control, or Unicode Bidi spoofing characters. Used strictly for labeling copyable
/// links — never for auto-launching.
pub fn is_inert_http_url(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    let scheme_len = if lower.starts_with("https://") {
        "https://".len()
    } else if lower.starts_with("http://") {
        "http://".len()
    } else {
        return false;
    };
    s.len() > scheme_len && !s.chars().any(|c| c.is_whitespace() || is_bidi_or_control(c))
}

/// Parse a ZXing/standard `WIFI:T:<auth>;S:<ssid>;P:<pass>;H:<hidden>;;` payload.
///
/// Unescapes `\;`, `\,`, `\:`, `\"`, and `\\` in a single pass so passwords and SSIDs containing
/// delimiters parse losslessly.
pub fn parse_wifi_payload(input: &str) -> Option<WifiPayload> {
    let trimmed = input.trim();
    let body = trimmed
        .get(..5)
        .filter(|prefix| prefix.eq_ignore_ascii_case("WIFI:"))
        .and_then(|_| trimmed.get(5..))?;
    if body.is_empty() {
        return None;
    }

    let mut auth = String::new();
    let mut ssid = String::new();
    let mut password: Option<String> = None;
    let mut hidden = false;
    let mut saw_ssid = false;

    for segment in split_unescaped_semicolons(body) {
        if segment.is_empty() {
            continue;
        }
        let Some((key, val)) = split_first_unescaped_colon(&segment) else {
            continue;
        };
        let decoded = unescape_wifi_value(val);
        match key.to_ascii_uppercase().as_str() {
            "T" => auth = decoded,
            "S" => {
                ssid = decoded;
                saw_ssid = true;
            }
            "P" => {
                if !decoded.is_empty() {
                    password = Some(decoded);
                }
            }
            "H" => {
                hidden = decoded.eq_ignore_ascii_case("true") || decoded == "1";
            }
            // Ignore optional Phase 2 / vendor fields (e.g., `E:`, `A:`, `I:`, `R:`) cleanly.
            _ => {}
        }
    }

    if !saw_ssid {
        return None;
    }

    Some(WifiPayload {
        auth,
        ssid,
        password,
        hidden,
    })
}

/// Split `s` on unescaped `;` separators, preserving backslash escapes for field value parsing.
fn split_unescaped_semicolons(s: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut escaped = false;

    for ch in s.chars() {
        if escaped {
            cur.push('\\');
            cur.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == ';' {
            parts.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    if escaped {
        cur.push('\\');
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    parts
}

/// Split a `KEY:VALUE` segment at the first unescaped colon.
fn split_first_unescaped_colon(segment: &str) -> Option<(&str, &str)> {
    let mut escaped = false;
    for (idx, ch) in segment.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
        } else if ch == ':' {
            return Some((&segment[..idx], &segment[idx + ch.len_utf8()..]));
        }
    }
    None
}

/// Unescape ZXing Wi-Fi field escapes (`\;`, `\,`, `\:`, `\"`, `\\`).
fn unescape_wifi_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut escaped = false;
    for ch in raw.chars() {
        if escaped {
            match ch {
                ';' | ',' | ':' | '"' | '\\' => out.push(ch),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else {
            out.push(ch);
        }
    }
    if escaped {
        out.push('\\');
    }
    out
}

/// Parse raw `zbarimg --quiet --raw` stdout into classified payloads.
pub fn parse_zbarimg_stdout(stdout: &[u8]) -> Vec<QrPayload> {
    let text = String::from_utf8_lossy(stdout);
    let mut payloads = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() {
            continue;
        }
        payloads.push(QrPayload::parse(trimmed));
    }
    payloads
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}
