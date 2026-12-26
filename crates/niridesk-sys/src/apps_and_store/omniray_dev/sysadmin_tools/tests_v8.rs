//! Unit tests for Omni-Ray Offline Toolkit v8 (`net_crypto_tools.rs`):
//! IEEE 48-bit MAC parser & RFC 4291 EUI-64 derivation, offline read-only JWT decoder
//! (unverified signature labeling, UTC ISO-8601 timestamps, control/Bidi stripping),
//! HTML entity encode/decode (surrogate/control/Bidi numeric entity rejection),
//! and bare-word anti-hijack invariants.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use super::net_crypto_tools::{eval_html, eval_jwt, eval_mac};
use crate::apps_and_store::omniray_dev::try_eval_dev_tool;

fn make_jwt(header_json: &str, payload_json: &str, sig: &[u8]) -> String {
    let h = URL_SAFE_NO_PAD.encode(header_json.as_bytes());
    let p = URL_SAFE_NO_PAD.encode(payload_json.as_bytes());
    let s = URL_SAFE_NO_PAD.encode(sig);
    format!("{h}.{p}.{s}")
}

#[test]
fn mac_parses_all_formats_and_derives_eui64_link_local() {
    let expected_colon = "00:11:22:33:44:55";
    let expected_sub = "Unicast · Global (OUI) · EUI-64 fe80::211:22ff:fe33:4455";
    for input in [
        "00:11:22:33:44:55",
        "00-11-22-33-44-55",
        "0011.2233.4455",
        "001122334455",
    ] {
        let res = try_eval_dev_tool(&format!("mac {input}")).expect(input);
        assert_eq!(res.primary_output, expected_colon, "input {input}");
        assert_eq!(res.subtitle, expected_sub, "input {input}");
    }

    let upper = eval_mac("AA-BB-CC-DD-EE-FF").expect("upper hyphen");
    assert_eq!(upper.primary_output, "aa:bb:cc:dd:ee:ff");
    assert_eq!(
        upper.subtitle,
        "Unicast · LAA (local) · EUI-64 fe80::a8bb:ccff:fedd:eeff"
    );

    let laa = eval_mac("52:54:00:12:34:56").expect("laa unicast");
    assert_eq!(laa.primary_output, "52:54:00:12:34:56");
    assert_eq!(
        laa.subtitle,
        "Unicast · LAA (local) · EUI-64 fe80::5054:ff:fe12:3456"
    );

    let mcast = eval_mac("0100.5e00.0001").expect("multicast cisco");
    assert_eq!(mcast.primary_output, "01:00:5e:00:00:01");
    assert_eq!(
        mcast.subtitle,
        "Multicast · Global (OUI) · EUI-64 fe80::300:5eff:fe00:1"
    );

    let bcast = try_eval_dev_tool("mac FF:FF:FF:FF:FF:FF").expect("broadcast");
    assert_eq!(bcast.primary_output, "ff:ff:ff:ff:ff:ff");
    assert_eq!(
        bcast.subtitle,
        "Broadcast · LAA (local) · EUI-64 fe80::fdff:ffff:feff:ffff"
    );

    let zero = eval_mac("0000.0000.0000").expect("all zeros");
    assert_eq!(zero.primary_output, "00:00:00:00:00:00");
    assert_eq!(
        zero.subtitle,
        "Unicast · Global (OUI) · EUI-64 fe80::200:ff:fe00:0"
    );
}

#[test]
fn mac_rejects_mixed_separators_and_invalid_lengths() {
    for bad in [
        "",
        "00:11-22:33:44:55",
        "0011.2233:4455",
        "0011.2233-4455",
        "00:11:22:33:44",
        "00:11:22:33:44:55:66",
        "0011.2233.4455.6677",
        "00112233445",
        "0011223344556",
        "00:11:22:33:44:GG",
        "0:11:22:33:44:55",
        "00:11:22:33:44:55 extra",
    ] {
        assert!(eval_mac(bad).is_none(), "expected None for mac {bad:?}");
    }
}

