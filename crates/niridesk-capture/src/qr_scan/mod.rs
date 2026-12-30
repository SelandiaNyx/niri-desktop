//! Offline QR code and barcode scanner via on-demand `zbarimg` subprocess (`--quiet --raw
//! --nodbus`) with strict process-group isolation, bounded timeout/output, and zero new crates.
//!
//! - **What this module owns**: Thin facade re-exporting payload classification/sanitization
//!   ([`payload`]), isolated subprocess scanning ([`runner`]), and pure single-language toast copy
//!   helpers ([`format_and_copy`]).
//! - **What this module does NOT own**: Screenshot capture, clipboard protocol internals
//!   (`crate::output`), or overlay UI wiring (`crate::overlay`, `crate::pin_window`).
//! - **Security boundaries**: NEVER executes or opens decoded URLs, NEVER logs decoded Wi-Fi
//!   passwords or secret payloads, rejects Unicode Bidi/control spoofing in URL detection and
//!   toast display previews, and isolates `zbarimg` with `env_clear()`, `process_group(0)`, and
//!   sealed anonymous input. No screenshot filename is allocated or removed.

mod format_and_copy;
mod payload;
mod runner;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use crate::child_group::transfer::scan_interval as qr_poll_interval;
pub(crate) use format_and_copy::format_qr_receipt;
pub use format_and_copy::{collect_qr_ui_copy, format_qr_error_toast, format_qr_result_toast};
pub use payload::{
    QrPayload, QrScanResult, WifiPayload, is_inert_http_url, parse_wifi_payload,
    parse_zbarimg_stdout,
};
pub use runner::{MAX_QR_STDOUT_BYTES, QR_SCAN_TIMEOUT, scan_png_bytes_for_qr};
