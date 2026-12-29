//! Exercise all formatting boundaries in memory. No user file access.
use super::*;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-control Unicode whitespace characters (`char::is_whitespace() && !is_control()`).
const NON_CONTROL_UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    let controls: Vec<char> = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect();
    assert_eq!(controls.len(), 65);
    controls
}
#[test]
fn escape_quoted_string_strips_17_bidi_62_controls_and_keeps_18_unicode_ws() {
    assert_eq!(
        escape_quoted_string("a\"b\\c\n\r\t\x00\x07\x7f"),
        r#"a\"b\\c\n\r\t"#
    );
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(escape_quoted_string(&format!("A{ch}B")), "AB", "{ch:?}");
    }
    for ch in all_65_controls() {
        let out = escape_quoted_string(&format!("A{ch}B"));
        match ch {
            '\n' => assert_eq!(out, r"A\nB"),
            '\r' => assert_eq!(out, r"A\rB"),
            '\t' => assert_eq!(out, r"A\tB"),
            _ => assert_eq!(out, "AB", "control {ch:?}"),
        }
    }
    for ws in NON_CONTROL_UNICODE_WS_18 {
        assert_eq!(
            escape_quoted_string(&format!("A{ws}B")),
            format!("A{ws}B"),
            "ws {ws:?}"
        );
    }
    assert_eq!(escape_quoted_string("主题🎧"), "主题🎧");
}

#[test]
fn sanitize_ini_unquoted_and_comment_token_cover_bidi_controls_and_ws() {
    assert_eq!(sanitize_ini_unquoted("k=v,x\n\x00\u{2066}z"), "kvxz");
    assert_eq!(sanitize_comment_token("ok\r\n\u{202E}\x07!"), "ok!");

    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(sanitize_ini_unquoted(&format!("k{ch}v")), "kv", "{ch:?}");
        assert_eq!(sanitize_comment_token(&format!("k{ch}v")), "kv", "{ch:?}");
    }
    for ch in all_65_controls() {
        assert_eq!(sanitize_ini_unquoted(&format!("k{ch}v")), "kv", "{ch:?}");
        assert_eq!(sanitize_comment_token(&format!("k{ch}v")), "kv", "{ch:?}");
    }
    for ws in NON_CONTROL_UNICODE_WS_18 {
        assert_eq!(
            sanitize_ini_unquoted(&format!("k{ws}v")),
            format!("k{ws}v"),
            "ini ws {ws:?}"
        );
        let expected = if matches!(ws, '\u{2028}' | '\u{2029}') {
            "kv".to_string()
        } else {
            format!("k{ws}v")
        };
        assert_eq!(
            sanitize_comment_token(&format!("k{ws}v")),
            expected,
            "comment ws {ws:?}"
        );
    }
}

#[test]
fn escape_lua_string_covers_17_bidi_65_controls_digit_adjacency_and_18_ws() {
    assert_eq!(
        escape_lua_string("a\"b\\c\n\r\t\x000\x07\x7f"),
        r#"a\"b\\c\n\r\t\0000\007\127"#
    );
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(escape_lua_string(&format!("x{ch}y")), "xy", "{ch:?}");
    }
    for ch in all_65_controls() {
        let out = escape_lua_string(&format!("x{ch}y"));
        match ch {
            '\n' => assert_eq!(out, r"x\ny"),
            '\r' => assert_eq!(out, r"x\ry"),
            '\t' => assert_eq!(out, r"x\ty"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                assert_eq!(out, format!("x\\{:03}y", c as u32), "c0/del {c:?}");
            }
            _ => assert_eq!(out, "xy", "c1 {ch:?}"),
        }
    }
    for ws in NON_CONTROL_UNICODE_WS_18 {
        assert_eq!(
            escape_lua_string(&format!("x{ws}y")),
            format!("x{ws}y"),
            "lua ws {ws:?}"
        );
    }
}
