//! Unit tests for `org.freedesktop.Notifications` markup/entity sanitization, whitespace and
//! truncation boundaries, raw wire ID bounds, and D-Bus action key/label parsing.
//!
//! - **Owns**: Verbatim parsing, sanitization, truncation, and action-list regression tests.
//! - **Does NOT own**: Hint map limits, urgency normalization, or `image-data` validation
//!   (`store_and_security`).
//! - **Safety**: Pure in-memory tests; never connects to host D-Bus or writes outside memory.

use super::super::limits::{
    MAX_ACTION_FALLBACK_LABEL_CHARS, MAX_ACTION_KEY_CHARS, MAX_ACTION_LABEL_CHARS,
    MAX_ACTION_PAIRS, MAX_RAW_ACTION_ELEMENTS, MAX_RAW_BODY_BYTES, MAX_RAW_HINT_STR_BYTES,
    clamp_expire_timeout_ms, truncate_str_to_bytes,
};
use super::super::sanitize::{
    sanitize_notification_single_line, sanitize_raw_wire_id, sanitize_single_line_text,
    validate_wire_key_exact,
};
use super::super::{parse_dbus_actions, sanitize_notification_text};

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
        "<b>unclosed<&<span foreground='bad'>空间猫娘通知洪泛测试🧪👨‍👩‍👧‍👦\u{202e}<script>x</script></i>";
    let clean = sanitize_notification_text(toxic, 256);
    assert!(clean.contains("空间猫娘通知洪泛测试"));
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

#[test]
fn sanitizes_whitespace_first_bidi_ellipsis_and_bounds_actions_and_timeout() {
    // `\r`, `\n`, `\t`, and non-control whitespace collapse to spaces BEFORE `is_control()`
    // and Bidi format chars (including U+061C and isolates) are stripped.
    assert_eq!(
        sanitize_single_line_text("  alpha\r\nbeta\t\u{00a0}gamma\u{061c}\u{2066}\u{202e}!  ", 64),
        "alpha beta gamma!"
    );
    assert_eq!(
        sanitize_notification_single_line("<b>Hi</b>\r\nthere\t\u{202e}world", 256, 64),
        "Hi there world"
    );
    // Multi-line body still separates `\r` tokens instead of smashing them together.
    assert_eq!(
        sanitize_notification_text("foo\rbar\tbaz\u{00a0}qux\r\nnext", 64),
        "foo bar baz qux\nnext"
    );
    // Truncation trims trailing space immediately before '…'.
    assert_eq!(sanitize_single_line_text("hello world foo", 7), "hello…");
    assert_eq!(sanitize_notification_text("hello world foo", 7), "hello…");
    // Trailing whitespace alone must not trigger spurious ellipsis.
    assert_eq!(sanitize_notification_text("hello   ", 5), "hello");

    // Raw action slice cap: Bidi/control-tainted keys are rejected verbatim (never rewritten),
    // while clean wire keys preserve exact spelling (incl. internal spaces and raw chars).
    let mut flood_actions = Vec::new();
    flood_actions.push("k\u{202e}bad".to_string());
    flood_actions.push("Rejected".to_string());
    for i in 0..(MAX_RAW_ACTION_ELEMENTS + 10) {
        flood_actions.push(format!("k {i}&raw"));
        flood_actions.push(format!("L\t{i}\u{061c}"));
    }
    let parsed = parse_dbus_actions(&flood_actions);
    assert_eq!(parsed.len(), 6);
    assert_eq!(parsed[0], ("k 0&raw".to_string(), "L 0".to_string()));

    // Timeout clamping preserves -1/0 semantics and clamps positive outliers.
    assert_eq!(clamp_expire_timeout_ms(i32::MIN), -1);
    assert_eq!(clamp_expire_timeout_ms(-500), -1);
    assert_eq!(clamp_expire_timeout_ms(0), 0);
    assert_eq!(clamp_expire_timeout_ms(10), 1_500);
    assert_eq!(clamp_expire_timeout_ms(5_000), 5_000);
    assert_eq!(clamp_expire_timeout_ms(i32::MAX), 15_000);
}

