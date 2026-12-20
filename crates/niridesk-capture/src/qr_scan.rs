//! Offline QR code and barcode scanner via on-demand `zbarimg` subprocess (`--quiet --raw
//! --nodbus`) with strict process-group isolation, bounded timeout/output, and zero new crates.
//!
//! Responsibilities:
//! - Locate `zbarimg` in `$PATH` dynamically (`PATH=/nonexistent` safe; zero `libzbar` hard-link).
//! - Execute `zbarimg` with `env_clear()`, minimal safe env (`LC_ALL=C`), `process_group(0)`,
//!   strict `<= 3s` timeout, `libc::kill(-pid, SIGKILL)` + `wait()` cleanup (zero zombies), and
//!   bounded `<= 64 KiB` stdout capture.
//! - Persist input PNG bytes strictly via an RAII `O_CREAT | O_EXCL | 0o600` temp file under
//!   `$XDG_RUNTIME_DIR` (fallback: `std::env::temp_dir()`), always deleted on drop.
//! - Parse standard `WIFI:T:<auth>;S:<ssid>;P:<pass>;H:<hidden>;;` payloads (with full ZXing
//!   backslash unescaping), classify `http(s)://` URLs and plain text, and copy safely to the
//!   Wayland clipboard.
//!
//! Non-responsibilities & Security Boundaries:
//! - NEVER executes, opens, or navigates to decoded URLs.
//! - NEVER hardcodes host binary paths or installs system packages.
//! - NEVER logs decoded Wi-Fi passwords or secret QR payloads.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use niridesk_design::{UiLocale, tr};
use serde::{Deserialize, Serialize};

use crate::error::CaptureError;
use crate::output::{copy_text_to_clipboard, find_command_in_path};

/// Strict upper bound on `zbarimg` runtime (prevents pathological images from hanging the UI).
pub const QR_SCAN_TIMEOUT: Duration = Duration::from_secs(3);

/// Strict upper bound on captured `zbarimg` stdout bytes (`64 KiB`).
pub const MAX_QR_STDOUT_BYTES: usize = 64 * 1024;

/// Strict upper bound on captured `zbarimg` stderr bytes (`16 KiB`).
const MAX_QR_STDERR_BYTES: usize = 16 * 1024;

/// `zbarimg` exit code indicating the image decoded cleanly with zero barcodes present.
const ZBAR_EXIT_NO_CODES: i32 = 4;

