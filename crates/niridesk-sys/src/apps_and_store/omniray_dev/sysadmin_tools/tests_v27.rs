//! Unit tests for Omni-Ray Offline Toolkit v27 (`iso_id_tools.rs`):
//! canonical Verhoeff dihedral group D5 validator/generator (`verhoeff`), ISO 13616 / MOD-97-10
//! IBAN validator (`iban`), ISO 3779 17-character VIN check-digit validator (`vin`), bare-word
//! anti-hijack invariants, zero raw echo, Bidi/control rejection, and Unicode whitespace safety.

use super::iso_id_tools::{
    VERHOEFF_D, VERHOEFF_INV, VERHOEFF_P, eval_iban, eval_verhoeff, eval_vin, iban_country_length,
    iban_mod97, verhoeff_check_digit, verhoeff_is_valid, vin_check_char, vin_transliterate,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\n', '\r', '\t',
];

#[test]
fn verhoeff_tables_satisfy_d5_group_and_permutation_axioms() {
    // Identity element 0, Latin square rows/columns, and exact D5 inverses.
    for i in 0..10 {
        assert_eq!(VERHOEFF_D[0][i], i as u8);
        assert_eq!(VERHOEFF_D[i][0], i as u8);
        assert_eq!(VERHOEFF_D[i][usize::from(VERHOEFF_INV[i])], 0);
        assert_eq!(VERHOEFF_D[usize::from(VERHOEFF_INV[i])][i], 0);
        let mut row_seen = [false; 10];
        let mut col_seen = [false; 10];
        for j in 0..10 {
            let rv = usize::from(VERHOEFF_D[i][j]);
            let cv = usize::from(VERHOEFF_D[j][i]);
            assert!(!row_seen[rv], "duplicate {rv} in D row {i}");
            assert!(!col_seen[cv], "duplicate {cv} in D col {i}");
            row_seen[rv] = true;
            col_seen[cv] = true;
        }
    }

    // Associativity across all 1000 triples in D5.
    for row_a in &VERHOEFF_D {
        for (b, &ab_u8) in row_a.iter().enumerate() {
            let ab = usize::from(ab_u8);
            for c in 0..10 {
                let bc = usize::from(VERHOEFF_D[b][c]);
                assert_eq!(
                    VERHOEFF_D[ab][c], row_a[bc],
                    "associativity failed for ({ab},{b},{c})"
                );
            }
        }
    }

    // Permutation recurrence P[i][j] == P[1][P[i-1][j]] and row 0 identity.
    for j in 0..10 {
        assert_eq!(VERHOEFF_P[0][j], j as u8);
        for i in 1..8 {
            assert_eq!(
                VERHOEFF_P[i][j],
                VERHOEFF_P[1][usize::from(VERHOEFF_P[i - 1][j])],
                "P recurrence failed at ({i},{j})"
            );
        }
    }
}

#[test]
fn verhoeff_detects_all_single_edits_and_adjacent_transpositions() {
    let base = [2u8, 3, 6, 9, 4, 8, 1, 7, 5, 0];
    let cd = verhoeff_check_digit(&base);
    let mut full = base.to_vec();
    full.push(cd);
    assert!(verhoeff_is_valid(&full));

    for pos in 0..full.len() {
        let orig = full[pos];
        for alt in 0..=9 {
            if alt == orig {
                continue;
            }
            let mut mutated = full.clone();
            mutated[pos] = alt;
            assert!(
                !verhoeff_is_valid(&mutated),
                "single edit missed at {pos} ({orig}->{alt})"
            );
        }
    }

    for pos in 0..full.len() - 1 {
        if full[pos] == full[pos + 1] {
            continue;
        }
        let mut swapped = full.clone();
        swapped.swap(pos, pos + 1);
        assert!(
            !verhoeff_is_valid(&swapped),
            "adjacent swap missed at {pos}"
        );
    }
}

