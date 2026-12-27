//! Unit tests for IPC input validators and error-snippet sanitization in `request_handlers`.
//!
//! ## What This File Owns
//! - Boundary, trimming, UTF-8 scalar/byte limit, control-character, and Unicode Bidi checks for
//!   `validate_workspace_name`, `validate_cast_output_name`, and `validate_wallpaper_ipc_path`.
//! - Traversal, allowlist, and length checks for sibling validators invoked by `request_handlers`
//!   (`is_valid_studio_card_id` and `is_valid_iana_timezone`).
//! - Stripping and truncation boundary tests for `sanitize_error_snippet`.
//!
//! ## What This File Does NOT Own
//! - Live GTK4 coordinator dispatch tests (requires a Wayland/display session).

use niridesk_ipc::is_valid_studio_card_id;
use niridesk_sys::is_valid_iana_timezone;
use niridesk_sys::text_sanitize::is_bidi_or_invisible_format;

use super::{
    MAX_IPC_LABEL_CHARS, MAX_WALLPAPER_PATH_BYTES, sanitize_error_snippet,
    validate_cast_output_name, validate_wallpaper_ipc_path, validate_workspace_name,
};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// Canonical 18 non-control non-ASCII Unicode whitespace scalar values (`is_whitespace() && !is_control()`).
const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_c0_del_c1_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

#[test]
fn ipc_validators_reject_empty_bidi_control_and_oversized_inputs() {
    // Workspace names
    assert_eq!(validate_workspace_name("  工作区  "), Ok("工作区".to_string()));
    assert!(validate_workspace_name("   ").is_err());
    assert!(validate_workspace_name("dev\u{202E}evil").is_err());
    assert!(validate_workspace_name("dev\nline2").is_err());
    assert!(validate_workspace_name(&"x".repeat(65)).is_err());
    assert!(validate_workspace_name(&"x".repeat(64)).is_ok());

    // Cast output names
    assert_eq!(validate_cast_output_name(None), Ok(None));
    assert_eq!(
        validate_cast_output_name(Some("  DP-1 ".to_string())),
        Ok(Some("DP-1".to_string()))
    );
    assert!(validate_cast_output_name(Some("   ".to_string())).is_err());
    assert!(validate_cast_output_name(Some("HDMI\u{2066}-1".to_string())).is_err());
    assert!(validate_cast_output_name(Some("DP\0-1".to_string())).is_err());
    assert!(validate_cast_output_name(Some("o".repeat(65))).is_err());

    // Wallpaper IPC paths
    assert_eq!(
        validate_wallpaper_ipc_path(" /nonexistent/wp.png "),
        Ok("/nonexistent/wp.png".to_string())
    );
    assert!(validate_wallpaper_ipc_path("").is_err());
    assert!(validate_wallpaper_ipc_path("/tmp/a\0b.png").is_err());
    assert!(validate_wallpaper_ipc_path("/tmp/a\u{202E}b.png").is_err());
    assert!(validate_wallpaper_ipc_path("/tmp/a\rb.png").is_err());
    assert!(validate_wallpaper_ipc_path(&format!("/{}", "a".repeat(MAX_WALLPAPER_PATH_BYTES))).is_err());
}

#[test]
fn sanitize_error_snippet_strips_bidi_controls_and_caps_length() {
    let raw = "abc\u{202E}\u{0007}\ndef";
    assert_eq!(sanitize_error_snippet(raw, 64), "abc def");

    let long = "甲乙丙丁戊己庚辛";
    assert_eq!(sanitize_error_snippet(long, 4), "甲乙丙丁…");
    assert_eq!(sanitize_error_snippet("ok", 4), "ok");
}

