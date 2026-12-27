//! Unit tests for `configs_audit::kernel_modules::user_env_card`.
//!
//! What this file owns: deterministic pure headless tests (no GTK display required) covering
//! Bidi/control-char sanitization, secret-key masking boundaries, localized copy/error/preset
//! tooltip purity, and `UserEnvState` / `invoke_render_weak` concurrency and re-entrancy guards.
//! What this file does NOT own: widget integration tests requiring a live Wayland/GTK display.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{UserEnvPreset, curated_user_env_presets};

use super::format_and_sanitize::{
    SENSITIVE_VALUE_MASK, USER_ENV_ERROR_MAX_CHARS, USER_ENV_KEY_MAX_CHARS,
    USER_ENV_PATH_MAX_CHARS, USER_ENV_VALUE_MAX_CHARS, default_user_env_status_copy,
    format_env_value_display, format_user_env_count_badge, format_user_env_io_error,
    is_sensitive_env_key, sanitize_user_env_display, user_env_preset_tooltip,
};
use super::state_and_persist::{UserEnvState, WeakVoidSyncHook, invoke_render_weak};

type RenderSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
type SanitizeCase = (&'static str, usize, &'static str);
type EnvDisplayCase = (&'static str, &'static str, usize, &'static str);

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

fn is_ws_control(ch: char) -> bool {
    matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}')
}

const CURATED_OVERRIDE_KEYS: [&str; 6] = [
    "EDITOR",
    "PROTON_ENABLE_WAYLAND",
    "ELECTRON_OZONE_PLATFORM_HINT",
    "SDL_VIDEODRIVER",
    "MOZ_ENABLE_WAYLAND",
    "QT_QPA_PLATFORM",
];

const _: () = {
    assert!(USER_ENV_KEY_MAX_CHARS > 0);
    assert!(USER_ENV_ERROR_MAX_CHARS > 0);
    assert!(USER_ENV_PATH_MAX_CHARS >= USER_ENV_KEY_MAX_CHARS);
    assert!(USER_ENV_VALUE_MAX_CHARS >= USER_ENV_KEY_MAX_CHARS);
    assert!(USER_ENV_VALUE_MAX_CHARS >= USER_ENV_ERROR_MAX_CHARS);
    assert!(!SENSITIVE_VALUE_MASK.is_empty());
};

fn assert_clean_single_line(text: &str) {
    assert!(!text.chars().any(char::is_control), "control char in {text:?}");
    for ch in ALL_17_BIDI {
        assert!(!text.contains(ch), "bidi char {ch:?} in {text:?}");
    }
}

fn assert_single_language(loc: UiLocale, text: &str) {
    validate_single_language_copy(loc, text).unwrap_or_else(|e| {
        panic!("copy failed single-language audit for {loc:?}: {text:?} ({e})")
    });
}

#[test]
fn sanitize_user_env_display_strips_bidi_controls_collapses_ws_and_trims_ellipsis() {
    let dirty = "  \u{202E}ENV_\u{2066}VAL\u{2069}\r\n\0\u{001B}\u{0085}\u{200E}\u{200F}\u{061C}   next  ";
    let clean = sanitize_user_env_display(dirty, 128);
    assert_eq!(clean, "ENV_VAL next");
    assert_clean_single_line(&clean);

    // Bare \r, \n, \t collapse to ' ' BEFORE `is_control()` drops remaining controls.
    let cases: [SanitizeCase; 8] = [
        ("foo\nbar\tbaz\rqux", 128, "foo bar baz qux"),
        ("hello world", 7, "hello…"),
        ("hello world", 6, "hello…"),
        ("hello", 5, "hello"),
        ("hello", 0, ""),
        ("hello", 1, "…"),
        ("你好世界测试", 4, "你好世…"),
        (" \u{000B}\u{000C}\u{00A0}\u{3000}\x07\x7f ", 64, ""),
    ];
    for (raw, max_chars, expected) in cases {
        assert_eq!(sanitize_user_env_display(raw, max_chars), expected);
    }

    for ch in ALL_17_BIDI {
        assert_eq!(sanitize_user_env_display(&ch.to_string(), 16), "");
        assert_eq!(
            sanitize_user_env_display(&format!("A{ch}B"), 16),
            "AB"
        );
    }
}

