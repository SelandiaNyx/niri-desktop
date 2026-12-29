//! Pure Markdown code-fence parsing, localized title/telemetry formatting, and scroll clamping
//! for `ai_drawer/chat_view`.
//!
//! - **What this file owns**: [`ContentSegment`], [`localize_default_conv_title`],
//!   [`split_content_segments`], [`extract_first_code_block`], [`format_reply_telemetry`], and
//!   [`clamp_scroll_target`].
//! - **Does NOT own**: GTK widgets (`mod.rs`, `cards_and_bubbles.rs`).

use niridesk_ipc::UiLocale;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ContentSegment {
    Text(String),
    Code(String),
}

pub(crate) fn localize_default_conv_title(title: &str, locale: UiLocale) -> String {
    match (title.trim(), locale) {
        ("" | "New Chat" | "新对话" | "新建对话", UiLocale::ZhCn) => "新对话".to_string(),
        ("" | "New Chat" | "新对话" | "新建对话", UiLocale::EnUs) => "New Chat".to_string(),
        (other, _) => other.to_string(),
    }
}

/// Clamp a vertical scroll adjustment target safely against non-finite or inverted bounds.
pub(in super::super) fn clamp_scroll_target(
    target: f64,
    lower: f64,
    upper: f64,
    page_size: f64,
) -> f64 {
    if !target.is_finite() || !lower.is_finite() || !upper.is_finite() || !page_size.is_finite() {
        return if lower.is_finite() { lower } else { 0.0 };
    }
    let max_v = (upper - page_size).max(lower);
    target.clamp(lower, max_v)
}

/// Count leading backticks on a trimmed fence line, returning `Some(fence_len)` when the line
/// opens a fenced code block (3+ backticks, optional info/language tag).
fn parse_backtick_fence_opener(line: &str) -> Option<usize> {
    let trimmed = line.trim_start();
    let ticks = trimmed.bytes().take_while(|&b| b == b'`').count();
    (ticks >= 3).then_some(ticks)
}

/// Return `true` when `line` closes an open backtick fence of length `open_len` (at least
/// `open_len` backticks followed solely by optional whitespace).
fn is_backtick_fence_closer(line: &str, open_len: usize) -> bool {
    let trimmed = line.trim_start();
    let ticks = trimmed.bytes().take_while(|&b| b == b'`').count();
    ticks >= open_len && trimmed[ticks..].trim().is_empty()
}

/// Split Markdown text into plain prose and fenced code block segments.
/// Supports variable-length backtick fences (` ``` `, ` ```` `, etc.) so nested triple-backtick
/// blocks inside a 4-backtick outer fence remain intact, and gracefully yields unclosed fences
/// at EOF (e.g. truncated or streamed responses).
pub(crate) fn split_content_segments(text: &str) -> Vec<ContentSegment> {
    let mut out = Vec::new();
    let mut open_fence_len: Option<usize> = None;
    let mut cur_text = String::new();
    let mut cur_code = String::new();
    for line in text.lines() {
        // A hostile 512 KiB answer can contain tens of thousands of tiny
        // fences. Preserve every character as plain text instead of building
        // an unbounded GTK tree with a copy button per fence.
        if out.len() >= 32 {
            return vec![ContentSegment::Text(text.to_owned())];
        }
        if let Some(fence_len) = open_fence_len {
            if is_backtick_fence_closer(line, fence_len) {
                if !cur_code.trim().is_empty() {
                    out.push(ContentSegment::Code(cur_code.trim_end().to_string()));
                }
                cur_code.clear();
                open_fence_len = None;
            } else {
                cur_code.push_str(line);
                cur_code.push('\n');
            }
        } else if let Some(fence_len) = parse_backtick_fence_opener(line) {
            if !cur_text.trim().is_empty() {
                out.push(ContentSegment::Text(cur_text.trim_end().to_string()));
            }
            cur_text.clear();
            open_fence_len = Some(fence_len);
        } else {
            cur_text.push_str(line);
            cur_text.push('\n');
        }
    }
    if open_fence_len.is_some() && !cur_code.trim().is_empty() {
        out.push(ContentSegment::Code(cur_code.trim_end().to_string()));
    } else if !cur_text.trim().is_empty() {
        out.push(ContentSegment::Text(cur_text.trim_end().to_string()));
    }
    out
}

/// Extract the first non-empty fenced code block from a Markdown reply, skipping language tags
/// and empty/whitespace-only fences. Returns `None` when no code block is present.
pub(crate) fn extract_first_code_block(markdown: &str) -> Option<String> {
    split_content_segments(markdown)
        .into_iter()
        .find_map(|seg| match seg {
            ContentSegment::Code(code) => Some(code),
            ContentSegment::Text(_) => None,
        })
}

/// Format compact, strictly single-language `tnum` response length and optional duration telemetry.
/// Uses pure Chinese units in `zh_CN` so `validate_single_language_copy` rejects zero ASCII leaks.
pub(crate) fn format_reply_telemetry(
    char_count: usize,
    duration_ms: Option<u64>,
    locale: UiLocale,
) -> String {
    match (duration_ms, locale) {
        (Some(ms), UiLocale::ZhCn) if ms < 1_000 => {
            format!("{char_count} 字 · {ms} 毫秒")
        }
        (Some(ms), UiLocale::ZhCn) => {
            let secs = (ms as f64) / 1_000.0;
            format!("{char_count} 字 · {secs:.1} 秒")
        }
        (Some(ms), UiLocale::EnUs) if ms < 1_000 => {
            format!("{char_count} chars · {ms}ms")
        }
        (Some(ms), UiLocale::EnUs) => {
            let secs = (ms as f64) / 1_000.0;
            format!("{char_count} chars · {secs:.1}s")
        }
        (None, UiLocale::ZhCn) => format!("{char_count} 字"),
        (None, UiLocale::EnUs) => format!("{char_count} chars"),
    }
}
