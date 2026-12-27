//! Unit tests for Omni-Ray Offline Toolkit v33 (`cipher_phonetic_tools.rs`):
//! 8-dot Unicode Braille Patterns (`braille`), American Soundex (`soundex`), 5x5 Polybius square
//! (`polybius`), bare-word anti-hijack invariants, zero raw-text echo, Bidi/control rejection, and
//! Unicode whitespace split safety.

use super::cipher_phonetic_tools::{
    braille_char_from_mask, compute_soundex, decode_braille_cells, eval_braille, eval_polybius,
    eval_soundex, format_braille_dots, polybius_decode, polybius_encode,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\n', '\r', '\t',
];

#[test]
fn braille_mask_dots_and_dec_cover_vectors_and_boundaries() {
    let m0 = try_eval_dev_tool("braille mask 0x00").expect("braille mask 0x00");
    assert_eq!(m0.primary_output, "\u{2800}");
    assert_eq!(m0.subtitle, "Braille · 0x00 · dots none");
    assert!(m0.color.is_none());

    let d125 = try_eval_dev_tool("BRAILLE DOTS 125").expect("braille dots 125");
    assert_eq!(d125.primary_output, "\u{2813}");
    assert_eq!(d125.subtitle, "Braille · 0x13 · dots 125");
    assert!(d125.color.is_none());

    // Unsorted dots canonicalize ascending.
    let d521 = try_eval_dev_tool("braille dots 521").expect("braille dots 521");
    assert_eq!(d521.primary_output, "\u{2813}");
    assert_eq!(d521.subtitle, "Braille · 0x13 · dots 125");

    let full = try_eval_dev_tool("braille dots 12345678").expect("braille dots full");
    assert_eq!(full.primary_output, "\u{28FF}");
    assert_eq!(full.subtitle, "Braille · 0xFF · dots 12345678");

    let mff = try_eval_dev_tool("braille mask 0Xff").expect("braille mask 0xff");
    assert_eq!(mff.primary_output, "\u{28FF}");
    assert_eq!(mff.subtitle, "Braille · 0xFF · dots 12345678");

    let m7 = try_eval_dev_tool("braille mask 0x7").expect("braille mask 0x7");
    assert_eq!(m7.primary_output, "\u{2807}");
    assert_eq!(m7.subtitle, "Braille · 0x07 · dots 123");

    // Single and multi-cell decode without echoing raw Braille chars in subtitle.
    let dec1 = try_eval_dev_tool("braille dec \u{2813}").expect("braille dec 1");
    assert_eq!(dec1.primary_output, "0x13 (dots 125)");
    assert_eq!(dec1.subtitle, "Braille · dec · 1 cell");
    assert!(!dec1.subtitle.contains('\u{2813}'));
    assert!(dec1.color.is_none());

    let dec3 = try_eval_dev_tool("braille dec \u{2800}\u{2813}\u{28FF}").expect("braille dec 3");
    assert_eq!(
        dec3.primary_output,
        "0x00 (dots none), 0x13 (dots 125), 0xFF (dots 12345678)"
    );
    assert_eq!(dec3.subtitle, "Braille · dec · 3 cells");
    assert!(!dec3.subtitle.contains('\u{28FF}'));

    // Exact 8-cell decode boundary; 9 cells rejected.
    let eight = "\u{2801}".repeat(8);
    assert_eq!(decode_braille_cells(&eight).expect("8 cells").len(), 8);
    assert_eq!(decode_braille_cells(&"\u{2801}".repeat(9)), None);

    // Full 0..=255 bitmask round-trip.
    for mask in 0u8..=255u8 {
        let ch = braille_char_from_mask(mask).expect("valid braille char");
        let decoded = decode_braille_cells(&ch.to_string()).expect("roundtrip");
        assert_eq!(decoded, vec![mask]);
        let _ = format_braille_dots(mask);
    }

    for bad in [
        "",
        "   ",
        "mask",
        "mask 00",
        "mask 0x",
        "mask 0x100",
        "mask 0x000",
        "mask 0xGG",
        "mask 0x00 extra",
        "dots",
        "dots 0",
        "dots 9",
        "dots 11",
        "dots 123456789",
        "dots 1a",
        "dots 1 2",
        "dec",
        "dec A",
        "dec \u{27FF}",
        "dec \u{2900}",
        "dec \u{2813}x",
        "dec \u{2813} \u{2800}",
        "dec \u{2801}\u{2801}\u{2801}\u{2801}\u{2801}\u{2801}\u{2801}\u{2801}\u{2801}",
        "enc 0x13",
    ] {
        assert!(eval_braille(bad).is_none(), "expected None for braille({bad:?})");
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_braille(&format!("mask 0x0{ch}0")).is_none());
        assert!(eval_braille(&format!("dots 1{ch}2")).is_none());
        assert!(eval_braille(&format!("dec \u{2813}{ch}")).is_none());
    }
}

