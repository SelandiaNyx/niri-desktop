//! Focused headless unit tests for `ai_drawer::widgets_and_wire`.
//!
//! ## What This Module Owns
//! - Pure tests for `reply_cache::record_reply_duration` (overwrite-in-place and oldest-id
//!   eviction with sparse IDs).
//! - Pure tests for `prompt_input::resolve_effective_prompt` (whitespace trimming, hardware-over-
//!   system diagnostic precedence, and exact `zh_CN`/`en_US` fallback copy).
//!
//! ## What This Module Does NOT Own
//! - GTK widget rendering or compositor lifecycle tests (`super::super::lifecycle_tests`).

use std::collections::HashMap;

use niridesk_ipc::UiLocale;

use super::prompt_input::resolve_effective_prompt;
use super::reply_cache::{MAX_REPLY_DURATIONS_CACHE, record_reply_duration};

#[test]
fn resolve_effective_prompt_prefers_hw_diag_over_sys_diag_when_blank() {
    assert_eq!(
        resolve_effective_prompt("   \n\t ", true, true, UiLocale::ZhCn),
        "请分析附带的脱敏硬件与系统诊断报告，并定位潜在问题或优化建议。"
    );
    assert_eq!(
        resolve_effective_prompt("", true, true, UiLocale::EnUs),
        "Analyze the attached sanitized hardware and system diagnostic report and suggest fixes or optimizations."
    );
}

#[test]
fn resolve_effective_prompt_uses_sys_diag_fallback_only_when_hw_diag_off() {
    assert_eq!(
        resolve_effective_prompt("  ", true, false, UiLocale::ZhCn),
        "请分析当前系统与桌面运行状态并给出优化建议。"
    );
    assert_eq!(
        resolve_effective_prompt("", true, false, UiLocale::EnUs),
        "Analyze the current desktop and hardware status and suggest optimizations."
    );
}

#[test]
fn resolve_effective_prompt_preserves_trimmed_user_text_and_empty_without_flags() {
    assert_eq!(
        resolve_effective_prompt("  why is gpu idle?  ", true, true, UiLocale::EnUs),
        "why is gpu idle?"
    );
    assert_eq!(
        resolve_effective_prompt("   ", false, false, UiLocale::ZhCn),
        ""
    );
}

#[test]
fn record_reply_duration_evicts_smallest_sparse_id_without_dropping_on_update() {
    let mut map = HashMap::new();
    for i in 0..MAX_REPLY_DURATIONS_CACHE {
        record_reply_duration(&mut map, (i as i64 + 1) * 10, i as u64);
    }
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&10), Some(&0));

    // Updating an existing sparse ID keeps the ring full without evicting ID 10.
    record_reply_duration(&mut map, 50, 777);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&10), Some(&0));
    assert_eq!(map.get(&50), Some(&777));

    // Adding a new key evicts the smallest sparse key (10).
    let newest = (MAX_REPLY_DURATIONS_CACHE as i64 + 5) * 10;
    record_reply_duration(&mut map, newest, 1234);
    assert_eq!(map.len(), MAX_REPLY_DURATIONS_CACHE);
    assert_eq!(map.get(&10), None);
    assert_eq!(map.get(&newest), Some(&1234));
}
