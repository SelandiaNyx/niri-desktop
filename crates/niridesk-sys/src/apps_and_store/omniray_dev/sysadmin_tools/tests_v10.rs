//! Unit tests for Omni-Ray Offline Toolkit v10 (`crypto_text_tools.rs`):
//! SHA-512 lowercase 128-char hex digests (`ring`), IEEE 802.3 CRC-32 checksums (`flate2::Crc`),
//! identifier case conversion (`snake_case`, `kebab-case`, `camelCase`, `PascalCase`,
//! `SCREAMING_SNAKE`), ASCII control & canonical 17 Bidi/BOM/ZWSP stripping, bare-word anti-hijack
//! invariants, and oversized input rejection.

use super::crypto_text_tools::{eval_case, eval_crc32, eval_sha512};
use crate::apps_and_store::omniray_dev::{MAX_DEV_INPUT_BYTES, try_eval_dev_tool};

const SHA512_HELLO: &str = "9b71d224bd62f3785d96d46ad3ea3d73319bfbc2890caadae2dff72519673ca72323c3d99ba5c11d7c7acc6e14b8c5da0c4663475c2e5c3adef46f73bcdec043";
const SHA512_ABC: &str = "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f";
const SHA512_LAMBDA: &str = "9e9e3e2b09396c96a1c6e80fd7e669e21496972de9690dcaeb2262909ccb4d5ccc78ca6e4401f34d75ff7d01cc429cf9e4bc1b6ff6a94a40e8bdc1dedd9262b1";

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

#[test]
fn sha512_matches_known_nist_and_utf8_vectors() {
    let hello = try_eval_dev_tool("sha512 hello").expect("sha512 hello");
    assert_eq!(hello.primary_output.len(), 128);
    assert_eq!(hello.primary_output, SHA512_HELLO);
    assert_eq!(hello.subtitle, "SHA-512 (5 B · 512-bit)");
    assert!(hello.color.is_none());

    let abc = try_eval_dev_tool("SHA512 abc").expect("SHA512 abc");
    assert_eq!(abc.primary_output, SHA512_ABC);
    assert_eq!(abc.subtitle, "SHA-512 (3 B · 512-bit)");

    let lambda = eval_sha512("λ").expect("sha512 lambda");
    assert_eq!(lambda.primary_output, SHA512_LAMBDA);
    assert_eq!(lambda.subtitle, "SHA-512 (2 B · 512-bit)");
}

#[test]
fn crc32_matches_ieee_vectors_and_formats_hex_dec_and_bytes() {
    let check = try_eval_dev_tool("crc32 123456789").expect("crc32 check vector");
    assert_eq!(check.primary_output, "0xcbf43926");
    assert_eq!(
        check.subtitle,
        "CRC-32 IEEE 802.3 · 0xcbf43926 · dec 3421780262 · 9 B"
    );
    assert!(check.color.is_none());

    let hello = try_eval_dev_tool("CRC32 hello").expect("CRC32 hello");
    assert_eq!(hello.primary_output, "0x3610a686");
    assert_eq!(
        hello.subtitle,
        "CRC-32 IEEE 802.3 · 0x3610a686 · dec 907060870 · 5 B"
    );

    let abc = eval_crc32("abc").expect("crc32 abc");
    assert_eq!(abc.primary_output, "0x352441c2");
    assert_eq!(
        abc.subtitle,
        "CRC-32 IEEE 802.3 · 0x352441c2 · dec 891568578 · 3 B"
    );

    let lambda = eval_crc32("λ").expect("crc32 lambda");
    assert_eq!(lambda.primary_output, "0x4813823b");
    assert_eq!(
        lambda.subtitle,
        "CRC-32 IEEE 802.3 · 0x4813823b · dec 1209238075 · 2 B"
    );
}

