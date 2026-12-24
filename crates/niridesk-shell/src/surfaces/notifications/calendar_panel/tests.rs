//! Unit tests for `notifications::calendar_panel` reminder parsing and sanitization.

use super::parse_reminder_input;

#[test]
fn reminder_input_parser_extracts_ascii_and_fullwidth_hhmm_or_all_day() {
    assert_eq!(
        parse_reminder_input("14:30 产品评审"),
        Some((Some("14:30".to_string()), "产品评审".to_string()))
    );
    assert_eq!(
        parse_reminder_input("9：05 取快递"),
        Some((Some("09:05".to_string()), "取快递".to_string()))
    );
    assert_eq!(
        parse_reminder_input("妈妈生日"),
        Some((None, "妈妈生日".to_string()))
    );
    assert_eq!(
        parse_reminder_input("25:99 invalid time stays in title"),
        Some((None, "25:99 invalid time stays in title".to_string()))
    );
    assert_eq!(parse_reminder_input("   "), None);
}

#[test]
fn reminder_input_parser_sanitizes_control_and_bidi_chars_and_rejects_empty_after_strip() {
    assert_eq!(parse_reminder_input("14:30 \x07\u{202E}"), None);
    assert_eq!(parse_reminder_input("\u{2066}\x07\u{2069}"), None);
    assert_eq!(
        parse_reminder_input("14:30 \u{202E}周会\n讨论"),
        Some((Some("14:30".to_string()), "周会 讨论".to_string()))
    );
}
