//! Prompt enrichment, hardware-diagnostic marker splitting, UTF-8 boundary clipping, and
//! fence-safe quick-prompt formatting for `ai_drawer::context_chips`.

use niridesk_ipc::UiLocale;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use super::QuickPromptKind;

/// Structured marker appended after the user's question so conversation title snippets stay
/// readable while the LLM receives the full zero-PII hardware diagnostic Markdown block.
pub(crate) const HW_DIAGNOSTICS_MARKER: &str = "[Sanitized Hardware Diagnostics]";

/// Bounded UTF-8 budget for attached hardware diagnostic Markdown so huge PCIe/USB trees never
/// exhaust smaller local LLM context windows.
const MAX_HW_DIAGNOSTICS_BYTES: usize = 16_384;

/// Maximum UTF-8 byte length read from the GDK clipboard by 1-click context prompt chips (`8 KiB`).
pub(crate) const MAX_PROMPT_CHIP_CLIPBOARD_BYTES: usize = 8_192;

/// Append a bounded zero-PII hardware diagnostic Markdown block after the user's question so
/// conversation title snippets remain readable while full hardware context reaches the model.
pub(crate) fn compose_prompt_with_hw_diagnostics(user_prompt: &str, report: &str) -> String {
    let prompt_visible = has_visible_clipboard_content(user_prompt);
    let trimmed_prompt = if prompt_visible {
        user_prompt.trim()
    } else {
        ""
    };
    let trimmed_report = truncate_utf8_bytes(report.trim(), MAX_HW_DIAGNOSTICS_BYTES);
    if !has_visible_clipboard_content(trimmed_report) {
        return trimmed_prompt.to_string();
    }
    if !prompt_visible {
        format!("{HW_DIAGNOSTICS_MARKER}\n{trimmed_report}")
    } else {
        format!("{trimmed_prompt}\n\n{HW_DIAGNOSTICS_MARKER}\n{trimmed_report}")
    }
}

/// Split a recorded user prompt bubble into `(visible_user_question, optional_hw_diagnostics)`.
pub(crate) fn split_user_hw_diagnostics_context(content: &str) -> (&str, Option<&str>) {
    if let Some(rest) = content.strip_prefix(HW_DIAGNOSTICS_MARKER)
        && let Some(after) = rest.strip_prefix('\n')
    {
        let trimmed = after.trim();
        return ("", (!trimmed.is_empty()).then_some(trimmed));
    }
    if let Some(pos) = content.find(&format!("\n\n{HW_DIAGNOSTICS_MARKER}\n")) {
        let before = content[..pos].trim_end();
        let after = content[pos + 2 + HW_DIAGNOSTICS_MARKER.len() + 1..].trim();
        return (before, (!after.is_empty()).then_some(after));
    }
    (content, None)
}

/// Safely truncate clipboard text to at most `max_bytes` on a valid UTF-8 character boundary.
pub(crate) fn truncate_clipboard_for_prompt(raw: &str, max_bytes: usize) -> &str {
    truncate_utf8_bytes(raw.trim(), max_bytes)
}

/// Return a Markdown backtick fence guaranteed wider than any backtick run in `text` (min 3).
pub(super) fn code_fence_for_text(text: &str) -> String {
    let mut max_run = 0_usize;
    let mut cur_run = 0_usize;
    for b in text.bytes() {
        if b == b'`' {
            cur_run += 1;
            max_run = max_run.max(cur_run);
        } else {
            cur_run = 0;
        }
    }
    let len = max_run.saturating_add(1).max(3);
    "`".repeat(len)
}

/// Return `true` when `text` contains at least one character other than Unicode whitespace,
/// C0/DEL/C1 controls, or the canonical 17 Bidi/invisible format characters.
fn has_visible_clipboard_content(text: &str) -> bool {
    text.chars()
        .any(|c| !c.is_whitespace() && !c.is_control() && !is_bidi_or_invisible_format(c))
}

/// Build the composer pre-fill prompt text for a 1-click [`QuickPromptKind`] chip, capping any
/// attached clipboard text to [`MAX_PROMPT_CHIP_CLIPBOARD_BYTES`] (`8 KiB`).
pub(crate) fn build_quick_prompt_text(
    kind: QuickPromptKind,
    clipboard_text: Option<&str>,
    locale: UiLocale,
) -> String {
    let clipped = clipboard_text
        .map(|s| truncate_clipboard_for_prompt(s, MAX_PROMPT_CHIP_CLIPBOARD_BYTES))
        .filter(|s| has_visible_clipboard_content(s));

    match (kind, clipped, locale) {
        (QuickPromptKind::ExplainClipboard, Some(text), UiLocale::ZhCn) => {
            format!("请清晰解释以下剪贴板内容的核心含义与关键细节：\n\n{text}")
        }
        (QuickPromptKind::ExplainClipboard, Some(text), UiLocale::EnUs) => {
            format!("Please explain the following clipboard content clearly and concisely:\n\n{text}")
        }
        (QuickPromptKind::ExplainClipboard, None, UiLocale::ZhCn) => {
            "请解释我即将粘贴的文本或代码内容：".to_string()
        }
        (QuickPromptKind::ExplainClipboard, None, UiLocale::EnUs) => {
            "Please explain the text or code snippet I am about to paste:".to_string()
        }
        (QuickPromptKind::AuditSystem, _, UiLocale::ZhCn) => {
            "请诊断当前系统与桌面运行状态，指出潜在瓶颈、异常风险及可执行优化建议。".to_string()
        }
        (QuickPromptKind::AuditSystem, _, UiLocale::EnUs) => {
            "Audit the current system and desktop status, highlighting bottlenecks, risks, and actionable fixes.".to_string()
        }
        (QuickPromptKind::ExplainError, Some(text), UiLocale::ZhCn) => {
            let fence = code_fence_for_text(text);
            format!(
                "请排查以下报错信息的根因，并给出直接可执行的修复步骤：\n\n{fence}\n{text}\n{fence}"
            )
        }
        (QuickPromptKind::ExplainError, Some(text), UiLocale::EnUs) => {
            let fence = code_fence_for_text(text);
            format!(
                "Diagnose the root cause of this error and give concise actionable fix steps:\n\n{fence}\n{text}\n{fence}"
            )
        }
        (QuickPromptKind::ExplainError, None, UiLocale::ZhCn) => {
            "请排查以下报错日志的根因并给出修复步骤：".to_string()
        }
        (QuickPromptKind::ExplainError, None, UiLocale::EnUs) => {
            "Diagnose the root cause of this error log and provide fix steps:".to_string()
        }
        (QuickPromptKind::RewriteConcise, Some(text), UiLocale::ZhCn) => {
            format!("请保留原意并精简润色以下内容，使表达更清晰凝练：\n\n{text}")
        }
        (QuickPromptKind::RewriteConcise, Some(text), UiLocale::EnUs) => {
            format!("Rewrite the following text more concisely while preserving its exact meaning:\n\n{text}")
        }
        (QuickPromptKind::RewriteConcise, None, UiLocale::ZhCn) => {
            "请保留原意并精简润色我即将粘贴的内容：".to_string()
        }
        (QuickPromptKind::RewriteConcise, None, UiLocale::EnUs) => {
            "Rewrite the text I am about to paste more concisely while preserving meaning:".to_string()
        }
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
