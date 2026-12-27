//! Unit tests for Omni-Ray Offline Toolkit v43 (`embedded_wire_tools.rs`):
//! Intel HEX record codec (`ihex`), NMEA-0183 XOR checksum codec (`nmea`), ISO 7064 MOD-97-10
//! check digits (`mod97`), bare-word anti-hijack invariants, zero raw payload echo, exact range
//! caps, Unicode whitespace split safety, and Bidi/control/`\u{00A0}` rejection before trimming.

use super::embedded_wire_tools::{
    MAX_V43_TEXT_CHARS, eval_ihex, eval_mod97, eval_nmea, ihex_decode, ihex_encode, mod97_check,
    mod97_gen, nmea_decode, nmea_encode,
};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

const BIDI_AND_CONTROLS: &[char] = &[
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}', '\u{0000}', '\u{0007}', '\u{001B}', '\u{007F}', '\u{009B}', '\u{00A0}', '\n', '\r',
    '\t',
];

#[test]
fn ihex_encodes_and_decodes_records_with_strict_validation() {
    assert_eq!(MAX_V43_TEXT_CHARS, 512);

    // Classic 1-byte / 4-byte DATA records.
    let enc = try_eval_dev_tool("ihex 0010 01 02:03 04").expect("ihex implicit enc");
    // len=04, addr=0010, type=00, data=01020304 -> sum = 0x04+0x00+0x10+0x00+0x01+0x02+0x03+0x04 = 0x1E -> ck=0xE2
    assert_eq!(enc.primary_output, ":0400100001020304E2");
    assert_eq!(enc.subtitle, "IHEX · enc · 0x0010 · 4B · ck=0xE2");
    assert!(!enc.subtitle.contains("01020304"));
    assert!(enc.color.is_none());

    let enc_explicit = try_eval_dev_tool("IHEX ENCODE 10 0a ff").expect("ihex explicit enc");
    // len=02, addr=0010, type=00, data=0AFF -> sum = 0x02+0x10+0x0A+0xFF = 0x11B -> 0x1B -> ck=0xE5
    assert_eq!(enc_explicit.primary_output, ":020010000AFFE5");
    assert_eq!(enc_explicit.subtitle, "IHEX · enc · 0x0010 · 2B · ck=0xE5");

    // Roundtrip decode.
    let dec = try_eval_dev_tool("ihex dec   :0400100001020304e2  ").expect("ihex dec trimmed");
    assert_eq!(dec.primary_output, "01020304");
    assert_eq!(dec.subtitle, "IHEX · dec · DATA · 0x0010 · 4B · valid");

    // All 6 supported record types (00..=05).
    let eof = try_eval_dev_tool("ihex decode :00000001FF").expect("ihex eof");
    assert_eq!(eof.primary_output, "empty");
    assert_eq!(eof.subtitle, "IHEX · dec · EOF · 0x0000 · 0B · valid");

    let esa = ihex_decode(":020000021200EA").expect("ihex esa");
    assert_eq!(esa.0, "1200");
    assert_eq!(esa.1, "IHEX · dec · ESA · 0x0000 · 2B · valid");

    let ssa = ihex_decode(":0400000300003800C1").expect("ihex ssa");
    assert_eq!(ssa.0, "00003800");
    assert_eq!(ssa.1, "IHEX · dec · SSA · 0x0000 · 4B · valid");

    let ela = ihex_decode(":020000040800F2").expect("ihex ela");
    assert_eq!(ela.0, "0800");
    assert_eq!(ela.1, "IHEX · dec · ELA · 0x0000 · 2B · valid");

    let sla = ihex_decode(":0400000508000100EE").expect("ihex sla");
    assert_eq!(sla.0, "08000100");
    assert_eq!(sla.1, "IHEX · dec · SLA · 0x0000 · 4B · valid");

    // Exact max 255-byte payload encode & decode.
    let max_data = "AB".repeat(255);
    let (max_rec, max_enc_sub) = ihex_encode(&format!("FFFF {max_data}")).expect("ihex 255B enc");
    assert_eq!(max_rec.len(), 1 + 520);
    assert!(max_enc_sub.starts_with("IHEX · enc · 0xFFFF · 255B · ck=0x"));
    let (max_dec, max_dec_sub) = ihex_decode(&max_rec).expect("ihex 255B dec");
    assert_eq!(max_dec, max_data);
    assert_eq!(max_dec_sub, "IHEX · dec · DATA · 0xFFFF · 255B · valid");

    // Reject 256-byte payload and malformed records.
    assert!(ihex_encode(&format!("0000 {}", "AB".repeat(256))).is_none());
    for bad in [
        "",
        "0000",
        "00000 01",
        "000G 01",
        "0000 0",
        "0000 012",
        "0000 zz",
        "0000 :",
        "0000\u{3000}01",
    ] {
        assert!(ihex_encode(bad).is_none(), "expected None for ihex_encode({bad:?})");
    }

    for bad in [
        "",
        "00000001FF",
        ":00000001",
        ":00000001F",
        ":00000001FE",
        ":00000006FA", // rtype 0x06 invalid
        ":01000000FF", // ll mismatch
        ":00000001FF00",
        ":00 000001FF",
        ":00000001ZZ",
    ] {
        assert!(ihex_decode(bad).is_none(), "expected None for ihex_decode({bad:?})");
    }

    assert!(eval_ihex("enc   ").is_none());
    assert!(eval_ihex("dec   ").is_none());
    assert!(eval_ihex("   ").is_none());

    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_ihex(&format!("{ch}0010 01")).is_none());
        assert!(eval_ihex(&format!("0010 01{ch}")).is_none());
        assert!(eval_ihex(&format!("dec {ch}:00000001FF")).is_none());
        assert!(eval_ihex(&format!("dec :00000001FF{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("ihex 0010{ch}01")).is_none());
    }
}

#[test]
fn nmea_encodes_and_verifies_sentences_with_strict_rules() {
    // Classic GPS sentence checksum vector: $GPGGA,... -> 0x47.
    let body = "GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,";
    let enc = try_eval_dev_tool(&format!("nmea {body}")).expect("nmea implicit enc");
    assert_eq!(enc.primary_output, format!("${body}*47"));
    assert_eq!(enc.subtitle, format!("NMEA · enc · {}B · XOR=0x47", body.len()));
    assert!(!enc.subtitle.contains("GPGGA"));
    assert!(enc.color.is_none());

    // Optional leading '$' is stripped cleanly.
    let enc_dollar = try_eval_dev_tool(&format!("NMEA ENCODE ${body}")).expect("nmea with $");
    assert_eq!(enc_dollar.primary_output, format!("${body}*47"));

    // Valid decode with '$' and with '!' (AIS).
    let dec_ok = try_eval_dev_tool(&format!("nmea dec   ${body}*47  ")).expect("nmea dec valid");
    assert_eq!(dec_ok.primary_output, "VALID · 0x47");
    assert_eq!(
        dec_ok.subtitle,
        format!("NMEA · dec · {}B · got=0x47 · calc=0x47", body.len())
    );

    // Invalid checksum reports expected value.
    let dec_bad = try_eval_dev_tool(&format!("nmea decode ${body}*48")).expect("nmea dec invalid");
    assert_eq!(dec_bad.primary_output, "INVALID · want 0x47");
    assert_eq!(
        dec_bad.subtitle,
        format!("NMEA · dec · {}B · got=0x48 · calc=0x47", body.len())
    );

    // AIS sentence starting with '!'.
    let ais_body = "AIVDM,1,1,,B,177KQJ5000G?tO`K>RA1wUbN0TKH,0";
    let ais_ck = ais_body.bytes().fold(0u8, |a, b| a ^ b);
    let ais_dec = nmea_decode(&format!("!{ais_body}*{ais_ck:02x}")).expect("nmea ais dec");
    assert_eq!(ais_dec.0, format!("VALID · 0x{ais_ck:02X}"));

    // Exact 120-byte body cap.
    let body_120 = format!("A,{}", "B".repeat(118));
    assert_eq!(body_120.len(), 120);
    assert!(nmea_encode(&body_120).is_some());
    assert!(nmea_encode(&format!("{body_120}C")).is_none());
    let ck_120 = body_120.bytes().fold(0u8, |a, b| a ^ b);
    assert!(nmea_decode(&format!("${body_120}*{ck_120:02X}")).is_some());
    assert!(nmea_decode(&format!("${body_120}C*{ck_120:02X}")).is_none());

    // Reject invalid encode/decode payloads.
    for bad in [
        "",
        "   ",
        "GPGGA",     // no comma
        "123,456",   // does not start with ASCII letter
        "GP$GA,1",   // inner '$'
        "GP*GA,1",   // inner '*'
        "GP!GA,1",   // inner '!'
        "GP,é",      // non-ASCII
        "$$GPGGA,1", // double '$'
    ] {
        assert!(nmea_encode(bad).is_none(), "expected None for nmea_encode({bad:?})");
    }

    for bad in [
        "",
        "GPGGA,1*00",  // missing '$' or '!'
        "$*00",        // empty body
        "$A,1*0",      // 1 hex digit
        "$A,1*000",    // 3 hex digits
        "$A,1*ZZ",     // non-hex checksum
        "$A,1**00",    // double '*'
        "$A$1,2*00",   // inner '$'
        "$A!1,2*00",   // inner '!'
        "$A,1*00*00",  // multiple '*'
    ] {
        assert!(nmea_decode(bad).is_none(), "expected None for nmea_decode({bad:?})");
    }

    assert!(eval_nmea("enc   ").is_none());
    assert!(eval_nmea("dec   ").is_none());
    assert!(eval_nmea("   ").is_none());

    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_nmea(&format!("{ch}GP,1")).is_none());
        assert!(eval_nmea(&format!("GP,1{ch}")).is_none());
        assert!(eval_nmea(&format!("dec {ch}$GP,1*00")).is_none());
        assert!(eval_nmea(&format!("dec $GP,1*00{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("nmea GP{ch},1")).is_none());
    }
}

#[test]
fn mod97_generates_and_validates_streaming_check_digits() {
    // Classic IBAN numeric core: GB82WEST12345698765432
    let gen_res = try_eval_dev_tool("mod97 3214-2829 1234-5698 7654-3216 11").expect("mod97 gen");
    assert_eq!(gen_res.primary_output, "82");
    assert_eq!(gen_res.subtitle, "MOD97 · gen · 26 digits · full=28 digits");
    assert!(!gen_res.subtitle.contains("3214"));
    assert!(gen_res.color.is_none());

    let gen_explicit = try_eval_dev_tool("MOD97 GEN 0").expect("mod97 gen zero");
    assert_eq!(gen_explicit.primary_output, "98");
    assert_eq!(gen_explicit.subtitle, "MOD97 · gen · 1 digits · full=3 digits");

    let chk_ok =
        try_eval_dev_tool("mod97 check   3214-2829 1234-5698 7654-3216 1182  ").expect("mod97 ok");
    assert_eq!(chk_ok.primary_output, "VALID");
    assert_eq!(chk_ok.subtitle, "MOD97 · check · 28 digits · rem=1");

    let chk_bad = try_eval_dev_tool("MOD97 CHECK 3214282912345698765432161183").expect("mod97 bad");
    assert_eq!(chk_bad.primary_output, "INVALID");
    assert_eq!(chk_bad.subtitle, "MOD97 · check · 28 digits · rem=2");

    // Exact bounds: gen 1..=64, check 3..=66.
    let d64 = "1".repeat(64);
    let (cd64, sub64) = mod97_gen(&d64).expect("mod97 gen 64");
    assert_eq!(sub64, "MOD97 · gen · 64 digits · full=66 digits");
    let (ok66, sub66) = mod97_check(&format!("{d64}{cd64}")).expect("mod97 check 66");
    assert_eq!(ok66, "VALID");
    assert_eq!(sub66, "MOD97 · check · 66 digits · rem=1");

    assert!(mod97_gen(&"1".repeat(65)).is_none());
    assert!(mod97_check(&"1".repeat(67)).is_none());
    assert!(mod97_check("12").is_none());
    assert!(mod97_check("098").is_some());

    for bad in ["", "   ", " - ", "12a3", "12_3", "+123", "12\u{3000}3"] {
        assert!(mod97_gen(bad).is_none(), "expected None for mod97_gen({bad:?})");
        assert!(mod97_check(bad).is_none(), "expected None for mod97_check({bad:?})");
    }

    assert!(eval_mod97("gen   ").is_none());
    assert!(eval_mod97("check   ").is_none());
    assert!(eval_mod97("   ").is_none());

    for &ch in BIDI_AND_CONTROLS {
        assert!(eval_mod97(&format!("{ch}123")).is_none());
        assert!(eval_mod97(&format!("12{ch}3")).is_none());
        assert!(eval_mod97(&format!("123{ch}")).is_none());
        assert!(eval_mod97(&format!("check {ch}123")).is_none());
        assert!(eval_mod97(&format!("check 123{ch}")).is_none());
        assert!(try_eval_dev_tool(&format!("mod97 1{ch}2")).is_none());
    }
}

#[test]
fn v43_bare_commands_do_not_hijack_and_ideographic_cmd_separator_works() {
    for bare in [
        "ihex",
        "nmea",
        "mod97",
        "IHEX",
        "NMEA",
        "MOD97",
        "ihex   ",
        "nmea   ",
        "mod97   ",
    ] {
        assert!(try_eval_dev_tool(bare).is_none(), "bare query {bare:?} must return None");
    }
    assert_eq!(
        try_eval_dev_tool("ihex\u{3000}dec\u{3000}:00000001FF")
            .expect("ihex ideographic ws")
            .primary_output,
        "empty"
    );
    assert_eq!(
        try_eval_dev_tool("nmea\u{3000}enc\u{3000}A,1")
            .expect("nmea ideographic ws")
            .primary_output,
        "$A,1*5C"
    );
    assert_eq!(
        try_eval_dev_tool("mod97\u{3000}check\u{3000}098")
            .expect("mod97 ideographic ws")
            .primary_output,
        "VALID"
    );
}

#[test]
fn v43_subtitles_are_pure_ascii_middle_dot_single_language() {
    for q in [
        "ihex 0010 01 02 03 04",
        "ihex dec :0400100001020304E2",
        "ihex dec :00000001FF",
        "nmea GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,",
        "nmea dec $A,1*5C",
        "mod97 32142829123456987654321611",
        "mod97 check 3214282912345698765432161182",
    ] {
        let res = try_eval_dev_tool(q).unwrap_or_else(|| panic!("expected Some for {q:?}"));
        assert!(
            res.subtitle.chars().all(|c| c.is_ascii() || c == '·'),
            "unexpected non-ASCII char in subtitle {:?}",
            res.subtitle
        );
        assert!(
            !res.subtitle.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
            "CJK leaked into subtitle {:?}",
            res.subtitle
        );
    }
}
