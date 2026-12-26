//! Unit tests for Omni-Ray Offline Toolkit v32 (`addr_phonetic_tools.rs`):
//! BIP-173/350 Bech32/Bech32m (`bech32`), Base58Check (`b58c`), NATO/ICAO phonetic (`nato`),
//! bare-word anti-hijack invariants, zero raw-text echo, Bidi/control rejection, and Unicode
//! whitespace split safety.

use super::addr_phonetic_tools::{
    Bech32Status, b58c_decode, b58c_encode, eval_b58c, eval_bech32, eval_nato, inspect_bech32,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\n', '\r', '\t',
];

#[test]
fn bech32_matches_bip173_and_bip350_canonical_vectors() {
    let valid_bech32 = [
        ("A12UEL5L", 1, 6),
        ("a12uel5l", 1, 6),
        (
            "an83characterlonghumanreadablepartthatcontainsthenumber1andtheexcludedcharactersbio1tt5tgs",
            83,
            6,
        ),
        ("abcdef1qpzry9x8gf2tvdw0s3jn54khce6mua7lmqqqxw", 6, 38),
        (
            "11qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqc8247j",
            1,
            88,
        ),
        ("split1checkupstagehandshakeupstreamerranterredcaperred2y9e3w", 5, 54),
        ("?1ezyfcl", 1, 6),
    ];
    for (addr, hrp_len, data_len) in valid_bech32 {
        assert_eq!(inspect_bech32(addr), Some((Bech32Status::Bech32, hrp_len, data_len)), "{addr}");
    }

    let valid_bech32m = [
        ("A1LQFN3A", 1, 6),
        ("a1lqfn3a", 1, 6),
        (
            "an83characterlonghumanreadablepartthatcontainsthetheexcludedcharactersbioandnumber11sg7hg6",
            83,
            6,
        ),
        ("abcdef1l7aum6echk45nj3s0wdvt2fg8x9yrzpqzd3ryx", 6, 38),
        (
            "11llllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllludsr8",
            1,
            88,
        ),
        ("split1checkupstagehandshakeupstreamerranterredcaperredlc445v", 5, 54),
        ("?1v759aa", 1, 6),
    ];
    for (addr, hrp_len, data_len) in valid_bech32m {
        assert_eq!(
            inspect_bech32(addr),
            Some((Bech32Status::Bech32m, hrp_len, data_len)),
            "{addr}"
        );
    }

    // Valid syntax with mismatched checksum reports InvalidChecksum.
    assert_eq!(
        inspect_bech32("A12UEL5M"),
        Some((Bech32Status::InvalidChecksum, 1, 6))
    );
    assert_eq!(
        inspect_bech32("split1checkupstagehandshakeupstreamerranterredcaperred2y9e3x"),
        Some((Bech32Status::InvalidChecksum, 5, 54))
    );

    // Invalid syntax vectors (length > 90, mixed case, bad HRP ASCII, missing '1', data < 6, bad data char).
    for bad in [
        "",
        "   ",
        " A12UEL5L",
        "A12UEL5l",
        "an84characterslonghumanreadablepartthatcontainsthenumber1andtheexcludedcharactersbio1569pvx",
        "pzry9x0s0muk",
        "1pzry9x0s0muk",
        "x1b4n0q5v",
        "li1dgmt3",
        "de1lg7wt\u{00FF}",
        "A1G7SGD8 ",
        "10a06t8",
        "1qzzfhee",
        "\u{0020}1nwldj5",
        "\u{007F}1axkwrx",
        "abcdef1qpzry9x8gf2tvdw0s3jn54khce6mua7lmqqqxw1",
        "bc1b00000",
        "bc1i00000",
        "bc1o00000",
    ] {
        assert_eq!(inspect_bech32(bad), None, "expected None for {bad:?}");
    }
}

#[test]
fn bech32_cli_output_subtitles_and_anti_echo() {
    for (q, want_out, want_sub, forbidden) in [
        ("bech32 A12UEL5L", "valid (Bech32)", "Bech32 · hrp=1B · 6 chars", "2UEL5L"),
        (
            "BECH32 abcdef1l7aum6echk45nj3s0wdvt2fg8x9yrzpqzd3ryx",
            "valid (Bech32m)",
            "Bech32 · hrp=6B · 38 chars",
            "abcdef",
        ),
        ("bech32 A12UEL5M", "invalid checksum", "Bech32 · hrp=1B · 6 chars", "UEL5M"),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!((r.primary_output.as_str(), r.subtitle.as_str()), (want_out, want_sub));
        assert!(!r.subtitle.contains(forbidden));
        assert!(r.color.is_none());
    }

    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_bech32(&format!("A12U{ch}EL5L")).is_none());
    }
    assert!(eval_bech32("A12UEL5l").is_none());
    assert!(eval_bech32(&format!("a1{}", "q".repeat(89))).is_none());
}