#[test]
fn truncation_boundaries_zero_one_exact_and_over_for_single_and_multiline() {
    // max_chars == 0 always yields empty output.
    assert_eq!(sanitize_single_line_text("", 0), "");
    assert_eq!(sanitize_single_line_text("hello", 0), "");
    assert_eq!(sanitize_single_line_text("你好", 0), "");
    assert_eq!(sanitize_notification_text("<b>hello</b>", 0), "");
    assert_eq!(sanitize_notification_single_line("<b>hello</b>", 64, 0), "");
    assert_eq!(sanitize_notification_single_line("<b>hello</b>", 0, 16), "");

    // max_chars == 1 preserves single visible scalar or collapses multi-scalar text to '…'.
    assert_eq!(sanitize_single_line_text("", 1), "");
    assert_eq!(sanitize_single_line_text("   ", 1), "");
    assert_eq!(sanitize_single_line_text("a", 1), "a");
    assert_eq!(sanitize_single_line_text("  a  ", 1), "a");
    assert_eq!(sanitize_single_line_text("\u{202E}a\u{2069}", 1), "a");
    assert_eq!(sanitize_single_line_text("ab", 1), "…");
    assert_eq!(sanitize_single_line_text("a b", 1), "…");
    assert_eq!(sanitize_single_line_text("中", 1), "中");
    assert_eq!(sanitize_single_line_text("中文", 1), "…");

    assert_eq!(sanitize_notification_text("   ", 1), "");
    assert_eq!(sanitize_notification_text("<b>a</b>", 1), "a");
    assert_eq!(sanitize_notification_text("  a  ", 1), "a");
    assert_eq!(sanitize_notification_text("a<br/>", 1), "a");
    assert_eq!(sanitize_notification_text("a\n   ", 1), "a");
    assert_eq!(sanitize_notification_text("<b>ab</b>", 1), "…");
    assert_eq!(sanitize_notification_single_line("<b>a</b>", 64, 1), "a");
    assert_eq!(sanitize_notification_single_line("<b>ab</b>", 64, 1), "…");

    // Exact fit vs over-by-1 across ASCII, CJK, stripped Bidi/control, and pending whitespace.
    assert_eq!(sanitize_single_line_text("hello", 5), "hello");
    assert_eq!(sanitize_single_line_text("  hello  ", 5), "hello");
    assert_eq!(sanitize_single_line_text("a\u{202E}b\u{0085}c", 3), "abc");
    assert_eq!(sanitize_single_line_text("hello!", 5), "hell…");
    assert_eq!(sanitize_single_line_text("你好", 2), "你好");
    assert_eq!(sanitize_single_line_text("你好世界", 3), "你好…");
    assert_eq!(sanitize_single_line_text("a b c", 3), "a…");
    assert_eq!(sanitize_single_line_text("ab c", 3), "ab…");

    assert_eq!(sanitize_notification_text("hello", 5), "hello");
    assert_eq!(sanitize_notification_text("a<br/>b", 3), "a\nb");
    assert_eq!(sanitize_notification_text("a<br/>b", 2), "a…");
    assert_eq!(sanitize_notification_text("a &amp; b", 5), "a & b");
    assert_eq!(sanitize_notification_text("a &amp; b", 4), "a &…");
    assert_eq!(sanitize_notification_text("a b", 2), "a…");
    assert_eq!(sanitize_notification_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_notification_text("你好世界", 3), "你好…");
    // Trailing newline immediately before '…' is trimmed cleanly.
    assert_eq!(sanitize_notification_text("a\nbc", 3), "a…");
    assert_eq!(sanitize_notification_text("ab\nc", 3), "ab…");
    assert_eq!(sanitize_notification_text("ab\nc", 4), "ab\nc");
    assert_eq!(
        sanitize_notification_single_line("<b>a</b><br/><b>b</b>", 64, 3),
        "a b"
    );

    // UTF-8 safe raw byte truncation.
    assert_eq!(truncate_str_to_bytes("abc", 0), "");
    assert_eq!(truncate_str_to_bytes("abc", 3), "abc");
    assert_eq!(truncate_str_to_bytes("abc", 10), "abc");
    assert_eq!(truncate_str_to_bytes("éé", 3), "é");
    assert_eq!(truncate_str_to_bytes("中", 2), "");
    assert_eq!(truncate_str_to_bytes("中", 3), "中");
}