#[test]
fn verhoeff_cli_matches_spec_vectors_without_raw_echo() {
    assert_eq!(verhoeff_check_digit(&[2, 3, 6]), 3);
    assert!(verhoeff_is_valid(&[2, 3, 6, 3]));
    assert!(!verhoeff_is_valid(&[]));
    assert!(verhoeff_is_valid(&[0]));
    assert!(!verhoeff_is_valid(&[5]));
    assert_eq!(verhoeff_check_digit(&[1, 2, 3, 4, 5]), 1);
    assert!(verhoeff_is_valid(&[1, 2, 3, 4, 5, 1]));

    for (q, want_out, want_sub, forbidden) in [
        (
            "verhoeff 236",
            "VALID",
            "Verhoeff · VALID · 3 digits · next 3 · expected 6",
            "236",
        ),
        (
            "verhoeff 2363",
            "VALID",
            "Verhoeff · VALID · 4 digits · next 4 · expected 3",
            "2363",
        ),
        (
            "VERHOEFF 23-63",
            "VALID",
            "Verhoeff · VALID · 4 digits · next 4 · expected 3",
            "23",
        ),
        (
            "verhoeff 2 3 6 4",
            "INVALID",
            "Verhoeff · INVALID · 4 digits · next 7 · expected 3",
            "2 3",
        ),
        (
            "verhoeff 0",
            "VALID",
            "Verhoeff · VALID · 1 digits · next 4 · expected 0",
            "00",
        ),
        (
            "verhoeff 123451",
            "VALID",
            "Verhoeff · VALID · 6 digits · next 0 · expected 1",
            "12345",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!(
            (r.primary_output.as_str(), r.subtitle.as_str()),
            (want_out, want_sub)
        );
        assert!(!r.subtitle.contains(forbidden) && r.color.is_none());
    }

    let max64 = "7".repeat(64);
    let r64 = eval_verhoeff(&max64).expect("64 digits allowed");
    assert!(r64.subtitle.contains("64 digits"));
    assert!(verhoeff_is_valid(&[2, 3, 6, 4, 7]));
    assert!(verhoeff_is_valid(&[1, 2, 3, 4, 5, 1, 0]));
}

#[test]
fn verhoeff_rejects_empty_non_digits_oversized_and_bidi_controls() {
    for bad in ["", "   ", "---", " - - ", "23a6", "23_6", "+236", "23\u{00A0}6"] {
        assert!(
            eval_verhoeff(bad).is_none(),
            "expected None for verhoeff({bad:?})"
        );
    }
    assert!(eval_verhoeff(&"1".repeat(65)).is_none());
    assert!(eval_verhoeff(&"1 ".repeat(65)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_verhoeff(&format!("23{ch}63")).is_none(),
            "reject U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn iban_validates_known_countries_and_unknown_codes_without_raw_echo() {
    assert_eq!(iban_country_length(b"DE"), Some(22));
    assert_eq!(iban_country_length(b"GB"), Some(22));
    assert_eq!(iban_country_length(b"NO"), Some(15));
    assert_eq!(iban_country_length(b"FR"), Some(27));
    assert_eq!(iban_country_length(b"NL"), Some(18));
    assert_eq!(iban_country_length(b"PL"), Some(28));
    assert_eq!(iban_country_length(b"ZZ"), None);
    assert_eq!(iban_mod97(b"DE89370400440532013000"), Some(1));
    assert_eq!(iban_mod97(b"SHORT"), None);

    for (q, want_out, want_sub, forbidden) in [
        (
            "iban DE89 3704 0044 0532 0130 00",
            "VALID",
            "IBAN · DE · VALID · 22/22 chars · mod97 1",
            "3704",
        ),
        (
            "IBAN gb82-west-1234-5698-7654-32",
            "VALID",
            "IBAN · GB · VALID · 22/22 chars · mod97 1",
            "WEST",
        ),
        (
            "iban FR14 2004 1010 0505 0001 3M02 606",
            "VALID",
            "IBAN · FR · VALID · 27/27 chars · mod97 1",
            "2004",
        ),
        (
            "iban NL91 ABNA 0417 1643 00",
            "VALID",
            "IBAN · NL · VALID · 18/18 chars · mod97 1",
            "ABNA",
        ),
        (
            "iban CH93 0076 2011 6238 5295 7",
            "VALID",
            "IBAN · CH · VALID · 21/21 chars · mod97 1",
            "0076",
        ),
        (
            "iban NO93 8601 1117 947",
            "VALID",
            "IBAN · NO · VALID · 15/15 chars · mod97 1",
            "8601",
        ),
        (
            "iban ES91 2100 0418 4502 0005 1332",
            "VALID",
            "IBAN · ES · VALID · 24/24 chars · mod97 1",
            "2100",
        ),
        (
            "iban IT60 X054 2811 1010 0000 0123 456",
            "VALID",
            "IBAN · IT · VALID · 27/27 chars · mod97 1",
            "X054",
        ),
        (
            "iban PL61 1090 1014 0000 0712 1981 2874",
            "VALID",
            "IBAN · PL · VALID · 28/28 chars · mod97 1",
            "1090",
        ),
        (
            "iban SE45 5000 0000 0583 9825 7466",
            "VALID",
            "IBAN · SE · VALID · 24/24 chars · mod97 1",
            "583",
        ),
        (
            "iban DE89 3704 0044 0532 0130 01",
            "INVALID",
            "IBAN · DE · INVALID · 22/22 chars · mod97 28",
            "0532",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!(
            (r.primary_output.as_str(), r.subtitle.as_str()),
            (want_out, want_sub)
        );
        assert!(!r.subtitle.contains(forbidden) && r.color.is_none());
    }

    // Known country with wrong length must be INVALID even if mod97 happens to be 1.
    let short_de = eval_iban("DE001234567890123456").expect("length 20 accepted for check");
    assert_eq!(short_de.primary_output, "INVALID");
    assert!(short_de.subtitle.contains("20/22 chars"));
    assert!(!short_de.subtitle.contains("1234"));

    // Unknown country code uses bare `{len} chars` without expected length.
    let zz = eval_iban("ZZ00123456789012345").expect("unknown country accepted");
    assert!(zz.subtitle.starts_with("IBAN · ZZ · "));
    assert!(zz.subtitle.contains("19 chars · mod97 "));
    assert!(!zz.subtitle.contains("19/"));
    assert!(!zz.subtitle.contains("1234"));
}

#[test]
fn iban_rejects_bad_structure_lengths_chars_oversized_and_bidi_controls() {
    for bad in [
        "",
        "   ",
        "DE893704004405",                  // length 14 (< 15)
        "DE893704004405320130001234567890123", // length 35 (> 34)
        "1289370400440532013000",          // numeric country code
        "D189370400440532013000",          // mixed country code
        "DE8A370400440532013000",          // non-digit check digits
        "DE89_3704_0044_0532_0130_00",     // underscore rejected
        "DE89\u{00A0}370400440532013000",  // NBSP rejected
    ] {
        assert!(eval_iban(bad).is_none(), "expected None for iban({bad:?})");
    }
    assert!(eval_iban(&"A".repeat(129)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_iban(&format!("DE89{ch}370400440532013000")).is_none(),
            "reject U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn vin_validates_iso3779_check_digits_without_raw_echo() {
    assert_eq!(vin_transliterate(b'I'), None);
    assert_eq!(vin_transliterate(b'O'), None);
    assert_eq!(vin_transliterate(b'Q'), None);
    assert_eq!(vin_transliterate(b'A'), Some(1));
    assert_eq!(vin_transliterate(b'S'), Some(2));
    assert_eq!(vin_transliterate(b'Z'), Some(9));
    assert_eq!(vin_check_char(b"1M8GDM9AXKP042788"), Some('X'));
    assert_eq!(vin_check_char(b"1HGCM82633A004352"), Some('3'));
    assert_eq!(vin_check_char(b"11111111111111111"), Some('1'));

    for (q, want_out, want_sub, forbidden) in [
        (
            "vin 1M8GDM9AXKP042788",
            "VALID",
            "VIN · VALID · 17 chars · check X · expected X",
            "1M8G",
        ),
        (
            "VIN 1m8g-dm9a-xkp0-42788",
            "VALID",
            "VIN · VALID · 17 chars · check X · expected X",
            "KP04",
        ),
        (
            "vin 1HGCM82633A004352",
            "VALID",
            "VIN · VALID · 17 chars · check 3 · expected 3",
            "HGCM",
        ),
        (
            "vin 11111111111111111",
            "VALID",
            "VIN · VALID · 17 chars · check 1 · expected 1",
            "1111",
        ),
        (
            "vin 1M8GDM9A0KP042788",
            "INVALID",
            "VIN · INVALID · 17 chars · check 0 · expected X",
            "042788",
        ),
        (
            "vin 1HGCM826A3A004352",
            "INVALID",
            "VIN · INVALID · 17 chars · check A · expected 3",
            "004352",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!(
            (r.primary_output.as_str(), r.subtitle.as_str()),
            (want_out, want_sub)
        );
        assert!(!r.subtitle.contains(forbidden) && r.color.is_none());
    }
}

#[test]
fn vin_rejects_ioq_bad_lengths_oversized_and_bidi_controls() {
    for bad in [
        "",
        "   ",
        "1M8GDM9AXKP04278",   // 16 chars
        "1M8GDM9AXKP0427889", // 18 chars
        "1M8GDM9IXKP042788",  // contains I
        "1M8GDM9OXKP042788",  // contains O
        "1M8GDM9QXKP042788",  // contains Q
        "1m8gdm9ixkp042788",  // lowercase i
        "1m8gdm9oxkp042788",  // lowercase o
        "1m8gdm9qxkp042788",  // lowercase q
        "1M8GDM9A_KP042788",  // underscore
        "1M8G\u{00A0}DM9AXKP042788",
    ] {
        assert!(eval_vin(bad).is_none(), "expected None for vin({bad:?})");
    }
    assert!(eval_vin(&"1".repeat(129)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_vin(&format!("1M8G{ch}DM9AXKP042788")).is_none(),
            "reject U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn v27_anti_hijack_and_unicode_whitespace_never_panic() {
    for bare in [
        "verhoeff",
        "iban",
        "vin",
        "VERHOEFF",
        "IBAN",
        "VIN",
        "verhoeff   ",
        "iban   ",
        "vin   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }
    assert_eq!(
        try_eval_dev_tool("verhoeff\u{3000}2363")
            .expect("verhoeff ws")
            .primary_output,
        "VALID"
    );
    assert_eq!(
        try_eval_dev_tool("iban\u{00A0}DE89 3704 0044 0532 0130 00")
            .expect("iban ws")
            .primary_output,
        "VALID"
    );
    assert_eq!(
        try_eval_dev_tool("vin\u{3000}1M8GDM9AXKP042788")
            .expect("vin ws")
            .primary_output,
        "VALID"
    );
}