#[test]
fn workspace_name_validator_enforces_exact_scalar_bounds_and_trimming() {
    let err_empty = Err("workspace name must be non-empty");
    for empty in ["", "   ", "\t\r\n", "\u{00A0}\u{3000}"] {
        assert_eq!(validate_workspace_name(empty), err_empty, "empty={empty:?}");
    }

    let ascii_max = "w".repeat(MAX_IPC_LABEL_CHARS);
    assert_eq!(
        validate_workspace_name(&format!("  \t{ascii_max}\r\n  ")),
        Ok(ascii_max.clone())
    );
    assert_eq!(
        validate_workspace_name(&format!("{ascii_max}x")),
        Err("workspace name exceeds 64 characters")
    );

    // Limit is measured in Unicode scalar values, not UTF-8 byte length.
    let cjk_max = "工".repeat(MAX_IPC_LABEL_CHARS);
    assert_eq!(validate_workspace_name(&cjk_max), Ok(cjk_max.clone()));
    assert_eq!(
        validate_workspace_name(&format!("{cjk_max}作")),
        Err("workspace name exceeds 64 characters")
    );

    let emoji_max = "🦀".repeat(MAX_IPC_LABEL_CHARS);
    assert_eq!(validate_workspace_name(&emoji_max), Ok(emoji_max.clone()));
    assert_eq!(
        validate_workspace_name(&format!("{emoji_max}🦀")),
        Err("workspace name exceeds 64 characters")
    );

    assert_eq!(
        validate_workspace_name("  dev / main - 01  "),
        Ok("dev / main - 01".to_string())
    );
}

#[test]
fn workspace_name_validator_rejects_all_17_bidi_and_all_65_controls() {
    let err_hostile = Err("workspace name must contain no control or bidi formatting characters");

    for ch in ALL_17_BIDI {
        assert!(is_bidi_or_invisible_format(ch), "expected bidi {ch:?}");
        assert_eq!(
            validate_workspace_name(&format!("dev{ch}1")),
            err_hostile,
            "wrapped bidi={ch:?}"
        );
        assert_eq!(
            validate_workspace_name(&ch.to_string()),
            err_hostile,
            "solo bidi={ch:?}"
        );
    }

    let mut ctrl_count = 0_usize;
    for ch in all_c0_del_c1_controls() {
        ctrl_count += 1;
        assert_eq!(
            validate_workspace_name(&format!("dev{ch}1")),
            err_hostile,
            "wrapped ctrl={ch:?}"
        );
    }
    assert_eq!(ctrl_count, 65);

    // Safe non-Bidi Unicode punctuation/spacing remains accepted.
    assert_eq!(
        validate_workspace_name("dev\u{202F}1"),
        Ok("dev\u{202F}1".to_string())
    );
    assert_eq!(
        validate_workspace_name("中文\u{200A}组"),
        Ok("中文\u{200A}组".to_string())
    );
}

#[test]
fn cast_output_name_validator_enforces_none_bounds_bidi_and_controls() {
    let err_empty = Err("cast output name must be non-empty");
    let err_len = Err("cast output name exceeds 64 characters");
    let err_hostile = Err("cast output name must contain no control or bidi formatting characters");

    assert_eq!(validate_cast_output_name(None), Ok(None));
    for empty in ["", "   ", "\t\n\r", "\u{00A0}\u{3000}"] {
        assert_eq!(
            validate_cast_output_name(Some(empty.to_string())),
            err_empty,
            "empty={empty:?}"
        );
    }

    let exact_ascii = "D".repeat(MAX_IPC_LABEL_CHARS);
    assert_eq!(
        validate_cast_output_name(Some(format!("  {exact_ascii}  "))),
        Ok(Some(exact_ascii))
    );
    let exact_cjk = "屏".repeat(MAX_IPC_LABEL_CHARS);
    assert_eq!(
        validate_cast_output_name(Some(exact_cjk.clone())),
        Ok(Some(exact_cjk.clone()))
    );
    assert_eq!(
        validate_cast_output_name(Some(format!("{exact_cjk}幕"))),
        err_len
    );
    assert_eq!(
        validate_cast_output_name(Some("o".repeat(MAX_IPC_LABEL_CHARS + 1))),
        err_len
    );

    for ch in ALL_17_BIDI {
        assert_eq!(
            validate_cast_output_name(Some(format!("DP-{ch}1"))),
            err_hostile,
            "bidi={ch:?}"
        );
    }
    for ch in all_c0_del_c1_controls() {
        assert_eq!(
            validate_cast_output_name(Some(format!("DP-{ch}1"))),
            err_hostile,
            "ctrl={ch:?}"
        );
    }
}