#[test]
fn jwt_decodes_header_claims_and_timestamps_with_unverified_label() {
    let token = make_jwt(
        r#"{"alg":"RS256","typ":"JWT"}"#,
        r#"{"sub":"alice","iss":"https://auth.example","aud":["api","web"],"iat":1700000000,"nbf":1700000000,"exp":1700003600}"#,
        b"fake-sig-bytes",
    );
    let res = try_eval_dev_tool(&format!("jwt {token}")).expect("valid jwt");
    assert_eq!(res.primary_output, "RS256 · JWT (unverified signature)");
    assert!(res.subtitle.contains("sub=alice"));
    assert!(res.subtitle.contains("iss=https://auth.example"));
    assert!(res.subtitle.contains("aud=api, web"));
    assert!(res.subtitle.contains("exp=2023-11-14T23:13:20Z"));
    assert!(res.subtitle.contains("iat=2023-11-14T22:13:20Z"));
    assert!(res.subtitle.contains("nbf=2023-11-14T22:13:20Z"));

    // Unsecured JWT (empty signature segment) still labeled unverified signature.
    let unsigned = make_jwt(r#"{"alg":"none"}"#, r#"{"sub":"bob","exp":0}"#, b"");
    let res_u = eval_jwt(&unsigned).expect("unsigned jwt");
    assert_eq!(
        res_u.primary_output,
        "none (unverified signature · unsigned)"
    );
    assert_eq!(res_u.subtitle, "sub=bob · exp=1970-01-01T00:00:00Z");

    // Non-standard claims only.
    let custom = make_jwt(r#"{"alg":"HS256"}"#, r#"{"foo":"bar","n":1}"#, b"sig");
    let res_c = eval_jwt(&custom).expect("custom claims jwt");
    assert_eq!(res_c.primary_output, "HS256 (unverified signature)");
    assert_eq!(res_c.subtitle, "2 claim(s) · no standard claims");
}

#[test]
fn jwt_strips_controls_and_canonical_17_bidi_bom_zwsp_chars() {
    let dirty_header = r#"{"alg":"HS\u0007256\u202e","typ":"J\u200bWT\ufeff"}"#;
    let dirty_payload =
        r#"{"sub":"al\u061c\u200b\u200c\u200d\u200e\u200f\u202a\u202b\u202c\u202d\u202e\u2060\u2066\u2067\u2068\u2069\ufeff\u0000\u001b\u007f\u009bice"}"#;
    let token = make_jwt(dirty_header, dirty_payload, b"sig");
    let res = eval_jwt(&token).expect("sanitized jwt");
    assert_eq!(res.primary_output, "HS256 · JWT (unverified signature)");
    assert_eq!(res.subtitle, "sub=alice");

    for text in [&res.primary_output, &res.subtitle] {
        assert!(!text.chars().any(char::is_control));
        assert!(!text.chars().any(|c| matches!(
            c,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )));
    }
}

#[test]
fn jwt_rejects_malformed_and_oversized_tokens() {
    let h = URL_SAFE_NO_PAD.encode(b"{}");
    let bad_json = URL_SAFE_NO_PAD.encode(b"not-json");
    let arr_json = URL_SAFE_NO_PAD.encode(b"[1,2]");
    let oversized = format!("{h}.{}.s", "A".repeat(4100));

    for bad in [
        "",
        "a.b",
        "a.b.c.d",
        "a..c",
        "..c",
        "!!!.!!!.sig",
        &format!("{h}.{bad_json}.sig"),
        &format!("{h}.{arr_json}.sig"),
        &format!("{h}.{h}.not valid"),
        &format!("{h}.{h}.bad!sig"),
        &oversized,
    ] {
        assert!(eval_jwt(bad).is_none(), "expected None for jwt len={}", bad.len());
    }
}

#[test]
fn html_encodes_and_decodes_without_double_decoding() {
    let enc = try_eval_dev_tool(r#"html enc <a href="x&y">it's</a>"#).expect("html enc");
    assert_eq!(
        enc.primary_output,
        "&lt;a href=&quot;x&amp;y&quot;&gt;it&#39;s&lt;/a&gt;"
    );
    assert!(enc.subtitle.starts_with("HTML encoded (8 escaped"));

    let enc_long = eval_html("ENCODE <b>&</b>").expect("ENCODE");
    assert_eq!(enc_long.primary_output, "&lt;b&gt;&amp;&lt;/b&gt;");

    let dec = try_eval_dev_tool(
        "html dec &lt;tag a=&quot;1&quot;&gt;&amp;&apos;&#39;&nbsp;&#x41;&#66;&lt;/tag&gt;",
    )
    .expect("html dec");
    assert_eq!(dec.primary_output, "<tag a=\"1\">&''\u{00A0}AB</tag>");
    assert!(dec.subtitle.starts_with("HTML decoded (12 entities"));

    // Must not double-decode nested entities.
    let single_pass = eval_html("decode &amp;lt;&#38;gt;").expect("single pass");
    assert_eq!(single_pass.primary_output, "&lt;&gt;");

    // Plain ampersands and unknown named entities pass through untouched.
    let passthrough = eval_html("dec a & b &unknown; &lt;c&gt;").expect("passthrough");
    assert_eq!(passthrough.primary_output, "a & b &unknown; <c>");
}

#[test]
fn html_rejects_surrogate_control_bidi_and_malformed_numeric_entities() {
    let bad_entities = [
        // UTF-16 surrogates & out-of-range
        "dec &#xD800;",
        "dec &#xDFFF;",
        "dec &#55296;",
        "dec &#x110000;",
        // C0 / DEL / C1 controls
        "dec &#0;",
        "dec &#9;",
        "dec &#10;",
        "dec &#x1B;",
        "dec &#31;",
        "dec &#127;",
        "dec &#x80;",
        "dec &#x9F;",
        // Canonical 17 Bidi / BOM / ZWSP chars
        "dec &#x061C;",
        "dec &#x200B;",
        "dec &#x200C;",
        "dec &#x200D;",
        "dec &#x200E;",
        "dec &#x200F;",
        "dec &#x202A;",
        "dec &#x202B;",
        "dec &#x202C;",
        "dec &#x202D;",
        "dec &#x202E;",
        "dec &#x2060;",
        "dec &#x2066;",
        "dec &#x2067;",
        "dec &#x2068;",
        "dec &#x2069;",
        "dec &#xFEFF;",
        // Malformed numeric entities
        "dec &#;",
        "dec &#x;",
        "dec &#abc;",
        "dec &#xZZ;",
        "dec &#4294967296;",
        // Missing/invalid subcommand or empty payload
        "enc",
        "dec",
        "enc   ",
        "dec   ",
        "raw <b>hi</b>",
        "<b>hi</b>",
    ];

    for bad in bad_entities {
        assert!(eval_html(bad).is_none(), "expected None for html {bad:?}");
    }
}

#[test]
fn v8_commands_never_hijack_bare_words_or_whitespace_only_args() {
    for bare in [
        "mac",
        "jwt",
        "html",
        "MAC",
        "JWT",
        "HTML",
        "mac   ",
        "jwt   ",
        "html   ",
        "html enc",
        "html dec",
        "html enc   ",
        "html dec   ",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare or empty-arg query {bare:?} must return None"
        );
    }
}