#[test]
fn is_sensitive_env_key_matches_segments_compounds_and_preserves_ordinary_keys() {
    for secret_key in [
        // Exact & plural segment matches (case-insensitive + trimmed)
        "TOKEN",
        "TOKENS",
        "SECRET",
        "SECRETS",
        "PASSWORD",
        "PASSWD",
        "PASSPHRASE",
        "APIKEY",
        "CREDENTIAL",
        "CREDENTIALS",
        "BEARER",
        "  github_token  ",
        "my_apikey",
        "___token___",
        "foo__bearer__bar",
        // Compound substring matches
        "API_KEY",
        "OPENAI_API_KEY_V2",
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "APP_SECRET_KEY",
        "SSH_PRIVATE_KEY_PEM",
        "SESSION_KEY_ROTATION",
        "OAUTH_AUTH_KEY",
        "JWT_SIGNING_KEY_ID",
        "ENCRYPTION_KEY_B64",
        "CLIENT_SECRET",
        "PGPASSWORD",
        "DB_PASSWD_HASH",
        "SSL_PASSPHRASE_FILE",
    ] {
        assert!(is_sensitive_env_key(secret_key), "{secret_key:?} must mask");
    }

    for normal_key in [
        "",
        "   \t\n",
        "_",
        "___",
        "EDITOR",
        "PWD",
        "OLDPWD",
        "KEY",
        "KEYMAP",
        "HOTKEY",
        "SSH_AUTH_SOCK",
        "PROTON_ENABLE_WAYLAND",
        "QT_QPA_PLATFORM",
        "GTK_THEME",
        "XDG_SESSION_ID",
        "AUTHORIZATION",
    ] {
        assert!(
            !is_sensitive_env_key(normal_key),
            "{normal_key:?} must stay visible"
        );
    }

    // Canonical 17 Bidi/invisible format chars must be stripped before matching so they cannot
    // bypass secret masking when prepended, appended, or embedded inside a secret key name.
    for ch in ALL_17_BIDI {
        let cases = [
            format!("{ch}TOKEN"),
            format!("TOKEN{ch}"),
            format!("TO{ch}KEN"),
            format!("API{ch}_KEY"),
            format!("{ch}  github_token  {ch}"),
        ];
        for bidi_secret in cases {
            assert!(
                is_sensitive_env_key(&bidi_secret),
                "{bidi_secret:?} must mask after stripping {ch:?}"
            );
            assert_eq!(
                format_env_value_display(&bidi_secret, "s3cr3t", 64),
                SENSITIVE_VALUE_MASK
            );
        }
        assert!(
            !is_sensitive_env_key(&format!("{ch}EDITOR")),
            "ordinary key wrapped in {ch:?} must stay visible"
        );
    }

    // Keys longer than `USER_ENV_KEY_MAX_CHARS` still mask on raw suffix before any truncation.
    let long_secret_key = format!("{}_TOKEN", "A".repeat(USER_ENV_KEY_MAX_CHARS + 16));
    assert!(is_sensitive_env_key(&long_secret_key));
    assert_eq!(
        format_env_value_display(&long_secret_key, "s3cr3t", 64),
        SENSITIVE_VALUE_MASK
    );

    // Heuristic intentionally does not split attached digits or prefixes without underscores.
    for unmasked_edge in ["USER_TOKEN2", "MYAPIKEY"] {
        assert!(!is_sensitive_env_key(unmasked_edge));
    }
}

