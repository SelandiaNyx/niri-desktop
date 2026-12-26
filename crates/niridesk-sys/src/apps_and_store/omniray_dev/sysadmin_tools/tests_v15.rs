//! Unit tests for Omni-Ray Offline Toolkit v15 (`web_text_tools.rs`):
//! Exact Unicode-scalar Levenshtein distance (`lev`), bidirectional ITU-R M.1677 Morse code
//! (`morse`) with auto-detect and explicit `enc`/`dec`, offline RFC 3986 URL decomposer (`url`)
//! with password redaction and multi-`@` spoofing resistance, canonical 17 Bidi/BOM/ZWSP and
//! control character sanitization, bare-word anti-hijack invariants, and oversized input rejection.

use super::web_text_tools::{eval_lev, eval_morse, eval_url};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};

fn is_bidi_or_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn assert_clean_output(primary: &str, subtitle: &str) {
    for text in [primary, subtitle] {
        assert!(
            !text.chars().any(char::is_control),
            "control char leaked in {text:?}"
        );
        assert!(
            !text.chars().any(is_bidi_or_invisible),
            "bidi/invisible char leaked in {text:?}"
        );
    }
}

#[test]
fn lev_computes_exact_unicode_distance_and_similarity() {
    let classic = try_eval_dev_tool("lev kitten sitting").expect("lev kitten sitting");
    assert_eq!(classic.primary_output, "3");
    assert_eq!(
        classic.subtitle,
        "Levenshtein distance 3 · 57.1% similar (6 vs 7 chars)"
    );
    assert!(classic.color.is_none());

    let piped = try_eval_dev_tool("LEV hello world | hello rust").expect("lev piped phrases");
    assert_eq!(piped.primary_output, "5");
    assert_eq!(
        piped.subtitle,
        "Levenshtein distance 5 · 54.5% similar (11 vs 10 chars)"
    );

    let same = eval_lev("archlinux archlinux").expect("identical strings");
    assert_eq!(same.primary_output, "0");
    assert_eq!(
        same.subtitle,
        "Levenshtein distance 0 · 100.0% similar (9 vs 9 chars)"
    );

    let disjoint = eval_lev("abc xyz").expect("disjoint strings");
    assert_eq!(disjoint.primary_output, "3");
    assert_eq!(
        disjoint.subtitle,
        "Levenshtein distance 3 · 0.0% similar (3 vs 3 chars)"
    );

    // Unicode scalar values (multi-byte UTF-8) must count per scalar, not per byte.
    let unicode = eval_lev("café | cafe").expect("unicode scalar distance");
    assert_eq!(unicode.primary_output, "1");
    assert_eq!(
        unicode.subtitle,
        "Levenshtein distance 1 · 75.0% similar (4 vs 4 chars)"
    );

    let cjk = eval_lev("你好世界 你我世界").expect("cjk scalar distance");
    assert_eq!(cjk.primary_output, "1");
    assert_eq!(
        cjk.subtitle,
        "Levenshtein distance 1 · 75.0% similar (4 vs 4 chars)"
    );

    let max_a = "a".repeat(256);
    let max_b = "b".repeat(256);
    let max_ok = eval_lev(&format!("{max_a} | {max_b}")).expect("256-scalar max");
    assert_eq!(max_ok.primary_output, "256");
    assert_eq!(
        max_ok.subtitle,
        "Levenshtein distance 256 · 0.0% similar (256 vs 256 chars)"
    );
}

#[test]
fn lev_rejects_malformed_and_overlong_inputs() {
    let too_long = "a".repeat(257);
    for bad in [
        "",
        "   ",
        "single",
        "one two three",
        "a | b | c",
        " | ",
        &format!("{too_long} | b"),
        &format!("a | {too_long}"),
    ] {
        assert!(eval_lev(bad).is_none(), "expected None for lev({bad:?})");
    }
}