#[test]
fn wallpaper_ipc_path_validator_enforces_byte_bounds_bidi_and_controls() {
    let err_empty = Err("wallpaper path must be non-empty");
    let err_len = Err("wallpaper path exceeds 4096 bytes");
    let err_hostile =
        Err("wallpaper path must contain no control, NUL, or bidi formatting characters");

    for empty in ["", "   ", "\t\r\n", "\u{3000}"] {
        assert_eq!(
            validate_wallpaper_ipc_path(empty),
            err_empty,
            "empty={empty:?}"
        );
    }

    // Exact 4096-byte ASCII path (after trimming outer whitespace).
    let max_ascii_path = format!("/{}", "a".repeat(MAX_WALLPAPER_PATH_BYTES - 1));
    assert_eq!(max_ascii_path.len(), MAX_WALLPAPER_PATH_BYTES);
    assert_eq!(
        validate_wallpaper_ipc_path(&format!("  {max_ascii_path}  ")),
        Ok(max_ascii_path)
    );
    assert_eq!(
        validate_wallpaper_ipc_path(&format!("/{}", "a".repeat(MAX_WALLPAPER_PATH_BYTES))),
        err_len
    );

    // Byte-length enforcement with 3-byte UTF-8 scalars (1 + 1365*3 = 4096; 1 + 1366*3 = 4099).
    let max_cjk_chars = (MAX_WALLPAPER_PATH_BYTES - 1) / 3;
    let max_cjk_path = format!("/{}", "壁".repeat(max_cjk_chars));
    assert_eq!(max_cjk_path.len(), MAX_WALLPAPER_PATH_BYTES);
    assert_eq!(validate_wallpaper_ipc_path(&max_cjk_path), Ok(max_cjk_path));
    let over_cjk_path = format!("/{}", "壁".repeat(max_cjk_chars + 1));
    assert!(over_cjk_path.len() > MAX_WALLPAPER_PATH_BYTES);
    assert_eq!(validate_wallpaper_ipc_path(&over_cjk_path), err_len);

    // Safe spaces and Unicode filenames are accepted verbatim after trimming.
    assert_eq!(
        validate_wallpaper_ipc_path(" /home/user/My Wallpapers/星云 (1).png "),
        Ok("/home/user/My Wallpapers/星云 (1).png".to_string())
    );

    // Rejects `..` path components while allowing `..` embedded inside ordinary filenames.
    let err_parent = Err("wallpaper path must not contain parent directory (..) segments");
    for traversal in ["..", "../wp.png", "/tmp/..", "/tmp/a/../b.png", "/home/u/../../etc/passwd"] {
        assert_eq!(validate_wallpaper_ipc_path(traversal), err_parent, "traversal={traversal:?}");
    }
    for dotted in ["/tmp/foo..bar.png", "/tmp/..hidden.png", "/tmp/dir..1/wp...png", "/tmp/end.."] {
        assert_eq!(validate_wallpaper_ipc_path(dotted), Ok(dotted.to_string()), "dotted={dotted:?}");
    }
    for ch in ALL_17_BIDI {
        assert_eq!(
            validate_wallpaper_ipc_path(&format!("/tmp/a{ch}b.png")),
            err_hostile,
            "bidi={ch:?}"
        );
    }
    for ch in all_c0_del_c1_controls() {
        assert_eq!(
            validate_wallpaper_ipc_path(&format!("/tmp/a{ch}b.png")),
            err_hostile,
            "ctrl={ch:?}"
        );
    }
}

#[test]
fn studio_card_id_validator_rejects_traversal_upper_bidi_control_and_oversized() {
    let max_id = "0".repeat(MAX_IPC_LABEL_CHARS);
    for valid in ["a", "perf_mode-1", "abc-123_xyz", max_id.as_str()] {
        assert!(is_valid_studio_card_id(valid), "expected valid: {valid:?}");
    }

    let oversized = "a".repeat(MAX_IPC_LABEL_CHARS + 1);
    for invalid in [
        "",
        " ",
        "card id",
        "Perf",
        "aB",
        oversized.as_str(),
        "..",
        "../etc/passwd",
        "a/b",
        "a\\b",
        "a.b",
        "card?x=1",
        "card#frag",
        "card\0id",
        "card\nid",
        "card\u{202E}id",
        "card\u{200B}id",
        "卡片",
        "café",
        "🦀",
    ] {
        assert!(
            !is_valid_studio_card_id(invalid),
            "expected invalid: {invalid:?}"
        );
    }
}