#[test]
fn format_env_value_display_masks_secrets_constantly_and_sanitizes_plain_values() {
    let cases: [EnvDisplayCase; 8] = [
        ("GITHUB_TOKEN", "", 64, SENSITIVE_VALUE_MASK),
        ("GITHUB_TOKEN", "x", 0, SENSITIVE_VALUE_MASK),
        ("GITHUB_TOKEN", "x", 1, SENSITIVE_VALUE_MASK),
        ("openai_api_key", "sk-secret\n\u{202E}", 4, SENSITIVE_VALUE_MASK),
        ("EDITOR", "nvim", 64, "nvim"),
        ("QT_QPA_PLATFORM", "wayland\nxcb", 64, "wayland xcb"),
        ("EDITOR", "very-long-editor-value", 10, "very-long…"),
        ("EDITOR", "nvim", 0, ""),
    ];
    for (key, raw_val, cap, expected) in cases {
        assert_eq!(format_env_value_display(key, raw_val, cap), expected);
    }

    // Mask length never reveals underlying secret length.
    let short = format_env_value_display("API_KEY", "a", 256);
    let long = format_env_value_display("API_KEY", &"s".repeat(512), 256);
    assert_eq!(short, long);
    assert_eq!(short.chars().count(), 8);
}

#[test]
fn count_badge_status_copy_and_io_errors_cover_locales_caps_and_sanitization() {
    for count in [0, 1, 2, 42, usize::MAX] {
        let zh = format_user_env_count_badge(count, UiLocale::ZhCn);
        let en = format_user_env_count_badge(count, UiLocale::EnUs);
        assert_eq!(zh, format!("{count} 项变量"));
        assert_eq!(en, format!("{count} Vars"));
        assert_single_language(UiLocale::ZhCn, &zh);
        assert_single_language(UiLocale::EnUs, &en);
    }

    let exact_err = "e".repeat(USER_ENV_ERROR_MAX_CHARS);
    let over_err = format!("{exact_err}Z");
    let over_cjk_err = format!("{}误", "错".repeat(USER_ENV_ERROR_MAX_CHARS));
    let spaced_edge = format!("{} tail", "a".repeat(USER_ENV_ERROR_MAX_CHARS - 2));

    for loc in UiLocale::ALL {
        let status = default_user_env_status_copy(loc);
        assert!(status.contains("61-niridesk-user-env.conf"));
        assert_clean_single_line(status);
        assert_single_language(loc, status);

        let save_fallback = format_user_env_io_error(loc, true, "");
        let load_fallback = format_user_env_io_error(loc, false, "");
        assert_ne!(save_fallback, load_fallback);
        assert_single_language(loc, &save_fallback);
        assert_single_language(loc, &load_fallback);

        for is_save in [true, false] {
            let (prefix, fallback) = match (loc, is_save) {
                (UiLocale::ZhCn, true) => ("保存环境变量失败：", "保存环境变量失败：未知错误"),
                (UiLocale::EnUs, true) => (
                    "Failed saving environment drop-in: ",
                    "Failed saving environment drop-in: unknown error",
                ),
                (UiLocale::ZhCn, false) => ("读取会话环境变量失败：", "读取会话环境变量失败：未知错误"),
                (UiLocale::EnUs, false) => (
                    "Failed loading environment drop-in: ",
                    "Failed loading environment drop-in: unknown error",
                ),
            };
            for blank in ["", "  \t\r\n", "\u{202E}\u{2066}\x07\x1b"] {
                assert_eq!(format_user_env_io_error(loc, is_save, blank), fallback);
            }

            let raw_err = match loc {
                UiLocale::ZhCn => "写入失败\u{202E}\n请检查权限",
                UiLocale::EnUs => "Write failed\u{202E}\nCheck permissions",
            };
            let formatted = format_user_env_io_error(loc, is_save, raw_err);
            assert_clean_single_line(&formatted);
            assert_single_language(loc, &formatted);
            match loc {
                UiLocale::ZhCn => assert!(formatted.contains("写入失败 请检查权限")),
                UiLocale::EnUs => assert!(formatted.contains("Write failed Check permissions")),
            }

            let exact = format_user_env_io_error(loc, is_save, &exact_err);
            assert_eq!(exact.strip_prefix(prefix), Some(exact_err.as_str()));
            assert!(!exact.ends_with('…'));

            let over = format_user_env_io_error(loc, is_save, &over_err);
            let over_payload = over.strip_prefix(prefix).expect("prefix preserved");
            assert!(over_payload.ends_with('…'));
            assert_eq!(over_payload.chars().count(), USER_ENV_ERROR_MAX_CHARS);
            assert!(!over_payload.contains('Z'));

            let over_cjk = format_user_env_io_error(loc, is_save, &over_cjk_err);
            let cjk_payload = over_cjk.strip_prefix(prefix).expect("prefix preserved");
            assert!(cjk_payload.ends_with('…'));
            assert_eq!(cjk_payload.chars().count(), USER_ENV_ERROR_MAX_CHARS);

            let spaced = format_user_env_io_error(loc, is_save, &spaced_edge);
            assert!(spaced.ends_with('…'));
            assert!(!spaced.ends_with(" …"));
        }
    }
}