static QR_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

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
        let ssid_display = if self.ssid.is_empty() {
            tr(locale, "未命名网络", "Unnamed").to_string()
        } else {
            self.ssid.clone()
        };
        let hidden_suffix = if self.hidden {
            tr(locale, "（隐藏）", " (Hidden)")
        } else {
            ""
        };
        match locale {
            UiLocale::ZhCn => {
                if self.password.is_some() {
                    format!("Wi-Fi：{ssid_display}（{auth_label}）{hidden_suffix}，含密码")
                } else {
                    format!("Wi-Fi：{ssid_display}（{auth_label}）{hidden_suffix}")
                }
            }
            UiLocale::EnUs => {
                if self.password.is_some() {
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

    /// Single-language user-visible summary line (never executes URLs).
    pub fn summary(&self, locale: UiLocale) -> String {
        match self {
            Self::Wifi(w) => w.summary(locale),
            Self::Url(u) => {
                let preview = truncate_chars(u, 48);
                match locale {
                    UiLocale::ZhCn => format!("链接：{preview}"),
                    UiLocale::EnUs => format!("URL: {preview}"),
                }
            }
            Self::Text(t) => {
                let single_line = t.replace(['\r', '\n'], " ");
                let preview = truncate_chars(single_line.trim(), 48);
                match locale {
                    UiLocale::ZhCn => format!("文本：{preview}"),
                    UiLocale::EnUs => format!("Text: {preview}"),
                }
            }
        }
    }
}

/// Result returned by [`scan_png_bytes_for_qr`].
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

/// Return `true` if `s` starts with `http://` or `https://` (case-insensitive) and contains no
/// ASCII whitespace. Used strictly for labeling copyable links — never for auto-launching.
pub fn is_inert_http_url(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && s.len() > "https://".len()
        && !s.chars().any(char::is_whitespace)
}

/// Parse a ZXing/standard `WIFI:T:<auth>;S:<ssid>;P:<pass>;H:<hidden>;;` payload.
///
/// Unescapes `\;`, `\,`, `\:`, `\"`, and `\\` in a single pass so passwords and SSIDs containing
/// delimiters parse losslessly.
pub fn parse_wifi_payload(input: &str) -> Option<WifiPayload> {
    let trimmed = input.trim();
    if trimmed.len() < 6 || !trimmed[..5].eq_ignore_ascii_case("WIFI:") {
        return None;
    }
    let body = &trimmed[5..];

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
            return Some((&segment[..idx], &segment[idx + 1..]));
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

/// RAII guard for a private `0600` temp PNG file passed to `zbarimg`.
struct TempPngGuard {
    path: PathBuf,
}

impl TempPngGuard {
    fn create(bytes: &[u8]) -> Result<Self, CaptureError> {
        let base_dir = env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(env::temp_dir);

        let seq = QR_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = base_dir.join(format!(
            ".niridesk-capture-qr-{}-{seq}-{nanos:x}.png",
            std::process::id()
        ));

        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        if let Err(err) = file.write_all(bytes).and_then(|()| file.flush()) {
            let _ = fs::remove_file(&path);
            return Err(CaptureError::Io(err));
        }

        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempPngGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Kill the entire isolated subprocess group and reap the child to guarantee zero zombies.
fn kill_process_group_and_reap(child: &mut Child) {
    let pid = child.id() as libc::pid_t;
    if pid > 0 {
        // SAFETY: Child was spawned with `.process_group(0)`, so `-pid` targets only the isolated
        // subprocess group (the child plus any descendants holding stdout/stderr pipes open).
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Adaptive poll interval for waiting on the isolated `zbarimg` worker subprocess.
///
/// Fast QR codes resolve within tens of milliseconds, while pathological 4K images drop to a
/// lower wake rate (`25ms`) to avoid unnecessary polling CPU. Always invoke from a worker thread
/// (`gio::spawn_blocking`), never from the GTK main loop.
pub(crate) fn qr_poll_interval(elapsed: Duration) -> Duration {
    if elapsed < Duration::from_millis(50) {
        Duration::from_millis(5)
    } else if elapsed < Duration::from_millis(250) {
        Duration::from_millis(15)
    } else {
        Duration::from_millis(25)
    }
}

/// Run an isolated binary with `env_clear()`, minimal `LC_ALL=C`, `process_group(0)`, bounded
/// stdout/stderr readers, and strict timeout + process-group kill/reap.
///
/// Must be called on a background worker thread (never directly on the GTK main loop).
fn run_isolated_bounded(
    bin_path: &Path,
    args: &[&std::ffi::OsStr],
    timeout: Duration,
    max_stdout: usize,
) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), CaptureError> {
    let mut child = Command::new(bin_path)
        .args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                CaptureError::MissingTool("zbarimg".into())
            } else {
                CaptureError::Io(err)
            }
        })?;

    let stdout_handle = child.stdout.take().and_then(|stdout| {
        thread::Builder::new()
            .name("niridesk-capture-qr-stdout".to_string())
            .spawn(move || -> std::io::Result<Vec<u8>> {
                let mut buf = Vec::new();
                stdout.take(max_stdout as u64).read_to_end(&mut buf)?;
                Ok(buf)
            })
            .ok()
    });
    let stderr_handle = child.stderr.take().and_then(|stderr| {
        thread::Builder::new()
            .name("niridesk-capture-qr-stderr".to_string())
            .spawn(move || -> std::io::Result<Vec<u8>> {
                let mut buf = Vec::new();
                stderr
                    .take(MAX_QR_STDERR_BYTES as u64)
                    .read_to_end(&mut buf)?;
                Ok(buf)
            })
            .ok()
    });

    let started = Instant::now();
    let deadline = started + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    kill_process_group_and_reap(&mut child);
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    return Err(CaptureError::CommandFailed(format!(
                        "zbarimg timed out after {}ms",
                        timeout.as_millis()
                    )));
                }
                thread::sleep(qr_poll_interval(now.saturating_duration_since(started)));
            }
            Err(err) => {
                kill_process_group_and_reap(&mut child);
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return Err(CaptureError::Io(err));
            }
        }
    };

    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .and_then(Result::ok)
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .and_then(Result::ok)
        .unwrap_or_default();

    Ok((status, stdout, stderr))
}