#[test]
fn markup_tag_tail_caps_entity_limits_and_numeric_control_entities() {
    // `<br>` variants and newline priority over spaces.
    assert_eq!(sanitize_notification_text("<br/>leading", 64), "leading");
    assert_eq!(sanitize_notification_text("a <br> b", 64), "a\nb");
    assert_eq!(sanitize_notification_text("a <BR class=\"x\"> b", 64), "a\nb");
    assert_eq!(sanitize_notification_text("a\r\r\nb", 64), "a\nb");
    assert_eq!(sanitize_notification_text("1 < 2 and <3", 64), "1 < 2 and <3");

    // Unclosed tag tail is sanitized and capped at 256 consumed inner bytes ("x " + 254 'a's).
    assert_eq!(
        sanitize_notification_text("ok <span attr='x' foo\tbar\u{202E}\x07", 64),
        "ok attr='x' foo bar"
    );
    let huge_unclosed = format!("<x {}", "a".repeat(300));
    let tail_out = sanitize_notification_text(&huge_unclosed, 512);
    assert_eq!(tail_out.len(), 254);
    assert!(tail_out.chars().all(|c| c == 'a'));

    // Named and numeric XML entities (incl. control/Bidi stripping, surrogate rejection, 10-byte cap).
    assert_eq!(
        sanitize_notification_text("a&lt;&gt;&quot;&apos;&amp;&nbsp;b", 64),
        "a<>\"'& b"
    );
    assert_eq!(
        sanitize_notification_text("a&#x00;&#x0b;&#x0c;&#x85;&#x9b;&#x202e;b", 64),
        "ab"
    );
    assert_eq!(sanitize_notification_text("a&#x0a;b&#x09;c&#13;d", 64), "a\nb c d");
    assert_eq!(sanitize_notification_text("a&#xD800;b", 64), "a&#xD800;b");
    assert_eq!(sanitize_notification_text("a&#x00000020;b", 64), "a b");
    assert_eq!(
        sanitize_notification_text("a&#x000000020;b", 64),
        "a&#x000000020;b"
    );

    // Pre-sanitization raw body cap.
    let huge_body = "a".repeat(MAX_RAW_BODY_BYTES + 128);
    assert_eq!(
        sanitize_notification_text(&huge_body, MAX_RAW_BODY_BYTES + 200).len(),
        MAX_RAW_BODY_BYTES
    );
}