#[test]
fn user_env_preset_tooltips_pass_strict_single_language_audit_and_fallback() {
    let presets = curated_user_env_presets();
    assert_eq!(presets.len(), CURATED_OVERRIDE_KEYS.len());

    for preset in presets {
        assert!(
            CURATED_OVERRIDE_KEYS.contains(&preset.key),
            "preset {:?} lacks explicit ZhCn allowlist override",
            preset.key
        );
        let zh = user_env_preset_tooltip(preset, UiLocale::ZhCn);
        let en = user_env_preset_tooltip(preset, UiLocale::EnUs);
        assert!(!zh.is_empty());
        assert!(!en.is_empty());
        assert_ne!(zh, en);
        assert_clean_single_line(zh);
        assert_clean_single_line(en);
        assert_single_language(UiLocale::ZhCn, zh);
        assert_single_language(UiLocale::EnUs, en);
        assert_eq!(en, preset.desc_en);
    }

    let custom = UserEnvPreset {
        key: "CUSTOM_SESSION_OPTION",
        suggested_value: "1",
        desc_zh: "自定义会话选项说明",
        desc_en: "Custom session option description",
    };
    assert_eq!(
        user_env_preset_tooltip(&custom, UiLocale::ZhCn),
        custom.desc_zh
    );
    assert_eq!(
        user_env_preset_tooltip(&custom, UiLocale::EnUs),
        custom.desc_en
    );
}

#[test]
fn user_env_state_defaults_clone_aliasing_and_generation_wrap() {
    let state = UserEnvState::new();
    assert!(state.vars.borrow().is_empty());
    assert!(!state.probed_once.get());
    assert!(!state.loaded_ok.get());
    assert!(!state.busy.get());
    assert_eq!(state.load_gen.get(), 0);

    let cloned = state.clone();
    assert_eq!(state.next_gen(), 1);
    assert_eq!(cloned.next_gen(), 2);
    assert_eq!(state.load_gen.get(), 2);

    cloned.probed_once.set(true);
    cloned.loaded_ok.set(true);
    cloned.busy.set(true);
    assert!(state.probed_once.get());
    assert!(state.loaded_ok.get());
    assert!(state.busy.get());

    // Monotonic wrap at u64::MAX must not panic in debug builds.
    state.load_gen.set(u64::MAX);
    assert_eq!(state.next_gen(), 0);
    assert_eq!(state.next_gen(), 1);
}

#[test]
fn invoke_render_weak_handles_expired_empty_live_and_reentrant_teardown() {
    // Dropped slot is a safe no-op.
    let expired: WeakVoidSyncHook = {
        let temp: RenderSlot = Rc::new(RefCell::new(None));
        Rc::downgrade(&temp)
    };
    invoke_render_weak(&expired);

    // Live empty slot is a safe no-op.
    let slot: RenderSlot = Rc::new(RefCell::new(None));
    let weak = Rc::downgrade(&slot);
    invoke_render_weak(&weak);

    // Callback fires and may mutably clear its own slot without `BorrowMutError`.
    let calls = Rc::new(Cell::new(0usize));
    {
        let calls_c = Rc::clone(&calls);
        let slot_clear = Rc::clone(&slot);
        *slot.borrow_mut() = Some(Rc::new(move || {
            calls_c.set(calls_c.get() + 1);
            *slot_clear.borrow_mut() = None;
        }));
    }
    invoke_render_weak(&weak);
    assert_eq!(calls.get(), 1);
    assert!(slot.borrow().is_none());

    // Calling again after self-clearing is a safe no-op.
    invoke_render_weak(&weak);
    assert_eq!(calls.get(), 1);
}