/// Scan in-memory PNG bytes for QR codes / barcodes using optional host `zbarimg`.
///
/// Fails gracefully with `CaptureError::MissingTool("zbarimg")` when `zbarimg` is absent from
/// `$PATH`, returns `Ok(QrScanResult::empty())` when no code is detected (exit code `4`), and
/// optionally copies the preferred decoded payload to the Wayland clipboard. Never executes URLs.
pub fn scan_png_bytes_for_qr(
    png_bytes: &[u8],
    copy_result: bool,
) -> Result<QrScanResult, CaptureError> {
    let Some(bin_path) = find_command_in_path("zbarimg") else {
        return Err(CaptureError::MissingTool("zbarimg".into()));
    };

    let temp_png = TempPngGuard::create(png_bytes)?;
    let args = [
        std::ffi::OsStr::new("--quiet"),
        std::ffi::OsStr::new("--raw"),
        std::ffi::OsStr::new("--nodbus"),
        temp_png.path().as_os_str(),
    ];
    let (status, stdout, stderr) =
        run_isolated_bounded(&bin_path, &args, QR_SCAN_TIMEOUT, MAX_QR_STDOUT_BYTES)?;

    if status.code() == Some(ZBAR_EXIT_NO_CODES) {
        return Ok(QrScanResult::empty());
    }
    if !status.success() {
        let stderr_str = String::from_utf8_lossy(&stderr).trim().to_string();
        return Err(CaptureError::CommandFailed(format!(
            "zbarimg failed ({status}): {stderr_str}"
        )));
    }

    let payloads = parse_zbarimg_stdout(&stdout);
    let raw = String::from_utf8_lossy(&stdout).trim().to_string();
    let mut copied_to_clipboard = false;
    if copy_result
        && let Some(primary) = payloads.first()
    {
        let copy_text = primary.preferred_copy_text();
        if !copy_text.is_empty() {
            copied_to_clipboard = copy_text_to_clipboard(copy_text).is_ok();
        }
    }

    Ok(QrScanResult {
        raw,
        payloads,
        copied_to_clipboard,
    })
}

/// Format a pure single-language toast describing a completed QR scan.
pub fn format_qr_result_toast(locale: UiLocale, result: &QrScanResult) -> String {
    let Some(primary) = result.primary() else {
        return tr(
            locale,
            "未检测到二维码或条形码",
            "No QR code or barcode detected",
        )
        .to_string();
    };
    let summary = primary.summary(locale);
    let extra = result.payloads.len().saturating_sub(1);
    let extra_suffix = if extra > 0 {
        match locale {
            UiLocale::ZhCn => format!("（另 {extra} 项）"),
            UiLocale::EnUs => format!(" (+{extra} more)"),
        }
    } else {
        String::new()
    };

    if result.copied_to_clipboard {
        match (locale, primary) {
            (UiLocale::ZhCn, QrPayload::Wifi(w)) if w.copyable_password().is_some() => {
                format!("已复制密码 · {summary}{extra_suffix}")
            }
            (UiLocale::ZhCn, _) => format!("已复制 · {summary}{extra_suffix}"),
            (UiLocale::EnUs, QrPayload::Wifi(w)) if w.copyable_password().is_some() => {
                format!("Password copied — {summary}{extra_suffix}")
            }
            (UiLocale::EnUs, _) => format!("Copied — {summary}{extra_suffix}"),
        }
    } else {
        match locale {
            UiLocale::ZhCn => format!("已识别（剪贴板不可用）· {summary}{extra_suffix}"),
            UiLocale::EnUs => format!("Detected (clipboard unavailable) — {summary}{extra_suffix}"),
        }
    }
}