#[test]
fn case_converts_all_styles_acronyms_digits_and_delimiters() {
    let cases = [
        (
            "camelCaseName",
            "camel_case_name",
            "camel-case-name",
            "camelCaseName",
            "CamelCaseName",
            "CAMEL_CASE_NAME",
        ),
        (
            "PascalCaseName",
            "pascal_case_name",
            "pascal-case-name",
            "pascalCaseName",
            "PascalCaseName",
            "PASCAL_CASE_NAME",
        ),
        (
            "snake_case_name",
            "snake_case_name",
            "snake-case-name",
            "snakeCaseName",
            "SnakeCaseName",
            "SNAKE_CASE_NAME",
        ),
        (
            "kebab-case-name",
            "kebab_case_name",
            "kebab-case-name",
            "kebabCaseName",
            "KebabCaseName",
            "KEBAB_CASE_NAME",
        ),
        (
            "HTTPServerError",
            "http_server_error",
            "http-server-error",
            "httpServerError",
            "HttpServerError",
            "HTTP_SERVER_ERROR",
        ),
        (
            "xml2Json",
            "xml2_json",
            "xml2-json",
            "xml2Json",
            "Xml2Json",
            "XML2_JSON",
        ),
        (
            "net.ipv4/addr config",
            "net_ipv4_addr_config",
            "net-ipv4-addr-config",
            "netIpv4AddrConfig",
            "NetIpv4AddrConfig",
            "NET_IPV4_ADDR_CONFIG",
        ),
        (
            "getHTTPResponseCode",
            "get_http_response_code",
            "get-http-response-code",
            "getHttpResponseCode",
            "GetHttpResponseCode",
            "GET_HTTP_RESPONSE_CODE",
        ),
    ];

    for (input, snake, kebab, camel, pascal, screaming) in cases {
        let res = try_eval_dev_tool(&format!("case {input}")).expect(input);
        assert_eq!(res.primary_output, snake, "input={input}");
        assert_eq!(
            res.subtitle,
            format!("kebab: {kebab} · camel: {camel} · Pascal: {pascal} · SCREAMING: {screaming}"),
            "input={input}"
        );
        assert!(res.color.is_none());
    }
}

#[test]
fn case_strips_controls_and_canonical_17_bidi_chars() {
    let dirty = "foo\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}\u{0000}\u{0007}\u{001B}\u{007F}\u{009B}Bar";
    let res = eval_case(dirty).expect("dirty identifier");
    assert_eq!(res.primary_output, "foo_bar");
    assert_eq!(
        res.subtitle,
        "kebab: foo-bar · camel: fooBar · Pascal: FooBar · SCREAMING: FOO_BAR"
    );
    for text in [&res.primary_output, &res.subtitle] {
        assert!(!text.chars().any(char::is_control));
        assert!(!text.chars().any(is_bidi_or_invisible));
    }

    // Inputs consisting solely of controls, Bidi/ZWSP, or punctuation yield None.
    let only_dirty = "\u{061C}\u{200B}\u{202E}\u{2066}\u{2069}\u{FEFF}\u{0000}\u{001B}\u{007F}___---...///";
    assert!(eval_case(only_dirty).is_none());
}

#[test]
fn v10_commands_reject_empty_bare_words_and_oversized_inputs() {
    for bare in [
        "sha512",
        "crc32",
        "case",
        "SHA512",
        "CRC32",
        "CASE",
        "sha512   ",
        "crc32   ",
        "case   ",
        "case ___---",
    ] {
        assert!(
            try_eval_dev_tool(bare).is_none(),
            "bare/empty query {bare:?} must return None"
        );
    }

    assert!(eval_sha512("").is_none());
    assert!(eval_sha512("   ").is_none());
    assert!(eval_crc32("").is_none());
    assert!(eval_crc32("   ").is_none());
    assert!(eval_case("").is_none());
    assert!(eval_case("   ").is_none());

    let at_limit = "a".repeat(MAX_DEV_INPUT_BYTES);
    assert!(eval_sha512(&at_limit).is_some());
    assert!(eval_crc32(&at_limit).is_some());
    assert!(eval_case(&at_limit).is_some());

    let over_limit = "a".repeat(MAX_DEV_INPUT_BYTES + 1);
    assert!(eval_sha512(&over_limit).is_none());
    assert!(eval_crc32(&over_limit).is_none());
    assert!(eval_case(&over_limit).is_none());
    assert!(try_eval_dev_tool(&format!("sha512 {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("crc32 {over_limit}")).is_none());
    assert!(try_eval_dev_tool(&format!("case {over_limit}")).is_none());
}