#[test]
fn sanitize_user_env_display_covers_all_65_controls_and_18_unicode_ws() {
    let mut ctrl_count = 0usize;
    for ch in all_65_controls() {
        ctrl_count += 1;
        let expected = if is_ws_control(ch) { "A B" } else { "AB" };
        assert_eq!(
            sanitize_user_env_display(&format!("A{ch}B"), 16),
            expected,
            "control {ch:?}"
        );
        assert_eq!(sanitize_user_env_display(&ch.to_string(), 16), "");
        assert_clean_single_line(&sanitize_user_env_display(&format!("{ch}x{ch}"), 16));
    }
    assert_eq!(ctrl_count, 65);

    for ch in ALL_18_UNICODE_WS {
        assert!(ch.is_whitespace() && !ch.is_control() && !ch.is_ascii(), "bad ws {ch:?}");
        assert_eq!(sanitize_user_env_display(&format!("A{ch}B"), 16), "A B", "ws {ch:?}");
        assert_eq!(sanitize_user_env_display(&ch.to_string(), 16), "", "ws only {ch:?}");
        assert_eq!(
            sanitize_user_env_display(&format!("{ch}x{ch}y{ch}"), 16),
            "x y",
            "ws wrap {ch:?}"
        );
    }

    // Scalar-safe truncation around 4-byte emoji + space-before-ellipsis trimming.
    assert_eq!(sanitize_user_env_display("🦀é你a", 3), "🦀é…");
    assert_eq!(sanitize_user_env_display("🦀é你", 3), "🦀é你");
    assert_eq!(sanitize_user_env_display("a b", 2), "a…");
    assert_eq!(sanitize_user_env_display("alpha\u{200B}", 5), "alpha");
    assert_eq!(sanitize_user_env_display("alpha \x07", 5), "alpha");
}

#[test]
fn is_sensitive_env_key_handles_controls_unicode_ws_and_boundary_cases() {
    let mut ctrl_count = 0usize;
    for ch in all_65_controls() {
        ctrl_count += 1;
        let wrapped = format!("{ch}TOKEN{ch}");
        // All 65 C0/DEL/C1 controls (WS and non-WS) are stripped before matching so they cannot
        // bypass secret masking when wrapped around or embedded inside a sensitive key name.
        assert!(is_sensitive_env_key(&wrapped), "ctrl {ch:?} must mask");
        assert!(
            is_sensitive_env_key(&format!("TO{ch}KEN")),
            "embedded ctrl {ch:?} must mask"
        );
        assert!(
            !is_sensitive_env_key(&format!("{ch}EDITOR{ch}")),
            "ordinary key wrapped in {ch:?} must stay visible"
        );
    }
    assert_eq!(ctrl_count, 65);

    // Non-control non-ASCII Unicode whitespace is trimmed at edges by `str::trim()`,
    // so wrapped secret keys still mask cleanly.
    for ch in ALL_18_UNICODE_WS {
        assert!(is_sensitive_env_key(&format!("{ch}TOKEN{ch}")), "ws {ch:?} must mask");
        assert!(
            !is_sensitive_env_key(&format!("{ch}EDITOR{ch}")),
            "ordinary key wrapped in ws {ch:?} must stay visible"
        );
        assert_eq!(
            format_env_value_display(&format!("{ch}API_KEY{ch}"), "s3cr3t", 64),
            SENSITIVE_VALUE_MASK
        );
    }

    // All-18 Unicode WS alone or combined with Bidi must never mask.
    let ws_only: String = ALL_18_UNICODE_WS.into_iter().chain(ALL_17_BIDI).collect();
    assert!(!is_sensitive_env_key(&ws_only));

    // Additional compound & negative boundary checks.
    for should_mask in ["API_KEY2", "CLIENT_SECRET_V2", "MY_BEARER_TOKEN", "AUTH_KEY_PEM"] {
        assert!(is_sensitive_env_key(should_mask), "{should_mask:?} must mask");
    }
    for stays_visible in ["DB_PASS", "SECRET2"] {
        assert!(!is_sensitive_env_key(stays_visible), "{stays_visible:?} must stay visible");
    }
}