#[test]
fn morse_encodes_decodes_auto_detects_and_round_trips() {
    let sos_enc = try_eval_dev_tool("morse SOS").expect("morse SOS");
    assert_eq!(sos_enc.primary_output, "... --- ...");
    assert_eq!(sos_enc.subtitle, "Morse encoded · 3 char(s) · 1 word(s)");
    assert!(sos_enc.color.is_none());

    let sos_dec = try_eval_dev_tool("MORSE ... --- ...").expect("morse decode auto");
    assert_eq!(sos_dec.primary_output, "SOS");
    assert_eq!(sos_dec.subtitle, "Morse decoded · 3 char(s) · 1 word(s)");

    let phrase_enc = eval_morse("Hello, World!").expect("morse phrase encode");
    assert_eq!(
        phrase_enc.primary_output,
        ".... . .-.. .-.. --- --..-- / .-- --- .-. .-.. -.. -.-.--"
    );
    assert_eq!(
        phrase_enc.subtitle,
        "Morse encoded · 12 char(s) · 2 word(s)"
    );

    let phrase_dec = eval_morse(&phrase_enc.primary_output).expect("morse phrase decode");
    assert_eq!(phrase_dec.primary_output, "HELLO, WORLD!");
    assert_eq!(
        phrase_dec.subtitle,
        "Morse decoded · 12 char(s) · 2 word(s)"
    );

    // Explicit `enc` overrides Morse-looking input; explicit `dec` forces decode.
    let explicit_enc = eval_morse("enc ...").expect("explicit enc");
    assert_eq!(explicit_enc.primary_output, ".-.-.- .-.-.- .-.-.-");
    let explicit_dec = eval_morse("dec .-. ..- ... -").expect("explicit dec");
    assert_eq!(explicit_dec.primary_output, "RUST");

    // Full ITU-R M.1677 alphanumeric + standard punctuation round-trip (54 symbols).
    let all_chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZ 0123456789 .,?'!/()&:;=+-_\"$@";
    let encoded_all = eval_morse(&format!("enc {all_chars}")).expect("encode full table");
    let decoded_all = eval_morse(&format!("dec {}", encoded_all.primary_output))
        .expect("decode full table");
    assert_eq!(decoded_all.primary_output, all_chars);
}

#[test]
fn morse_sanitizes_controls_bidi_and_rejects_invalid_sequences() {
    let dirty = "HI\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}\u{0000}\u{0007}\u{001B}\u{007F}\u{009B}!";
    let res = eval_morse(dirty).expect("dirty morse encode");
    assert_eq!(res.primary_output, ".... .. -.-.--");
    assert!(res.subtitle.contains("stripped 22 control/bidi char(s)"));
    assert_clean_output(&res.primary_output, &res.subtitle);

    let unsupported_mix = eval_morse("HI 你好").expect("mixed supported and unsupported");
    assert_eq!(unsupported_mix.primary_output, ".... ..");
    assert!(unsupported_mix.subtitle.contains("skipped 2 unsupported"));

    let slash = eval_morse("/").expect("slash encodes as Morse punctuation");
    assert_eq!(slash.primary_output, "-..-.");

    let only_dirty =
        "\u{061C}\u{200B}\u{202E}\u{2066}\u{2069}\u{FEFF}\u{0000}\u{001B}\u{007F}\u{009B}";
    for bad in [
        "",
        "   ",
        only_dirty,
        "你好",
        "dec invalid",
        "dec ........",
        "dec /",
        "dec / /",
    ] {
        assert!(eval_morse(bad).is_none(), "expected None for morse({bad:?})");
    }
}