#[test]
fn iana_timezone_validator_rejects_traversal_empty_hostile_and_oversized() {
    // Keep UTC check tolerant of minimal chroots without tzdata while still asserting trim parity.
    assert_eq!(
        is_valid_iana_timezone("  UTC  "),
        is_valid_iana_timezone("UTC")
    );

    let oversized = "A".repeat(MAX_IPC_LABEL_CHARS + 1);
    let oversized_nested = format!("UTC/{}", "x".repeat(MAX_IPC_LABEL_CHARS - 2));
    for invalid in [
        "",
        "   ",
        "/UTC",
        "UTC/",
        "/Asia/Shanghai",
        "..",
        "../etc/passwd",
        "Asia/../UTC",
        "America/..",
        "Asia//Shanghai",
        "//UTC",
        oversized.as_str(),
        oversized_nested.as_str(),
        "UTC\0",
        "UTC\n",
        "UTC\u{202E}",
        "Asia/\u{2066}Tokyo",
        "UTC;id",
        "UTC$HOME",
        "UTC:1",
        "Asia\\Tokyo",
        "UTC space",
        "亚洲/上海",
        "UTC🦀",
    ] {
        assert!(
            !is_valid_iana_timezone(invalid),
            "expected invalid tz: {invalid:?}"
        );
    }
}

#[test]
fn sanitize_error_snippet_handles_zero_cap_unicode_and_all_hostile_chars() {
    // Zero cap emits '…' only when at least one non-stripped scalar is encountered.
    assert_eq!(sanitize_error_snippet("", 0), "");
    assert_eq!(sanitize_error_snippet("\u{202E}\u{0007}\n", 0), "");
    assert_eq!(sanitize_error_snippet("a", 0), "…");

    // Exact cap never appends an ellipsis; trailing stripped chars do not trigger truncation.
    assert_eq!(sanitize_error_snippet("abcd", 4), "abcd");
    assert_eq!(sanitize_error_snippet("🦀🚀✨🌟", 4), "🦀🚀✨🌟");
    assert_eq!(sanitize_error_snippet("🦀🚀✨🌟🎯", 4), "🦀🚀✨🌟…");
    assert_eq!(sanitize_error_snippet("abcd\u{202E}\x00\n\x1b", 4), "abcd");
    assert_eq!(sanitize_error_snippet("ab\u{202E}c\x07d\u{FEFF}", 4), "abcd");

    // All Unicode/ASCII whitespace (including \t, \r, \n) collapses to a single ASCII space and trims edges.
    assert_eq!(
        sanitize_error_snippet("err: bad\tpath\r\nnow", 64),
        "err: bad path now"
    );
    assert_eq!(sanitize_error_snippet("  \u{202E}ok  ", 64), "ok");
    assert_eq!(sanitize_error_snippet("a b", 2), "a…");

    // Exhaustive strip of all 17 Bidi + 65 C0/DEL/C1 controls (6 whitespace controls collapse to ' ').
    let mut hostile = String::from("ok");
    hostile.extend(ALL_17_BIDI);
    hostile.extend(all_c0_del_c1_controls());
    hostile.push('!');
    assert_eq!(sanitize_error_snippet(&hostile, MAX_IPC_LABEL_CHARS), "ok !");

    // IPC label cap (64 scalars) boundary.
    let exact_64 = "x".repeat(MAX_IPC_LABEL_CHARS);
    assert_eq!(sanitize_error_snippet(&exact_64, MAX_IPC_LABEL_CHARS), exact_64);
    assert_eq!(
        sanitize_error_snippet(&format!("{exact_64}y"), MAX_IPC_LABEL_CHARS),
        format!("{exact_64}…")
    );
    let accented_100 = "é".repeat(100);
    assert_eq!(
        sanitize_error_snippet(&accented_100, MAX_IPC_LABEL_CHARS),
        format!("{}…", "é".repeat(MAX_IPC_LABEL_CHARS))
    );
}