#[test]
fn action_key_label_and_fallback_limits_plus_wire_id_bounds() {
    // Exact wire key validation bounds and forbidden controls.
    let exact_key = "k".repeat(MAX_ACTION_KEY_CHARS);
    assert_eq!(
        validate_wire_key_exact(&format!("  {exact_key}  "), MAX_ACTION_KEY_CHARS),
        Some(exact_key.clone())
    );
    assert_eq!(
        validate_wire_key_exact(&"k".repeat(MAX_ACTION_KEY_CHARS + 1), MAX_ACTION_KEY_CHARS),
        None
    );
    assert_eq!(
        validate_wire_key_exact(&format!("{}x ", " ".repeat(MAX_RAW_HINT_STR_BYTES)), 16),
        None
    );
    assert_eq!(validate_wire_key_exact("   ", 16), None);
    assert_eq!(validate_wire_key_exact("ok", 0), None);
    for ctrl in ['\0', '\x07', '\x0B', '\x0C', '\x1B', '\x7F', '\u{0085}', '\u{009B}', '\r', '\n', '\t'] {
        assert_eq!(
            validate_wire_key_exact(&format!("a{ctrl}b"), 16),
            None,
            "wire key control U+{:04X} must be rejected",
            ctrl as u32
        );
    }

    // Empty/noise display label falls back to bounded key; oversized label truncates with '…'.
    let long_key = "x".repeat(MAX_ACTION_FALLBACK_LABEL_CHARS + 10);
    let long_label = "L".repeat(MAX_ACTION_LABEL_CHARS + 10);
    let mut actions = vec![
        long_key.clone(),
        "\u{202E}\x07\u{0085}   ".to_string(),
        "open".to_string(),
        long_label,
    ];
    for i in 0..MAX_ACTION_PAIRS {
        actions.push(format!("k{i}"));
        actions.push(format!("v{i}"));
    }
    let parsed = parse_dbus_actions(&actions);
    assert_eq!(parsed.len(), MAX_ACTION_PAIRS);
    assert_eq!(parsed[0].0, long_key);
    assert_eq!(parsed[0].1.chars().count(), MAX_ACTION_FALLBACK_LABEL_CHARS);
    assert!(parsed[0].1.ends_with('…'));
    assert_eq!(parsed[1].0, "open");
    assert_eq!(parsed[1].1.chars().count(), MAX_ACTION_LABEL_CHARS);
    assert!(parsed[1].1.ends_with('…'));

    // Raw wire ID sanitization preserves `<>&` and spaces, strips controls/Bidi, never adds '…'.
    assert_eq!(sanitize_raw_wire_id("", 64, 16), "");
    assert_eq!(sanitize_raw_wire_id("app", 64, 0), "");
    assert_eq!(
        sanitize_raw_wire_id("my <app>&\x07\x0B\x0C\u{0085}\u{202E}id", 64, 64),
        "my <app>&id"
    );
    let raw_id_capped = sanitize_raw_wire_id("abcdefghij", 64, 5);
    assert_eq!(raw_id_capped, "abcde");
    assert!(!raw_id_capped.ends_with('…'));
}

#[test]
fn utf8_multibyte_boundaries_and_raw_byte_cap_truncation() {
    assert_eq!(truncate_str_to_bytes("", 0), "");
    assert_eq!(truncate_str_to_bytes("", 5), "");
    assert_eq!(truncate_str_to_bytes("aé中😀", usize::MAX), "aé中😀");
    // 4-byte emoji boundaries must never split a scalar.
    for (cap, exp) in [(0, ""), (1, ""), (2, ""), (3, ""), (4, "😀"), (7, "😀"), (8, "😀😀")] {
        assert_eq!(truncate_str_to_bytes("😀😀", cap), exp, "emoji cap={cap}");
    }
    // Mixed 1+2+3+4 byte UTF-8 sequence (boundaries at 0, 1, 3, 6, 10).
    let mixed = "aé中😀";
    for (cap, exp) in [(1, "a"), (2, "a"), (3, "aé"), (5, "aé"), (6, "aé中"), (9, "aé中"), (10, mixed)] {
        assert_eq!(truncate_str_to_bytes(mixed, cap), exp, "mixed cap={cap}");
    }
    // Raw body byte cap drops a trailing 4-byte emoji cleanly at boundary without ellipsis.
    let raw_body = format!("{}😀", "a".repeat(MAX_RAW_BODY_BYTES - 1));
    let body_out = sanitize_notification_text(&raw_body, MAX_RAW_BODY_BYTES);
    assert_eq!(body_out.len(), MAX_RAW_BODY_BYTES - 1);
    assert!(!body_out.contains('😀') && !body_out.ends_with('…'));
    // Single-line and raw wire ID honor byte boundary before char cap, and keep raw spaces.
    assert_eq!(sanitize_notification_single_line("éé", 3, 10), "é");
    assert_eq!(sanitize_raw_wire_id("éé", 3, 10), "é");
    assert_eq!(sanitize_raw_wire_id("  a\u{202E}b\x07c  ", 64, 5), "  abc");
    assert_eq!(sanitize_raw_wire_id("  a  b  ", 64, 16), "  a  b  ");
}

