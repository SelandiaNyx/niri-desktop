//! Unit tests for Omni-Ray Offline Toolkit v26 (`checkdigit_tools.rs`):
//! canonical Damm quasigroup validator/generator (`damm`), ISBN-10 / ISBN-13 validator &
//! bidirectional converter (`isbn`), GS1 EAN-8 / UPC-A / EAN-13 / GTIN-14 validator & check-digit
//! calculator (`ean`), bare-word anti-hijack invariants, zero raw-digit echo, Bidi/control
//! rejection, and Unicode whitespace safety.

use super::checkdigit_tools::{
    DAMM_TABLE, damm_check_digit, damm_is_valid, eval_damm, eval_ean, eval_isbn, gs1_check_digit,
    isbn10_body_to_isbn13, isbn10_check_value, isbn13_body_to_isbn10,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\n', '\r', '\t',
];

#[test]
fn damm_table_satisfies_quasigroup_and_antisymmetry_properties() {
    // Zero diagonal, Latin square (every row and column is a permutation of 0..=9).
    for i in 0..10 {
        assert_eq!(DAMM_TABLE[i][i], 0, "diagonal ({i},{i}) must be 0");
        let mut row_seen = [false; 10];
        let mut col_seen = [false; 10];
        for j in 0..10 {
            let rv = usize::from(DAMM_TABLE[i][j]);
            let cv = usize::from(DAMM_TABLE[j][i]);
            assert!(!row_seen[rv], "duplicate {rv} in row {i}");
            assert!(!col_seen[cv], "duplicate {cv} in col {i}");
            row_seen[rv] = true;
            col_seen[cv] = true;
        }
    }

    // Weak totally antisymmetric property: (c * a) * b == (c * b) * a iff a == b.
    for c in 0..10 {
        for a in 0..10 {
            for b in 0..10 {
                let ab = usize::from(DAMM_TABLE[usize::from(DAMM_TABLE[c][a])][b]);
                let ba = usize::from(DAMM_TABLE[usize::from(DAMM_TABLE[c][b])][a]);
                if a != b {
                    assert_ne!(ab, ba, "transposition collision for c={c}, a={a}, b={b}");
                }
            }
        }
    }
}

#[test]
fn damm_detects_all_single_edits_and_adjacent_transpositions() {
    let base = [5u8, 7, 2, 4, 8, 1, 9, 0, 3, 6];
    let cd = damm_check_digit(&base);
    let mut full = base.to_vec();
    full.push(cd);
    assert!(damm_is_valid(&full));

    for pos in 0..full.len() {
        let orig = full[pos];
        for alt in 0..=9 {
            if alt == orig {
                continue;
            }
            let mut mutated = full.clone();
            mutated[pos] = alt;
            assert!(!damm_is_valid(&mutated), "single edit missed at {pos} ({orig}->{alt})");
        }
    }

    for pos in 0..full.len() - 1 {
        if full[pos] == full[pos + 1] {
            continue;
        }
        let mut swapped = full.clone();
        swapped.swap(pos, pos + 1);
        assert!(!damm_is_valid(&swapped), "adjacent swap missed at {pos}");
    }
}