#[test]
fn soundex_matches_knuth_nara_classic_vectors_and_boundaries() {
    for (word, expected) in [
        ("Robert", "R163"),
        ("Rupert", "R163"),
        ("Rubin", "R150"),
        ("Ashcraft", "A261"),
        ("Ashcroft", "A261"),
        ("Tymczak", "T522"),
        ("Pfister", "P236"),
        ("Honeyman", "H555"),
        ("a", "A000"),
        ("LL", "L000"),
        ("Washington", "W252"),
        ("robert", "R163"),
        ("ASHCRAFT", "A261"),
    ] {
        assert_eq!(compute_soundex(word).as_deref(), Some(expected), "word={word}");
    }

    let res = try_eval_dev_tool("soundex Ashcraft").expect("soundex Ashcraft");
    assert_eq!(res.primary_output, "A261");
    assert_eq!(res.subtitle, "Soundex · 8 letters -> 4 chars");
    assert!(!res.subtitle.contains("Ash"));
    assert!(res.color.is_none());

    let upper = try_eval_dev_tool("SOUNDEX Honeyman").expect("soundex Honeyman");
    assert_eq!(upper.primary_output, "H555");
    assert_eq!(upper.subtitle, "Soundex · 8 letters -> 4 chars");

    // 64-letter boundary accepted; 65 rejected.
    assert!(eval_soundex(&"a".repeat(64)).is_some());
    assert!(eval_soundex(&"a".repeat(65)).is_none());

    for bad in [
        "",
        "   ",
        "Robert1",
        "123",
        "foo bar",
        "foo-bar",
        "foo_bar",
        "café",
        "a\u{00A0}b",
        " Robert",
        "Robert ",
    ] {
        assert!(eval_soundex(bad).is_none(), "expected None for soundex({bad:?})");
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_soundex(&format!("Rob{ch}ert")).is_none());
    }
}