/// Format a pure single-language toast describing a QR scan error.
pub fn format_qr_error_toast(locale: UiLocale, err: &CaptureError) -> String {
    match locale {
        UiLocale::ZhCn => match err {
            CaptureError::MissingTool(_) => {
                "未检测到扫码组件，请先安装后重试".to_string()
            }
            CaptureError::CommandFailed(_) => "二维码扫描超时或解析失败".to_string(),
            CaptureError::Io(_) => "扫码读写异常，请稍后重试".to_string(),
            _ => "二维码扫描失败，请重试".to_string(),
        },
        UiLocale::EnUs => match err {
            CaptureError::MissingTool(tool) => {
                format!("QR scanner unavailable ({tool} not installed)")
            }
            CaptureError::CommandFailed(_) => "QR scan timed out or failed".to_string(),
            CaptureError::Io(_) => "QR scan I/O error; please retry".to_string(),
            _ => format!("QR scan failed: {err}"),
        },
    }
}

/// Enumerate user-facing QR UI strings for automated single-language copy validation.
pub fn collect_qr_ui_copy(locale: UiLocale) -> Vec<String> {
    let wifi = QrScanResult {
        raw: "WIFI:T:WPA;S:客厅网络;P:12345678;;".into(),
        payloads: vec![QrPayload::Wifi(WifiPayload {
            auth: "WPA".into(),
            ssid: tr(locale, "客厅网络", "HomeNet").to_string(),
            password: Some("12345678".into()),
            hidden: false,
        })],
        copied_to_clipboard: true,
    };
    let url = QrScanResult {
        raw: "https://example.org".into(),
        payloads: vec![QrPayload::Url("https://example.org".into())],
        copied_to_clipboard: true,
    };
    let text = QrScanResult {
        raw: "123456".into(),
        payloads: vec![QrPayload::Text("123456".into())],
        copied_to_clipboard: false,
    };

    let url_toast = format_qr_result_toast(locale, &url);
    let url_chrome = url_toast
        .replace("https://example.org", "")
        .trim()
        .to_string();

    vec![
        format_qr_result_toast(locale, &QrScanResult::empty()),
        format_qr_result_toast(locale, &wifi),
        url_chrome,
        format_qr_result_toast(locale, &text),
        format_qr_error_toast(locale, &CaptureError::MissingTool("zbarimg".into())),
        format_qr_error_toast(locale, &CaptureError::CommandFailed("timeout".into())),
        format_qr_error_toast(locale, &CaptureError::Io(std::io::Error::other("io"))),
        wifi.payloads[0].summary(locale),
        match &wifi.payloads[0] {
            QrPayload::Wifi(w) => w.readable_card(locale),
            _ => String::new(),
        },
    ]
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

#[cfg(test)]
mod tests {
    use niridesk_design::validate_single_language_copy;

    use super::*;

    #[test]
    fn parses_wifi_payload_with_escapes_open_networks_and_reordered_fields() {
        let escaped = r"WIFI:T:WPA2;S:My\;Home\,Net;P:pa\:ss\\word\;123;H:true;;";
        let payload = QrPayload::parse(escaped);
        assert_eq!(
            payload,
            QrPayload::Wifi(WifiPayload {
                auth: "WPA2".into(),
                ssid: "My;Home,Net".into(),
                password: Some(r"pa:ss\word;123".into()),
                hidden: true,
            })
        );
        assert_eq!(payload.kind_slug(), "wifi");
        assert_eq!(payload.preferred_copy_text(), r"pa:ss\word;123");

        let reordered_open = "WIFI:S:CafeGuest;T:nopass;;";
        let open_payload = QrPayload::parse(reordered_open);
        assert_eq!(
            open_payload,
            QrPayload::Wifi(WifiPayload {
                auth: "nopass".into(),
                ssid: "CafeGuest".into(),
                password: None,
                hidden: false,
            })
        );
        assert_eq!(open_payload.preferred_copy_text(), "CafeGuest");

        assert!(parse_wifi_payload("not a wifi payload").is_none());
        assert!(parse_wifi_payload("WIFI:T:WPA;;").is_none());
    }

    #[test]
    fn classifies_urls_and_plain_text_without_executing() {
        let url = QrPayload::parse("https://archlinux.org/packages/\n");
        assert_eq!(url, QrPayload::Url("https://archlinux.org/packages/".into()));
        assert_eq!(url.kind_slug(), "url");
        assert_eq!(url.preferred_copy_text(), "https://archlinux.org/packages/");

        let not_url = QrPayload::parse("https://example.org has spaces");
        assert_eq!(
            not_url,
            QrPayload::Text("https://example.org has spaces".into())
        );

        let plain = QrPayload::parse("482913");
        assert_eq!(plain, QrPayload::Text("482913".into()));
    }

    #[test]
    fn zbarimg_stdout_parser_handles_multi_code_and_crlf() {
        let out = parse_zbarimg_stdout(b"https://a.example\r\nWIFI:T:SAE;S:Lab;P:12345678;;\n\n");
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].kind_slug(), "url");
        assert_eq!(out[1].kind_slug(), "wifi");
    }

    #[test]
    fn missing_zbarimg_in_empty_path_degrades_gracefully() {
        // Use a dedicated helper with direct PATH override check without mutating process env
        // unsafely across parallel threads.
        let found = find_command_in_path_var("zbarimg", Some(std::ffi::OsStr::new("/nonexistent")));
        assert!(found.is_none());

        let msg_zh =
            format_qr_error_toast(UiLocale::ZhCn, &CaptureError::MissingTool("zbarimg".into()));
        let msg_en =
            format_qr_error_toast(UiLocale::EnUs, &CaptureError::MissingTool("zbarimg".into()));
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &msg_zh), Ok(()));
        assert_eq!(validate_single_language_copy(UiLocale::EnUs, &msg_en), Ok(()));
    }

    #[test]
    fn qr_ui_copy_passes_strict_single_language_validator() {
        for locale in UiLocale::ALL {
            for copy in collect_qr_ui_copy(locale) {
                assert_eq!(
                    validate_single_language_copy(locale, &copy),
                    Ok(()),
                    "QR UI string {copy:?} violated strict {locale:?} policy"
                );
            }
        }
    }

    #[test]
    fn isolated_runner_enforces_timeout_and_reaps_process_group() {
        let sh = find_command_in_path("sh").expect("/bin/sh must exist");
        let start = Instant::now();
        let res = run_isolated_bounded(
            &sh,
            &[std::ffi::OsStr::new("-c"), std::ffi::OsStr::new("sleep 5")],
            Duration::from_millis(120),
            MAX_QR_STDOUT_BYTES,
        );
        assert!(matches!(res, Err(CaptureError::CommandFailed(_))));
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn qr_poll_interval_scales_responsively() {
        assert_eq!(qr_poll_interval(Duration::from_millis(0)), Duration::from_millis(5));
        assert_eq!(qr_poll_interval(Duration::from_millis(49)), Duration::from_millis(5));
        assert_eq!(qr_poll_interval(Duration::from_millis(50)), Duration::from_millis(15));
        assert_eq!(qr_poll_interval(Duration::from_millis(249)), Duration::from_millis(15));
        assert_eq!(qr_poll_interval(Duration::from_millis(250)), Duration::from_millis(25));
        assert_eq!(qr_poll_interval(Duration::from_secs(2)), Duration::from_millis(25));
    }

    #[test]
    fn isolated_runner_caps_stdout_at_64kib() {
        let sh = find_command_in_path("sh").expect("/bin/sh must exist");
        let (_status, stdout, _stderr) = run_isolated_bounded(
            &sh,
            &[
                std::ffi::OsStr::new("-c"),
                std::ffi::OsStr::new("head -c 200000 /dev/zero | tr '\\0' 'A'"),
            ],
            Duration::from_secs(2),
            MAX_QR_STDOUT_BYTES,
        )
        .unwrap();
        assert_eq!(stdout.len(), MAX_QR_STDOUT_BYTES);
    }

    fn find_command_in_path_var(bin: &str, path_var: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
        let path_var = path_var?;
        use std::os::unix::fs::PermissionsExt;
        env::split_paths(path_var).find_map(|dir| {
            let p = dir.join(bin);
            fs::metadata(&p)
                .ok()
                .filter(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
                .map(|_| p)
        })
    }
}