#[test]
fn url_decomposes_rfc3986_components_and_redacts_secrets() {
    let full = try_eval_dev_tool(
        "url https://alice:s3cr3tPass@Example.COM:8443/api/v1/items?token=topsecret&page=2#details",
    )
    .expect("full url parse");
    assert_eq!(full.primary_output, "example.com:8443");
    assert_eq!(
        full.subtitle,
        "scheme https · auth alice:***@ · path /api/v1/items · query 2 params · fragment #details"
    );
    assert!(!full.primary_output.contains("s3cr3tPass"));
    assert!(!full.subtitle.contains("s3cr3tPass"));
    assert!(!full.subtitle.contains("topsecret"));
    assert!(full.color.is_none());

    // Password containing `@` must not spoof the host (requires `rsplit_once('@')`).
    let at_spoof =
        eval_url("https://bob:p@ssword@trusted.example.org/login").expect("multi-@ url");
    assert_eq!(at_spoof.primary_output, "trusted.example.org");
    assert!(at_spoof.subtitle.contains("auth bob:***@"));
    assert!(!at_spoof.subtitle.contains("p@ssword"));
    assert!(!at_spoof.subtitle.contains("ssword"));

    let pass_only = eval_url("https://:hidden@example.com/").expect("password-only userinfo");
    assert_eq!(pass_only.primary_output, "example.com");
    assert!(pass_only.subtitle.contains("auth :***@"));
    assert!(!pass_only.subtitle.contains("hidden"));

    let ipv6 =
        try_eval_dev_tool("URL http://[::1]:8080/health?verbose=true").expect("ipv6 url");
    assert_eq!(ipv6.primary_output, "[::1]:8080");
    assert_eq!(
        ipv6.subtitle,
        "scheme http · path /health · query 1 param"
    );

    let file_url = eval_url("file:///etc/os-release").expect("file url");
    assert_eq!(file_url.primary_output, "/etc/os-release");
    assert_eq!(
        file_url.subtitle,
        "scheme file · path /etc/os-release · query 0 params"
    );

    let simple = eval_url("ssh://git@github.com").expect("ssh url");
    assert_eq!(simple.primary_output, "github.com");
    assert_eq!(
        simple.subtitle,
        "scheme ssh · auth git@ · path / · query 0 params"
    );

    let empty_q_frag = eval_url("https://example.com/search?#").expect("empty query and fragment");
    assert_eq!(empty_q_frag.primary_output, "example.com");
    assert_eq!(
        empty_q_frag.subtitle,
        "scheme https · path /search · query 0 params · fragment #"
    );
}

#[test]
fn url_sanitizes_controls_bidi_and_rejects_malformed_urls() {
    let dirty = "https://ex\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}\u{0000}\u{0007}\u{001B}\u{007F}\u{009B}ample.com/a?x=1&y=2#h";
    let res = eval_url(dirty).expect("dirty url");
    assert_eq!(res.primary_output, "example.com");
    assert!(res.subtitle.contains("stripped 22 control/bidi char(s)"));
    assert_clean_output(&res.primary_output, &res.subtitle);

    let long_path = "x".repeat(120);
    let trunc = eval_url(&format!("https://example.com/{long_path}")).expect("long path url");
    assert!(trunc.subtitle.contains("..."));

    for bad in [
        "",
        "   ",
        "example.com",
        "://example.com",
        "1http://example.com",
        "ht_tp://example.com",
        "https://",
        "https:///nohost",
        "https://example.com:99999/",
        "https://example.com:abc/",
        "https://example.com:80:90/",
        "https://::1/",
        "https://[::1/",
        "https://ex ample.com/",
        "https://example.com\\evil/",
        "file:///",
    ] {
        assert!(eval_url(bad).is_none(), "expected None for url({bad:?})");
    }
}

#[test]
fn v15_commands_reject_empty_bare_words_and_oversized_inputs() {
    for bare in [
        "lev", "morse", "url", "LEV", "MORSE", "URL", "lev   ", "morse   ", "url   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }

    let over_limit = "a".repeat(MAX_DEV_INPUT_BYTES + 1);
    assert!(eval_lev(&format!("{over_limit} | b")).is_none());
    assert!(eval_morse(&over_limit).is_none());
    assert!(eval_url(&format!("https://{over_limit}.com")).is_none());
    assert!(try_eval_dev_tool(&format!("lev {over_limit} | b")).is_none());
    assert!(try_eval_dev_tool(&format!("morse {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("url https://{over_limit}.com")).is_none());
}