#[test]
fn damm_cli_matches_spec_vectors_without_raw_echo() {
    assert_eq!(damm_check_digit(&[5, 7, 2]), 4);
    assert!(damm_is_valid(&[5, 7, 2, 4]));
    assert!(!damm_is_valid(&[]));
    assert!(damm_is_valid(&[0]));
    assert!(!damm_is_valid(&[5]));

    for (q, want_out, want_sub, forbidden) in [
        (
            "damm 572",
            "INVALID",
            "Damm · INVALID · 3 digits · next 4 · expected 7",
            "572",
        ),
        (
            "damm 5724",
            "VALID",
            "Damm · VALID · 4 digits · next 0 · expected 4",
            "5724",
        ),
        (
            "DAMM 57-24",
            "VALID",
            "Damm · VALID · 4 digits · next 0 · expected 4",
            "57",
        ),
        (
            "damm 5 7 2 5",
            "INVALID",
            "Damm · INVALID · 4 digits · next 4 · expected 4",
            "5 7",
        ),
        (
            "damm 0",
            "VALID",
            "Damm · VALID · 1 digits · next 0 · expected 0",
            "00",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!(
            (r.primary_output.as_str(), r.subtitle.as_str()),
            (want_out, want_sub)
        );
        assert!(!r.subtitle.contains(forbidden) && r.color.is_none());
    }

    let max64 = "1".repeat(64);
    let r64 = eval_damm(&max64).expect("64 digits allowed");
    assert!(r64.subtitle.contains("64 digits"));
}

#[test]
fn damm_rejects_empty_non_digits_oversized_and_bidi_controls() {
    for bad in ["", "   ", "---", " - - ", "57a2", "57_2", "+572", "57\u{00A0}2"] {
        assert!(eval_damm(bad).is_none(), "expected None for damm({bad:?})");
    }
    assert!(eval_damm(&"1".repeat(65)).is_none());
    assert!(eval_damm(&"1 ".repeat(65)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_damm(&format!("57{ch}24")).is_none(),
            "reject U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn isbn_validates_and_converts_bidirectionally() {
    assert_eq!(isbn10_check_value(&[0, 3, 0, 6, 4, 0, 6, 1, 5]), 2);
    assert_eq!(isbn10_body_to_isbn13(&[0, 3, 0, 6, 4, 0, 6, 1, 5]), "9780306406157");
    assert_eq!(isbn13_body_to_isbn10(&[0, 3, 0, 6, 4, 0, 6, 1, 5]), "0306406152");
    assert_eq!(isbn10_check_value(&[0, 8, 0, 4, 4, 2, 9, 5, 7]), 10);
    assert_eq!(isbn13_body_to_isbn10(&[0, 8, 0, 4, 4, 2, 9, 5, 7]), "080442957X");

    for (q, want_out, want_sub) in [
        (
            "isbn 0-306-40615-2",
            "9780306406157",
            "ISBN-10 · VALID · ISBN-13 9780306406157 · check 2",
        ),
        (
            "ISBN 0 306 40615 2",
            "9780306406157",
            "ISBN-10 · VALID · ISBN-13 9780306406157 · check 2",
        ),
        (
            "isbn 978-0-306-40615-7",
            "0306406152",
            "ISBN-13 · VALID · ISBN-10 0306406152 · check 7",
        ),
        (
            "isbn 0-8044-2957-X",
            "9780804429573",
            "ISBN-10 · VALID · ISBN-13 9780804429573 · check X",
        ),
        (
            "isbn 0-8044-2957-x",
            "9780804429573",
            "ISBN-10 · VALID · ISBN-13 9780804429573 · check X",
        ),
        (
            "isbn 978-0-8044-2957-3",
            "080442957X",
            "ISBN-13 · VALID · ISBN-10 080442957X · check 3",
        ),
        (
            "isbn 979-10-90636-07-1",
            "9791090636071",
            "ISBN-13 · VALID · no ISBN-10 · check 1",
        ),
        (
            "isbn 0-306-40615-3",
            "INVALID",
            "ISBN-10 · INVALID · expected 2",
        ),
        (
            "isbn 0-8044-2957-0",
            "INVALID",
            "ISBN-10 · INVALID · expected X",
        ),
        (
            "isbn 978-0-306-40615-0",
            "INVALID",
            "ISBN-13 · INVALID · expected 7",
        ),
        (
            "isbn 979-10-90636-07-9",
            "INVALID",
            "ISBN-13 · INVALID · expected 1",
        ),
    ] {
        let r = try_eval_dev_tool(q).expect(q);
        assert_eq!(
            (r.primary_output.as_str(), r.subtitle.as_str()),
            (want_out, want_sub)
        );
        assert!(r.color.is_none());
    }
}

#[test]
fn isbn_rejects_bad_lengths_prefixes_misplaced_x_and_bidi_controls() {
    for bad in [
        "",
        "   ",
        "030640615",
        "03064061520",
        "978030640615",
        "97803064061570",
        "4006381333931",
        "9770306406157",
        "03064X6152",
        "978030640615X",
        "030640615Y",
        "0306_40615_2",
        "0306\u{00A0}406152",
    ] {
        assert!(eval_isbn(bad).is_none(), "expected None for isbn({bad:?})");
    }
    assert!(eval_isbn(&"9".repeat(129)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_isbn(&format!("0-306{ch}-40615-2")).is_none(),
            "reject U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn ean_validates_and_computes_prefixes_without_raw_echo() {
    assert_eq!(gs1_check_digit(&[9, 6, 3, 8, 5, 0, 7]), 4);
    assert_eq!(gs1_check_digit(&[0, 3, 6, 0, 0, 0, 2, 9, 1, 4, 5]), 2);
    assert_eq!(gs1_check_digit(&[4, 0, 0, 6, 3, 8, 1, 3, 3, 3, 9, 3]), 1);
    assert_eq!(gs1_check_digit(&[1, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 0]), 2);

    for (q, want_out, want_sub, forbidden) in [
        ("ean 9638507", "4", "EAN-8 prefix · 7 digits · check 4", "9638507"),
        ("ean 9638-5074", "VALID", "EAN-8 · VALID · 8 digits · expected 4", "9638"),
        ("ean 96385075", "INVALID", "EAN-8 · INVALID · 8 digits · expected 4", "9638507"),
        ("ean 03600029145", "2", "UPC-A prefix · 11 digits · check 2", "03600029145"),
        ("EAN 0 36000 29145 2", "VALID", "UPC-A · VALID · 12 digits · expected 2", "36000"),
        ("ean 036000291459", "INVALID", "UPC-A · INVALID · 12 digits · expected 2", "29145"),
        ("ean 4006381333931", "VALID", "EAN-13 · VALID · 13 digits · expected 1", "400638"),
        ("ean 4006381333930", "INVALID", "EAN-13 · INVALID · 13 digits · expected 1", "400638"),
        ("ean 10012345678902", "VALID", "GTIN-14 · VALID · 14 digits · expected 2", "123456"),
        ("ean 10012345678903", "INVALID", "GTIN-14 · INVALID · 14 digits · expected 2", "123456"),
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
fn ean_rejects_bad_lengths_non_digits_oversized_and_bidi_controls() {
    for bad in [
        "",
        "   ",
        "123456",
        "123456789",
        "1234567890",
        "123456789012345",
        "9638507a",
        "9638_5074",
        "9638\u{00A0}5074",
    ] {
        assert!(eval_ean(bad).is_none(), "expected None for ean({bad:?})");
    }
    assert!(eval_ean(&"1".repeat(129)).is_none());
    for &ch in BIDI_AND_CONTROLS {
        assert!(
            eval_ean(&format!("4006{ch}381333931")).is_none(),
            "reject U+{:04X}",
            ch as u32
        );
    }
}

#[test]
fn v26_anti_hijack_and_unicode_whitespace_never_panic() {
    for bare in [
        "damm", "isbn", "ean", "DAMM", "ISBN", "EAN", "damm   ", "isbn   ", "ean   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare query {bare:?} must return None"
        );
    }
    assert_eq!(
        try_eval_dev_tool("damm\u{3000}5724")
            .expect("damm ws")
            .primary_output,
        "VALID"
    );
    assert_eq!(
        try_eval_dev_tool("isbn\u{00A0}0-306-40615-2")
            .expect("isbn ws")
            .primary_output,
        "9780306406157"
    );
    assert_eq!(
        try_eval_dev_tool("ean\u{3000}96385074")
            .expect("ean ws")
            .primary_output,
        "VALID"
    );
}