#[test]
fn io_error_formatter_strips_all_65_controls_17_bidi_and_18_unicode_ws() {
    for loc in UiLocale::ALL {
        let (head, tail, expected) = match loc {
            UiLocale::ZhCn => ("错误", "尾", "错误 尾"),
            UiLocale::EnUs => ("err", "tail", "err tail"),
        };
        let mut hostile = String::from(head);
        hostile.extend(ALL_17_BIDI);
        hostile.extend(all_65_controls());
        hostile.extend(ALL_18_UNICODE_WS);
        hostile.push_str(tail);

        for is_save in [true, false] {
            let formatted = format_user_env_io_error(loc, is_save, &hostile);
            assert_clean_single_line(&formatted);
            assert_single_language(loc, &formatted);
            let (prefix, fallback) = match (loc, is_save) {
                (UiLocale::ZhCn, true) => ("保存环境变量失败：", "保存环境变量失败：未知错误"),
                (UiLocale::EnUs, true) => (
                    "Failed saving environment drop-in: ",
                    "Failed saving environment drop-in: unknown error",
                ),
                (UiLocale::ZhCn, false) => ("读取会话环境变量失败：", "读取会话环境变量失败：未知错误"),
                (UiLocale::EnUs, false) => (
                    "Failed loading environment drop-in: ",
                    "Failed loading environment drop-in: unknown error",
                ),
            };
            assert_eq!(
                formatted.strip_prefix(prefix),
                Some(expected),
                "expected controls/ws collapsed between head and tail"
            );
            // Blank/control/Bidi-only `raw_err` emits the localized unknown-error fallback.
            let ws_only: String = ALL_18_UNICODE_WS.into_iter().chain(ALL_17_BIDI).collect();
            assert_eq!(format_user_env_io_error(loc, is_save, &ws_only), fallback);
        }
    }
}

#[test]
fn user_env_preset_tooltip_fallback_and_invoke_render_weak_replacement() {
    // Non-allowlisted keys (including case/Bidi variants) fall back to `preset.desc_zh`.
    let custom = UserEnvPreset {
        key: "editor",
        suggested_value: "vim",
        desc_zh: "小写回退说明",
        desc_en: "Lowercase fallback",
    };
    assert_eq!(user_env_preset_tooltip(&custom, UiLocale::ZhCn), "小写回退说明");
    assert_eq!(user_env_preset_tooltip(&custom, UiLocale::EnUs), "Lowercase fallback");

    // Re-entrant replacement of render slot inside callback does not panic or recurse.
    let slot: RenderSlot = Rc::new(RefCell::new(None));
    let weak = Rc::downgrade(&slot);
    let hits = Rc::new(Cell::new(0usize));
    {
        let hits1 = Rc::clone(&hits);
        let hits2 = Rc::clone(&hits);
        let slot_swap = Rc::clone(&slot);
        *slot.borrow_mut() = Some(Rc::new(move || {
            hits1.set(hits1.get() + 1);
            let hits2_inner = Rc::clone(&hits2);
            *slot_swap.borrow_mut() = Some(Rc::new(move || {
                hits2_inner.set(hits2_inner.get() + 10);
            }));
        }));
    }
    invoke_render_weak(&weak);
    assert_eq!(hits.get(), 1);
    invoke_render_weak(&weak);
    assert_eq!(hits.get(), 11);
}