#[test]
fn b58c_matches_bitcoin_vectors_leading_zeros_and_boundaries() {
    // Canonical Bitcoin P2PKH address test vector (version 0x00 + 20-byte hash160).
    let p2pkh_hex = "00010966776006953D5567439E5E39F86A0D273BEE";
    let p2pkh_b58 = "16UwLL9Risc3QfPqBUvKofHmBQ7wMtjvM";

    let enc = try_eval_dev_tool(&format!("b58c enc 0x{p2pkh_hex}")).expect("b58c enc");
    assert_eq!(enc.primary_output, p2pkh_b58);
    assert_eq!(enc.subtitle, "Base58Check · enc · 21 B -> 33 chars");
    assert!(!enc.subtitle.contains("010966"));
    assert!(enc.color.is_none());

    let dec = try_eval_dev_tool(&format!("B58C DEC {p2pkh_b58}")).expect("b58c dec");
    assert_eq!(dec.primary_output, format!("0x{p2pkh_hex}"));
    assert_eq!(dec.subtitle, "Base58Check · dec · 33 chars -> 21 B");
    assert!(!dec.subtitle.contains("16Uw"));
    assert!(dec.color.is_none());

    // Leading zero bytes preserved as leading '1' characters.
    let zeros_enc = b58c_encode(&[0x00, 0x00]).expect("enc 0000");
    assert!(zeros_enc.starts_with("11"), "expected leading '11' in {zeros_enc}");
    assert_eq!(b58c_decode(&zeros_enc), Some(vec![0x00, 0x00]));

    // Max boundary: 256 raw bytes round-trips within 360 encoded chars; 257 B and 361 chars rejected.
    let buf_256 = vec![0xFFu8; 256];
    let enc_256 = b58c_encode(&buf_256).expect("enc 256");
    assert!(enc_256.len() <= 360);
    assert_eq!(b58c_decode(&enc_256), Some(buf_256));
    assert_eq!(b58c_encode(&[]), None);
    assert_eq!(b58c_encode(&vec![0xAAu8; 257]), None);
    assert_eq!(b58c_decode(&"1".repeat(361)), None);

    // Corrupted checksum, ambiguous chars, and empty payload rejected.
    assert_eq!(b58c_decode("16UwLL9Risc3QfPqBUvKofHmBQ7wMtjvN"), None);
    assert_eq!(b58c_decode("1111"), None);
    assert_eq!(b58c_decode("11111"), None);
    for bad in [
        "",
        "   ",
        "enc",
        "enc 0x",
        "enc 0x1",
        "enc 0xGG",
        "enc hello",
        "dec",
        "dec 0OIl",
        "dec 16UwLL9Risc3QfPqBUvKofHmBQ7wMtjvN",
        "dec a b",
        "raw 0x00",
    ] {
        assert!(eval_b58c(bad).is_none(), "expected None for b58c({bad:?})");
    }
    assert!(eval_b58c(&format!("enc 0x{}", "aa".repeat(257))).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_b58c(&format!("enc 0x00{ch}01")).is_none());
        assert!(eval_b58c(&format!("dec 16Uw{ch}LL9")).is_none());
    }
}

#[test]
fn nato_maps_full_alphabet_digits_punct_and_rejects_invalid() {
    let alpha = try_eval_dev_tool("nato abcdefghijklm").expect("nato a-m");
    assert_eq!(
        alpha.primary_output,
        "Alpha Bravo Charlie Delta Echo Foxtrot Golf Hotel India Juliet Kilo Lima Mike"
    );
    assert_eq!(alpha.subtitle, "NATO · 13 chars -> 13 words");
    assert!(!alpha.subtitle.contains("abcde"));

    let alpha2 = try_eval_dev_tool("NATO NOPQRSTUVWXYZ").expect("nato n-z");
    assert_eq!(
        alpha2.primary_output,
        "November Oscar Papa Quebec Romeo Sierra Tango Uniform Victor Whiskey X-ray Yankee Zulu"
    );
    assert_eq!(alpha2.subtitle, "NATO · 13 chars -> 13 words");

    let digits = try_eval_dev_tool("nato 0123456789-.").expect("nato digits");
    assert_eq!(
        digits.primary_output,
        "Zero One Two Three Four Five Six Seven Eight Nine Dash Dot"
    );
    assert_eq!(digits.subtitle, "NATO · 12 chars -> 12 words");

    let spaced = try_eval_dev_tool("nato a b-1.z").expect("nato spaced");
    assert_eq!(spaced.primary_output, "Alpha Bravo Dash One Dot Zulu");
    assert_eq!(spaced.subtitle, "NATO · 7 chars -> 6 words");
    assert!(spaced.color.is_none());

    // 32-char boundary accepted; 33 chars rejected.
    assert!(eval_nato(&"a".repeat(32)).is_some());
    assert!(eval_nato(&"a".repeat(33)).is_none());

    for bad in ["", "   ", "a_b", "a/b", "café", "hi!", "a\u{00A0}b"] {
        assert!(eval_nato(bad).is_none(), "expected None for nato({bad:?})");
    }
    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_nato(&format!("a{ch}b")).is_none());
    }
}

#[test]
fn v32_anti_hijack_and_unicode_whitespace_never_panic() {
    for bare in [
        "bech32", "b58c", "nato", "BECH32", "B58C", "NATO", "bech32   ", "b58c   ", "nato   ",
    ] {
        assert!(try_eval_dev_tool(bare).is_none(), "bare query {bare:?} must return None");
    }

    assert_eq!(
        try_eval_dev_tool("bech32\u{3000}A12UEL5L").expect("bech32 ws").primary_output,
        "valid (Bech32)"
    );
    assert_eq!(
        try_eval_dev_tool("b58c\u{3000}enc\u{00A0}0x00010966776006953D5567439E5E39F86A0D273BEE")
            .expect("b58c ws")
            .primary_output,
        "16UwLL9Risc3QfPqBUvKofHmBQ7wMtjvM"
    );
    assert_eq!(
        try_eval_dev_tool("nato\u{00A0}sos").expect("nato ws").primary_output,
        "Sierra Oscar Sierra"
    );
}