#[test]
fn ipc_validators_and_snippet_handle_all_18_non_control_unicode_whitespace_chars() {
    assert_eq!(ALL_18_UNICODE_WS.len(), 18);
    for ws in ALL_18_UNICODE_WS {
        assert!(
            ws.is_whitespace() && !ws.is_control() && !is_bidi_or_invisible_format(ws),
            "unexpected unicode ws classification for {ws:?}"
        );

        let solo = ws.to_string();
        assert_eq!(
            validate_workspace_name(&solo),
            Err("workspace name must be non-empty"),
            "ws solo workspace={ws:?}"
        );
        assert_eq!(
            validate_workspace_name(&format!("{ws}dev{ws}")),
            Ok("dev".to_string()),
            "ws outer workspace={ws:?}"
        );
        assert_eq!(
            validate_workspace_name(&format!("dev{ws}1")),
            Ok(format!("dev{ws}1")),
            "ws inner workspace={ws:?}"
        );

        assert_eq!(
            validate_cast_output_name(Some(solo.clone())),
            Err("cast output name must be non-empty"),
            "ws solo cast={ws:?}"
        );
        assert_eq!(
            validate_cast_output_name(Some(format!("{ws}DP-1{ws}"))),
            Ok(Some("DP-1".to_string())),
            "ws outer cast={ws:?}"
        );
        assert_eq!(
            validate_cast_output_name(Some(format!("DP{ws}1"))),
            Ok(Some(format!("DP{ws}1"))),
            "ws inner cast={ws:?}"
        );

        assert_eq!(
            validate_wallpaper_ipc_path(&solo),
            Err("wallpaper path must be non-empty"),
            "ws solo wp={ws:?}"
        );
        assert_eq!(
            validate_wallpaper_ipc_path(&format!("{ws}/tmp/wp.png{ws}")),
            Ok("/tmp/wp.png".to_string()),
            "ws outer wp={ws:?}"
        );
        assert_eq!(
            validate_wallpaper_ipc_path(&format!("/tmp/a{ws}b.png")),
            Ok(format!("/tmp/a{ws}b.png")),
            "ws inner wp={ws:?}"
        );

        // All 18 non-control non-ASCII Unicode whitespace chars (including U+2028 LINE SEPARATOR
        // and U+2029 PARAGRAPH SEPARATOR) collapse to a single ASCII space in error echoes.
        assert_eq!(
            sanitize_error_snippet(&format!("a{ws}b"), MAX_IPC_LABEL_CHARS),
            "a b",
            "ws snippet={ws:?}"
        );
        assert_eq!(
            sanitize_error_snippet(&ws.to_string(), MAX_IPC_LABEL_CHARS),
            "",
            "ws solo snippet={ws:?}"
        );
    }
}

#[test]
fn ipc_validators_enforce_solo_control_precedence_emoji_bytes_and_sibling_sweeps() {
    // Solo control chars: whitespace controls (\t, \n, \x0B, \x0C, \r, \u{0085}) are trimmed
    // into the empty-input error first, while all other 59 controls hit the hostile-char error.
    let mut ctrl_count = 0_usize;
    let mut ws_ctrl_count = 0_usize;
    for ch in all_c0_del_c1_controls() {
        ctrl_count += 1;
        let solo = ch.to_string();
        if ch.is_whitespace() {
            ws_ctrl_count += 1;
            assert_eq!(
                validate_workspace_name(&solo),
                Err("workspace name must be non-empty"),
                "solo ws ctrl={ch:?}"
            );
            assert_eq!(
                validate_cast_output_name(Some(solo.clone())),
                Err("cast output name must be non-empty"),
                "solo ws ctrl={ch:?}"
            );
            assert_eq!(
                validate_wallpaper_ipc_path(&solo),
                Err("wallpaper path must be non-empty"),
                "solo ws ctrl={ch:?}"
            );
        } else {
            assert_eq!(
                validate_workspace_name(&solo),
                Err("workspace name must contain no control or bidi formatting characters"),
                "solo ctrl={ch:?}"
            );
            assert_eq!(
                validate_cast_output_name(Some(solo.clone())),
                Err("cast output name must contain no control or bidi formatting characters"),
                "solo ctrl={ch:?}"
            );
            assert_eq!(
                validate_wallpaper_ipc_path(&solo),
                Err("wallpaper path must contain no control, NUL, or bidi formatting characters"),
                "solo ctrl={ch:?}"
            );
        }
    }
    assert_eq!(ctrl_count, 65);
    assert_eq!(ws_ctrl_count, 6);

    // Length check runs before control/Bidi checks on oversized hostile payloads.
    let oversized_ws = format!("{}\u{202E}", "w".repeat(MAX_IPC_LABEL_CHARS));
    assert_eq!(
        validate_workspace_name(&oversized_ws),
        Err("workspace name exceeds 64 characters")
    );
    assert_eq!(
        validate_cast_output_name(Some(oversized_ws)),
        Err("cast output name exceeds 64 characters")
    );
    let oversized_wp = format!("/{}\0", "a".repeat(MAX_WALLPAPER_PATH_BYTES));
    assert_eq!(
        validate_wallpaper_ipc_path(&oversized_wp),
        Err("wallpaper path exceeds 4096 bytes")
    );

    // 4-byte UTF-8 emoji byte-length boundary for wallpaper IPC paths (1 + 1023*4 = 4093 <= 4096).
    let emoji_ok = format!("/{}", "🦀".repeat((MAX_WALLPAPER_PATH_BYTES - 1) / 4));
    assert_eq!(emoji_ok.len(), 4093);
    assert_eq!(validate_wallpaper_ipc_path(&emoji_ok), Ok(emoji_ok));
    let emoji_over = format!("/{}", "🦀".repeat(((MAX_WALLPAPER_PATH_BYTES - 1) / 4) + 1));
    assert_eq!(emoji_over.len(), 4097);
    assert_eq!(
        validate_wallpaper_ipc_path(&emoji_over),
        Err("wallpaper path exceeds 4096 bytes")
    );

    // `validate_wallpaper_ipc_path` rejects relative paths and literal backslashes.
    assert_eq!(
        validate_wallpaper_ipc_path("wp.png"),
        Err("wallpaper path must be absolute")
    );
    assert_eq!(
        validate_wallpaper_ipc_path("a\\..\\b.png"),
        Err("wallpaper path must not contain backslashes")
    );
    assert_eq!(
        validate_wallpaper_ipc_path("/tmp/a\\b.png"),
        Err("wallpaper path must not contain backslashes")
    );

    // Exhaustive Bidi, control, and Unicode WS sweep for sibling validators.
    for ch in ALL_17_BIDI
        .into_iter()
        .chain(all_c0_del_c1_controls())
        .chain(ALL_18_UNICODE_WS)
    {
        assert!(!is_valid_studio_card_id(&format!("card{ch}1")), "card={ch:?}");
        assert!(!is_valid_iana_timezone(&format!("UTC{ch}1")), "tz={ch:?}");
    }
}