#[test]
fn polybius_round_trips_merges_ij_and_rejects_invalid() {
    let enc_hello = try_eval_dev_tool("polybius enc hello").expect("polybius enc hello");
    assert_eq!(enc_hello.primary_output, "23 15 31 31 34");
    assert_eq!(enc_hello.subtitle, "Polybius · enc · 5 chars");
    assert!(!enc_hello.subtitle.contains("hello"));
    assert!(enc_hello.color.is_none());

    let enc_java = try_eval_dev_tool("POLYBIUS ENC java").expect("polybius enc java");
    assert_eq!(enc_java.primary_output, "24 11 51 11");
    assert_eq!(enc_java.subtitle, "Polybius · enc · 4 chars");
    assert!(!enc_java.subtitle.contains("java"));

    let enc_spaced = try_eval_dev_tool("polybius enc hi world").expect("polybius enc spaced");
    assert_eq!(enc_spaced.primary_output, "23 24 52 34 42 31 14");
    assert_eq!(enc_spaced.subtitle, "Polybius · enc · 7 chars");
    assert!(!enc_spaced.subtitle.contains("world"));

    // Both space-separated and packed even-length digit pairs decode cleanly.
    let dec_hello = try_eval_dev_tool("polybius dec 23 15 31 31 34").expect("dec hello");
    assert_eq!(dec_hello.primary_output, "HELLO");
    assert_eq!(dec_hello.subtitle, "Polybius · dec · 5 pairs");
    assert!(!dec_hello.subtitle.contains("23"));
    assert!(dec_hello.color.is_none());

    let dec_packed = try_eval_dev_tool("polybius dec 2315313134").expect("dec packed");
    assert_eq!(dec_packed.primary_output, "HELLO");
    assert_eq!(dec_packed.subtitle, "Polybius · dec · 5 pairs");

    let dec_ij = try_eval_dev_tool("polybius dec 24").expect("dec 24");
    assert_eq!(dec_ij.primary_output, "I");
    assert_eq!(dec_ij.subtitle, "Polybius · dec · 1 pair");

    // Full 26-letter encode coverage (I and J both map to 24; others round-trip).
    assert_eq!(polybius_encode("IJ").expect("IJ"), vec!["24", "24"]);
    assert_eq!(polybius_decode("2424").as_deref(), Some("II"));
    let alpha_no_j = "ABCDEFGHIKLMNOPQRSTUVWXYZ";
    let alpha_enc = polybius_encode(alpha_no_j).expect("alpha").join(" ");
    assert_eq!(polybius_decode(&alpha_enc).as_deref(), Some(alpha_no_j));

    // Exact 32-char/pair boundary accepted; 33 rejected.
    let thirty_two = "a".repeat(32);
    let thirty_two_enc = polybius_encode(&thirty_two).expect("enc 32").join(" ");
    assert_eq!(polybius_decode(&thirty_two_enc).expect("dec 32").len(), 32);
    assert!(polybius_encode(&"a".repeat(33)).is_none());
    assert!(polybius_decode(&"11".repeat(33)).is_none());

    for bad in [
        "",
        "   ",
        "enc",
        "enc    ",
        "enc hi1",
        "enc hi!",
        "enc a_b",
        "enc café",
        "enc a\u{00A0}b",
        "dec",
        "dec    ",
        "dec 2",
        "dec 23 1",
        "dec 01",
        "dec 10",
        "dec 61",
        "dec 16",
        "dec 2a",
        "dec 23\u{00A0}15",
        "rot hello",
    ] {
        assert!(eval_polybius(bad).is_none(), "expected None for polybius({bad:?})");
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_polybius(&format!("enc he{ch}llo")).is_none());
        assert!(eval_polybius(&format!("dec 23{ch}15")).is_none());
    }
}

#[test]
fn v33_anti_hijack_and_unicode_whitespace_never_panic() {
    for bare in [
        "braille",
        "soundex",
        "polybius",
        "BRAILLE",
        "SOUNDEX",
        "POLYBIUS",
        "braille   ",
        "soundex   ",
        "polybius   ",
    ] {
        assert!(try_eval_dev_tool(bare).is_none(), "bare query {bare:?} must return None");
    }

    assert_eq!(
        try_eval_dev_tool("braille\u{3000}dots\u{00A0}125").expect("braille ws").primary_output,
        "\u{2813}"
    );
    assert_eq!(
        try_eval_dev_tool("braille\u{3000}dec\u{00A0}\u{2813}").expect("braille dec ws").primary_output,
        "0x13 (dots 125)"
    );
    assert_eq!(
        try_eval_dev_tool("soundex\u{00A0}Robert").expect("soundex ws").primary_output,
        "R163"
    );
    assert_eq!(
        try_eval_dev_tool("polybius\u{3000}enc\u{00A0}hello").expect("polybius enc ws").primary_output,
        "23 15 31 31 34"
    );
    assert_eq!(
        try_eval_dev_tool("polybius\u{3000}dec\u{00A0}23 15 31 31 34").expect("polybius dec ws").primary_output,
        "HELLO"
    );
}