#[test]
fn markup_comments_pi_broken_tags_and_entity_truncation_edges() {
    // Comments, processing instructions, empty close tag, non-ASCII `<`, and trailing `<`.
    assert_eq!(sanitize_notification_text("a<!--secret-->b<?xml version=\"1.0\"?>c</>d", 64), "abcd");
    assert_eq!(sanitize_notification_text("a<!--unclosed comment", 64), "acomment");
    assert_eq!(sanitize_notification_text("a<br />b</br>c<br0123456789abcdefx>d", 64), "a\nbcd");
    assert_eq!(sanitize_notification_text("a<", 64), "a<");
    assert_eq!(sanitize_notification_text("a<中>b", 64), "a<中>b");
    assert_eq!(sanitize_notification_text("a<span", 64), "a");
    assert_eq!(sanitize_notification_text("a<b\r\nc\td\u{202E}<b>e", 64), "ae");
    assert_eq!(sanitize_notification_text("a <x bcdef", 4), "a b…");
    assert_eq!(sanitize_notification_text("a<br> <x b c", 64), "a\nb c");
    // Entity delimiter stops, malformed/overflow numeric entities, `#X`, and Bidi/WS entities.
    assert_eq!(sanitize_notification_text("a&&amp;b&amp<b>x</b>&amp c&", 64), "a&&b&ampx&amp c&");
    assert_eq!(
        sanitize_notification_text("&;&#;&#x;&#xZZ;&#x110000;&#9999999999;", 64),
        "&;&#;&#x;&#xZZ;&#x110000;&#9999999999;"
    );
    assert_eq!(
        sanitize_notification_text("&#x0a;&#x00a0;&#X41;&#x2028;&#xFEFF;&#x061C;&#x2066;b", 64),
        "A b"
    );
    assert_eq!(sanitize_notification_text("a&01234567890;b", 64), "a&01234567890;b");
    // Truncation inside decoded entity, raw `&`, entity body, and trailing `;`.
    assert_eq!(sanitize_notification_text("ab&amp;", 2), "a…");
    assert_eq!(sanitize_notification_text("ab&foo", 2), "a…");
    assert_eq!(sanitize_notification_text("a&foo", 3), "a&…");
    assert_eq!(sanitize_notification_text("a&zz;", 4), "a&z…");
}
#[test]
fn actions_and_wire_keys_cap_empty_and_fallback_edges() {
    assert!(parse_dbus_actions(&[]).is_empty() && parse_dbus_actions(&["solo".to_string()]).is_empty());
    // Valid pair past MAX_RAW_ACTION_ELEMENTS must never be inspected.
    let mut all_bad = vec![String::new(); MAX_RAW_ACTION_ELEMENTS];
    all_bad.extend(["valid".to_string(), "Valid".to_string()]);
    assert!(parse_dbus_actions(&all_bad).is_empty());
    // Outer ASCII whitespace trims, outer Bidi rejects, UTF-8 char cap, exact raw byte cap.
    assert_eq!(validate_wire_key_exact("\t ok \n", 16), Some("ok".to_string()));
    assert_eq!(validate_wire_key_exact("\u{202E}ok", 16), None);
    let exact_utf8_key = "中".repeat(MAX_ACTION_KEY_CHARS);
    assert_eq!(validate_wire_key_exact(&exact_utf8_key, MAX_ACTION_KEY_CHARS), Some(exact_utf8_key));
    assert_eq!(validate_wire_key_exact(&"中".repeat(MAX_ACTION_KEY_CHARS + 1), MAX_ACTION_KEY_CHARS), None);
    let exact_raw_key = format!("{}ok", " ".repeat(MAX_RAW_HINT_STR_BYTES - 2));
    assert_eq!(validate_wire_key_exact(&exact_raw_key, 16), Some("ok".to_string()));
    // Empty-after-strip label falls back to single-line-collapsed key; markup+CRLF collapses.
    let parsed = parse_dbus_actions(&[
        "a  b".to_string(), "<b></b><i></i>".to_string(),
        "open".to_string(), "<b>Open</b><br/>\r\n\u{202E}now".to_string(),
    ]);
    assert_eq!(parsed, vec![("a  b".to_string(), "a b".to_string()), ("open".to_string(), "Open now".to_string())]);
}