#[test]
fn sanitize_error_snippet_and_validator_messages_stay_single_lang_and_safe() {
    // Cap edge cases: `max_chars == 1` and `usize::MAX` (no overflow).
    assert_eq!(sanitize_error_snippet("a", 1), "a");
    assert_eq!(sanitize_error_snippet("ab", 1), "a…");
    assert_eq!(sanitize_error_snippet("\u{202E}a\x00", 1), "a");
    assert_eq!(sanitize_error_snippet("\u{202E}ab", 1), "a…");
    assert_eq!(sanitize_error_snippet("e\u{0301}x", 2), "e\u{0301}…");
    assert_eq!(sanitize_error_snippet("ok\u{202E}\x07!", usize::MAX), "ok!");

    // All static validator error strings must remain pure ASCII English with zero CJK/Bidi/controls.
    let errs = [
        validate_workspace_name("").unwrap_err(),
        validate_workspace_name(&"w".repeat(MAX_IPC_LABEL_CHARS + 1)).unwrap_err(),
        validate_workspace_name("w\u{202E}").unwrap_err(),
        validate_cast_output_name(Some(" ".to_string())).unwrap_err(),
        validate_cast_output_name(Some("o".repeat(MAX_IPC_LABEL_CHARS + 1))).unwrap_err(),
        validate_cast_output_name(Some("o\0".to_string())).unwrap_err(),
        validate_wallpaper_ipc_path("").unwrap_err(),
        validate_wallpaper_ipc_path(&format!("/{}", "a".repeat(MAX_WALLPAPER_PATH_BYTES)))
            .unwrap_err(),
        validate_wallpaper_ipc_path("/a\0b").unwrap_err(),
        validate_wallpaper_ipc_path("/a/../b").unwrap_err(),
        validate_wallpaper_ipc_path("wp.png").unwrap_err(),
        validate_wallpaper_ipc_path("/a\\b.png").unwrap_err(),
    ];
    for msg in errs {
        assert!(!msg.is_empty());
        assert!(msg.is_ascii(), "expected pure ASCII error msg: {msg:?}");
        assert!(
            !msg.chars()
                .any(|c| c.is_control() || is_bidi_or_invisible_format(c)),
            "error msg contains control/bidi: {msg:?}"
        );
    }
}
