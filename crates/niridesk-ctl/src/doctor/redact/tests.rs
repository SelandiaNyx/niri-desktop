//! Focused unit tests for `doctor::redact` edge cases (tabs, quoted headers, escaped quotes,
//! cloud/API/dev secret token prefixes, false-positive guards, and Rust `::` paths).

use super::{RedactionContext, audit_no_pii_leaks, redact_text};

#[test]
fn redact_handles_tab_separated_secrets_quoted_line_headers_and_escaped_quotes() {
    let ctx = RedactionContext {
        username: Some("alice".to_string()),
        home_dir: Some("/home/alice".to_string()),
        hostname: Some("workstation".to_string()),
    };
    let sample = "\
Authorization:\tBearer SuperSecretTabToken99
Cookie: \"a=1\"; session=TopSecretCookieTail
api_key=\"abc\\\"DEF999\" tail_ok
X-API-Key:\tMySecretApiHeader42
password=\"unclosed_next_line
safe_after_newline=1
";
    let (redacted, count) = redact_text(sample, &ctx);
    assert!(count >= 5, "expected >= 5 redactions, got {count}");
    for leaked in [
        "SuperSecretTabToken99",
        "TopSecretCookieTail",
        "abc\\\"DEF999",
        "MySecretApiHeader42",
        "unclosed_next_line",
    ] {
        assert!(!redacted.contains(leaked), "leaked '{leaked}' in:\n{redacted}");
    }
    assert!(redacted.contains("tail_ok"), "over-consumed past escaped quote:\n{redacted}");
    assert!(redacted.contains("safe_after_newline=1"), "over-consumed past newline:\n{redacted}");
    assert!(audit_no_pii_leaks(&redacted, &ctx).is_ok());
}

#[test]
fn redact_ipv6_ignores_rust_double_colon_paths_and_scrubs_extended_secret_prefixes() {
    let ctx = RedactionContext {
        username: None,
        home_dir: None,
        hostname: None,
    };
    let sample = "\
path=dead::beef::cafe
v6=fe80::1
tokens: ghu_1234567890ab ghs_abcdefghijkl ghr_001122334455 glpat-xyz987654321 AKIAIOSFODNN7EXAMPLE
";
    let (redacted, count) = redact_text(sample, &ctx);
    assert!(count >= 6, "expected >= 6 redactions, got {count}");
    assert!(redacted.contains("dead::beef::cafe"), "corrupted Rust path:\n{redacted}");
    assert!(redacted.contains("v6=<redacted-ipv6>"), "missed IPv6:\n{redacted}");
    for leaked in [
        "ghu_1234567890ab",
        "ghs_abcdefghijkl",
        "ghr_001122334455",
        "glpat-xyz987654321",
        "AKIAIOSFODNN7EXAMPLE",
    ] {
        assert!(!redacted.contains(leaked), "leaked '{leaked}' in:\n{redacted}");
    }
    assert!(audit_no_pii_leaks(&redacted, &ctx).is_ok());
}

#[test]
fn redact_pem_private_key_blocks_scrub_headers_body_and_footers() {
    let ctx = RedactionContext {
        username: None,
        home_dir: None,
        hostname: None,
    };
    let sample = "\
cert_header=-----BEGIN CERTIFICATE-----
cert_body=MIIFakePublicCert
-----END CERTIFICATE-----
-----BEGIN PRIVATE KEY-----
MIIEvFakePkcs8BodyLine==
-----END PRIVATE KEY-----
middle_ok=1
-----BEGIN RSA PRIVATE KEY-----
Proc-Type: 4,ENCRYPTED
DEK-Info: AES-128-CBC,0123456789ABCDEF

MIIEvFakeRsaBodyLine==
-----END RSA PRIVATE KEY-----
-----BEGIN EC PRIVATE KEY-----
MHcCAQEEFakeEcBody==
-----END EC PRIVATE KEY-----
-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEFake==
-----END OPENSSH PRIVATE KEY-----
-----BEGIN PGP PRIVATE KEY BLOCK-----
lQOYBFakePgpBody==
-----END PGP PRIVATE KEY BLOCK-----
after_ok=1
";
    let (redacted, count) = redact_text(sample, &ctx);
    assert!(count >= 16, "expected >= 16 PEM line redactions, got {count}");
    for leaked in [
        "BEGIN PRIVATE KEY",
        "END PRIVATE KEY",
        "MIIEvFakePkcs8BodyLine",
        "BEGIN RSA PRIVATE KEY",
        "Proc-Type:",
        "DEK-Info:",
        "MIIEvFakeRsaBodyLine",
        "BEGIN EC PRIVATE KEY",
        "MHcCAQEEFakeEcBody",
        "BEGIN OPENSSH PRIVATE KEY",
        "b3BlbnNzaC1rZXktdjEFake",
        "BEGIN PGP PRIVATE KEY BLOCK",
        "lQOYBFakePgpBody",
    ] {
        assert!(!redacted.contains(leaked), "leaked '{leaked}' in:\n{redacted}");
    }
    for kept in [
        "-----BEGIN CERTIFICATE-----",
        "cert_body=MIIFakePublicCert",
        "middle_ok=1",
        "after_ok=1",
    ] {
        assert!(redacted.contains(kept), "expected '{kept}' preserved in:\n{redacted}");
    }
    let (rescan, rescan_count) = redact_text(&redacted, &ctx);
    assert_eq!(rescan, redacted);
    assert_eq!(rescan_count, 0, "PEM redaction must be idempotent");
    assert!(audit_no_pii_leaks(&redacted, &ctx).is_ok());
}

#[test]
fn redact_pem_handles_truncated_unclosed_blocks_and_orphan_end_markers() {
    let ctx = RedactionContext {
        username: None,
        home_dir: None,
        hostname: None,
    };
    let truncated = "\
prefix_ok=1
-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEFake
still_secret_line=1
";
    let (red_trunc, c_trunc) = redact_text(truncated, &ctx);
    assert!(c_trunc >= 3, "expected >= 3 redactions, got {c_trunc}");
    assert!(red_trunc.contains("prefix_ok=1"));
    assert!(!red_trunc.contains("OPENSSH PRIVATE KEY"));
    assert!(!red_trunc.contains("b3BlbnNzaC1rZXktdjEFake"));
    assert!(!red_trunc.contains("still_secret_line=1"));
    assert!(audit_no_pii_leaks(truncated, &ctx).is_err());
    assert!(audit_no_pii_leaks(&red_trunc, &ctx).is_ok());

    let orphan_end = "tail -----END RSA PRIVATE KEY----- after_ok=1\n";
    let (red_end, c_end) = redact_text(orphan_end, &ctx);
    assert_eq!(c_end, 1);
    assert!(red_end.contains("tail <redacted-private-key> after_ok=1"));
    assert!(audit_no_pii_leaks(orphan_end, &ctx).is_err());
    assert!(audit_no_pii_leaks(&red_end, &ctx).is_ok());

    let inline = "k=\"-----BEGIN PRIVATE KEY-----INLINEBODY123-----END PRIVATE KEY-----\" ok=1\n";
    let (red_inline, c_inline) = redact_text(inline, &ctx);
    assert_eq!(c_inline, 1);
    assert_eq!(red_inline, "k=\"<redacted-private-key>\" ok=1\n");
    assert!(audit_no_pii_leaks(&red_inline, &ctx).is_ok());
}

#[test]
fn redact_pem_preserves_crlf_and_handles_multiple_inline_blocks_per_line() {
    let ctx = RedactionContext {
        username: None,
        home_dir: None,
        hostname: None,
    };
    let sample = "-----begin ec private key-----\r\nSecretBodyCrlf==\r\n-----end ec private key-----\r\n\
a -----BEGIN PRIVATE KEY-----B1-----END PRIVATE KEY----- b -----BEGIN RSA PRIVATE KEY-----B2-----END RSA PRIVATE KEY----- c\n\
-----BEGIN PRIVATE KEY-----\nBODY_A\n-----END PRIVATE KEY----- -----BEGIN EC PRIVATE KEY-----\nBODY_B\n-----END EC PRIVATE KEY-----\nsafe_after=1\n";
    let (redacted, count) = redact_text(sample, &ctx);
    assert!(count >= 10, "expected >= 10 redactions, got {count}");
    for leaked in [
        "ec private key",
        "SecretBodyCrlf",
        "B1",
        "B2",
        "BODY_A",
        "BODY_B",
        "BEGIN PRIVATE KEY",
        "END PRIVATE KEY",
    ] {
        assert!(!redacted.contains(leaked), "leaked '{leaked}' in:\n{redacted}");
    }
    assert!(redacted.contains("\r\n"), "CRLF line endings must be preserved");
    assert!(redacted.contains("a <redacted-private-key> b <redacted-private-key> c\n"));
    assert!(redacted.contains("safe_after=1\n"));
    assert!(audit_no_pii_leaks(&redacted, &ctx).is_ok());
}

#[test]
fn redact_x_api_key_and_x_auth_token_case_insensitive_colon_and_equals() {
    let ctx = RedactionContext {
        username: None,
        home_dir: None,
        hostname: None,
    };
    let sample = "\
X-API-Key: SecretColon11
x-api-key=secret_eq_22
X-API-KEY=SECRET_UPPER_33
X-Api-Key:\tTabApiSecret44
X-API-Key=\"abc=1\"; tail=SecretQuoted55
X-Auth-Token: AuthColon66
x-auth-token=auth_eq_77
X-AUTH-TOKEN=AUTH_UPPER_88
safe_next_line=1
";
    let (redacted, count) = redact_text(sample, &ctx);
    assert_eq!(count, 8, "expected exactly 8 header redactions, got {count}:\n{redacted}");
    for leaked in [
        "SecretColon11",
        "secret_eq_22",
        "SECRET_UPPER_33",
        "TabApiSecret44",
        "SecretQuoted55",
        "AuthColon66",
        "auth_eq_77",
        "AUTH_UPPER_88",
    ] {
        assert!(!redacted.contains(leaked), "leaked '{leaked}' in:\n{redacted}");
    }
    assert!(redacted.contains("safe_next_line=1"));
    let (rescan, rescan_count) = redact_text(&redacted, &ctx);
    assert_eq!(rescan, redacted);
    assert_eq!(rescan_count, 0);
    assert!(audit_no_pii_leaks(&redacted, &ctx).is_ok());
    for raw in [
        "X-API-Key=raw_eq_secret",
        "x-api-key: raw_colon_secret",
        "X-Auth-Token=raw_auth_eq",
        "x-auth-token: raw_auth_colon",
    ] {
        assert!(audit_no_pii_leaks(raw, &ctx).is_err(), "audit missed '{raw}'");
    }
}

#[test]
fn redact_ssh_key_blobs_cover_rsa_ed25519_ecdsa_and_ignore_prose() {
    let ctx = RedactionContext {
        username: Some("alice".to_string()),
        home_dir: Some("/home/alice".to_string()),
        hostname: Some("workstation".to_string()),
    };
    let rsa_blob = "AAAAB3NzaC1yc2EAAAADAQABAAABgQC+test/rsa==";
    let ed_blob = "AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
    let ecdsa_blob = "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBFakeEcdsa==";
    let sample = format!(
        "\
SSH-RSA {rsa_blob}
ssh-ed25519 {ed_blob} alice@workstation
ecdsa-sha2-nistp256\t{ecdsa_blob}
prose: ssh-rsa algorithm ssh-ed25519 failed ssh-rsa key_exchange_timeout_exceeded
cert: ssh-rsa-cert-v01@openssh.com AAAAB3NzaC1yc2EAAAADAQAB
"
    );
    let (redacted, count) = redact_text(&sample, &ctx);
    assert!(count >= 5, "expected >= 5 redactions (3 SSH + user + host), got {count}");
    for leaked in [rsa_blob, ed_blob, ecdsa_blob, "alice", "workstation"] {
        assert!(!redacted.contains(leaked), "leaked '{leaked}' in:\n{redacted}");
    }
    for kept in [
        "SSH-RSA <redacted-ssh-key>",
        "ssh-ed25519 <redacted-ssh-key> <user>@<host>",
        "ecdsa-sha2-nistp256\t<redacted-ssh-key>",
        "ssh-rsa algorithm",
        "ssh-ed25519 failed",
        "ssh-rsa key_exchange_timeout_exceeded",
        "ssh-rsa-cert-v01@openssh.com",
    ] {
        assert!(redacted.contains(kept), "expected '{kept}' preserved in:\n{redacted}");
    }
    let (rescan, rescan_count) = redact_text(&redacted, &ctx);
    assert_eq!(rescan, redacted);
    assert_eq!(rescan_count, 0);
    assert!(audit_no_pii_leaks(&redacted, &ctx).is_ok());
}

#[test]
fn audit_no_pii_leaks_rejects_raw_pem_headers_and_ssh_blobs_fail_closed() {
    let ctx = RedactionContext {
        username: Some("alice".to_string()),
        home_dir: Some("/home/alice".to_string()),
        hostname: Some("workstation".to_string()),
    };
    let cases = [
        "path=/home/alice/.ssh",
        "owner=alice",
        "tok=ghp_1234567890abcdef",
        "pat=github_pat_1234567890",
        "gl=glpat-1234567890ab",
        "slack=xoxb-1234567890ab",
        "Authorization: Bearer abcdef123456",
        "X-API-Key=supersecret99",
        "X-Auth-Token=authtoken99",
        "-----BEGIN RSA PRIVATE KEY-----",
        "-----END OPENSSH PRIVATE KEY-----",
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFakeKeyMaterial123456",
        "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAABgQC+fake==",
        "ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAI",
    ];
    for raw in cases {
        assert!(
            audit_no_pii_leaks(raw, &ctx).is_err(),
            "fail-closed audit must reject raw input: {raw}"
        );
        let (redacted, count) = redact_text(raw, &ctx);
        assert!(count >= 1, "expected redaction for raw input: {raw}");
        assert!(
            audit_no_pii_leaks(&redacted, &ctx).is_ok(),
            "audit rejected redacted output '{redacted}' for raw input: {raw}"
        );
    }
}

#[test]
fn redact_and_audit_cloud_api_and_dev_token_prefixes_fail_closed() {
    let ctx = RedactionContext {
        username: None,
        home_dir: None,
        hostname: None,
    };
    let cases = [
        // AWS access keys (`AKIA[0-9A-Z]{16}`, `ASIA[0-9A-Z]{16}`)
        ("AKIA", "aws=AKIAIOSFODNN7EXAMPLE"),
        ("ASIA", "aws_temp=\"ASIA0123456789ABCDEF\""),
        // GitHub classic (`gh[pousr]_`) and fine-grained (`github_pat_`) tokens
        ("ghp_", "ghp_0123456789abcdefghij"),
        ("gho_", "gho_0123456789abcdefghij"),
        ("ghu_", "ghu_0123456789abcdefghij"),
        ("ghs_", "ghs_0123456789abcdefghij"),
        ("ghr_", "ghr_0123456789abcdefghij"),
        ("github_pat_", "github_pat_0123456789_ABCDEFGHIJ"),
        // OpenAI / Anthropic keys (`sk-(?:proj-|ant-)?[A-Za-z0-9_-]{20,}`)
        ("sk-", "key=sk-0123456789abcdefghij"),
        ("sk-proj-", "OPENAI=sk-proj-0123456789_abcdef-GHIJ"),
        ("sk-ant-", "ANTHROPIC=sk-ant-api03-0123456789_abcdef"),
        // Slack tokens (`xox[baprs]-[A-Za-z0-9-]{10,}`)
        ("xoxb-", "xoxb-1234567890-abcdef"),
        ("xoxa-", "xoxa-1234567890-abcdef"),
        ("xoxp-", "xoxp-1234567890-abcdef"),
        ("xoxr-", "xoxr-1234567890-abcdef"),
        ("xoxs-", "xoxs-1234567890-abcdef"),
        // Google API key (`AIza[0-9A-Za-z_-]{35}`)
        ("AIza", "url=https://example.com/?k=AIza0123456789abcdefghijklmnopqrs-_0123."),
        // GitLab PAT (`glpat-[A-Za-z0-9_-]{20,}`)
        ("glpat-", "glpat-0123456789abcdef_GHIJ"),
    ];
    for (prefix, raw) in cases {
        let err = audit_no_pii_leaks(raw, &ctx).unwrap_err();
        assert!(
            err.iter().any(|m| m.contains(prefix)),
            "expected leak audit error mentioning '{prefix}' for '{raw}', got: {err:?}"
        );
        let (redacted, count) = redact_text(raw, &ctx);
        assert_eq!(count, 1, "expected 1 redaction for '{raw}', got {count}: {redacted}");
        assert!(
            redacted.contains("<redacted-secret>"),
            "missing redaction marker for '{raw}': {redacted}"
        );
        assert!(
            audit_no_pii_leaks(&redacted, &ctx).is_ok(),
            "audit rejected redacted '{redacted}' for '{raw}'"
        );
        let (rescan, rescan_count) = redact_text(&redacted, &ctx);
        assert_eq!(rescan, redacted);
        assert_eq!(rescan_count, 0, "redaction must be idempotent for '{raw}'");
    }
    // Verify trailing sentence period is preserved after Google API key.
    let (google_red, _) = redact_text("key AIza0123456789abcdefghijklmnopqrs-_0123.", &ctx);
    assert_eq!(google_red, "key <redacted-secret>.");
    // Verify UTF-8 non-ASCII prefix boundary does not panic and still scrubs.
    let (utf8_red, utf8_count) = redact_text("密钥ghp_0123456789abcdefghij", &ctx);
    assert_eq!(utf8_count, 1);
    assert_eq!(utf8_red, "密钥<redacted-secret>");
    // Verify repeated tokens produce a single deduplicated audit entry for that prefix.
    let dup = audit_no_pii_leaks("AKIA0123456789ABCDEF AKIAFEDCBA9876543210", &ctx).unwrap_err();
    assert_eq!(dup.len(), 1, "expected deduplicated audit error, got: {dup:?}");
}

#[test]
fn redact_and_audit_ignore_normal_logs_uuids_paths_and_short_prefixes() {
    let ctx = RedactionContext {
        username: None,
        home_dir: None,
        hostname: None,
    };
    let benign = "\
2026-12-25T09:15:52Z niridesk-shell-compositor-service[1234]: frame rendered in 0.42ms
uuid=550e8400-e29b-41d4-a716-446655440000
path=/usr/lib/systemd/system/niridesk-shell.service
hash=deadbeef0123456789abcdef01234567
region=ASIA_PACIFIC_REGION_CONFIG asian_market_data=1
short_aws=AKIA12345678 lower_aws=akia0123456789abcdef
short_gh=ghp_short github_pat_123456789
short_gl=glpat-short123
short_sk=sk-short-word sk-proj-123456789012345 sk-ant-short123456
hyphen_id=my-sk-configuration-manager-service
short_slack=xoxb-short xoxs-12345
short_gapi=AIzaTooShort1234567890
docs: checking for prefix ghp_ and sk- markers
";
    let (redacted, count) = redact_text(benign, &ctx);
    assert_eq!(count, 0, "unexpected false-positive redactions in:\n{redacted}");
    assert_eq!(redacted, benign);
    assert!(audit_no_pii_leaks(benign, &ctx).is_ok());
}

#[test]
fn redact_handles_single_quotes_prefixed_labels_json_keys_and_custom_home_delims() {
    let ctx = RedactionContext {
        username: Some("alice".to_string()),
        home_dir: Some("/var/home/alice".to_string()),
        hostname: None,
    };
    let sample = "\
password='my secret pass' ok=1
ssid='Cafe, Guest' after=2
access_token=tok_access_11 refresh_token=tok_refresh_22 client_secret=cli_sec_33
db_password=db_pw_44 psk='wifi psk 55' wpa_psk=wpa_66 apikey: ak_77 passwd: pw_88 api-key: hk_99
{\"Cookie\": \"sid=json_cookie_1\", \"api_key\": \"json_key_2\", \"ok\": true}
url=file:///var/home/alice?a=1 <dir=/var/home/alice>
sk-ssh-ed25519@openssh.com AAAAGnNrLXNzaC1lZDI1NTE5QG9wZW5zc2guY29tFakeKeyBlob
ssh-dss AAAAB3NzaC1kc3MAAACBAFakeDssKeyBlob12345
rust=foo::dead ipv6=::1 bad_v6=1234::5678:90ab:cdef:1111:2222:3333:4444
";
    let (redacted, count) = redact_text(sample, &ctx);
    assert!(count >= 16, "expected >= 16 redactions, got {count}:\n{redacted}");
    for leaked in [
        "my secret pass",
        "Cafe, Guest",
        "tok_access_11",
        "tok_refresh_22",
        "cli_sec_33",
        "db_pw_44",
        "wifi psk 55",
        "wpa_66",
        "ak_77",
        "pw_88",
        "hk_99",
        "json_cookie_1",
        "json_key_2",
        "/var/home/alice",
        "AAAAGnNrLXNzaC1lZDI1NTE5QG9wZW5zc2guY29tFakeKeyBlob",
        "AAAAB3NzaC1kc3MAAACBAFakeDssKeyBlob12345",
        "ipv6=::1",
    ] {
        assert!(!redacted.contains(leaked), "leaked '{leaked}' in:\n{redacted}");
    }
    for kept in [
        "ok=1",
        "after=2",
        "{\"Cookie\": \"<redacted-secret>\", \"api_key\": \"<redacted-secret>\", \"ok\": true}",
        "url=file://~?a=1",
        "<dir=~>",
        "rust=foo::dead",
        "ipv6=<redacted-ipv6>",
        "bad_v6=1234::5678:90ab:cdef:1111:2222:3333:4444",
    ] {
        assert!(redacted.contains(kept), "expected '{kept}' preserved in:\n{redacted}");
    }
    let (rescan, rescan_count) = redact_text(&redacted, &ctx);
    assert_eq!(rescan, redacted);
    assert_eq!(rescan_count, 0, "redaction must be idempotent");
    assert!(audit_no_pii_leaks(&redacted, &ctx).is_ok());
    assert!(audit_no_pii_leaks("{\"Cookie\": \"sid=raw\"}", &ctx).is_err());
}

#[test]
fn redact_multiline_bearer_cookie_and_token_preserves_crlf_and_safe_neighbors() {
    let ctx = RedactionContext {
        username: Some("alice".to_string()),
        home_dir: Some("/home/alice".to_string()),
        hostname: Some("workstation".to_string()),
    };
    let sample = concat!(
        "Authorization: Bearer MultiLineTok1\r\n",
        "Proxy-Authorization: Bearer MultiLineTok2\r\n",
        "Authorization:\n",
        "  Bearer FoldedLineTok3\n",
        "Cookie: a=1; session=MultiLineCookie4\r\n",
        "Set-Cookie: sid=MultiLineSetCookie5; HttpOnly\r\n",
        "token:\n",
        "  ghp_0123456789abcdefghij\n",
        "token=MultiLineTok6\n",
        "access_token: MultiLineAccess7\n",
        "refresh_token=\"MultiLineRefresh8\"\n",
        "safe_after_multiline=ok\n",
    );
    let (redacted, count) = redact_text(sample, &ctx);
    assert_eq!(count, 9, "expected exactly 9 redactions, got {count}:\n{redacted}");
    for leaked in [
        "MultiLineTok1",
        "MultiLineTok2",
        "FoldedLineTok3",
        "MultiLineCookie4",
        "MultiLineSetCookie5",
        "HttpOnly",
        "ghp_0123456789abcdefghij",
        "MultiLineTok6",
        "MultiLineAccess7",
        "MultiLineRefresh8",
    ] {
        assert!(!redacted.contains(leaked), "leaked '{leaked}' in:\n{redacted}");
    }
    for kept in [
        "Authorization: <redacted-secret>\r\n",
        "Proxy-Authorization: <redacted-secret>\r\n",
        "Authorization:\n  Bearer <redacted-secret>\n",
        "Cookie: <redacted-secret>\r\n",
        "Set-Cookie: <redacted-secret>\r\n",
        "token:\n  <redacted-secret>\n",
        "token=<redacted-secret>\n",
        "access_token: <redacted-secret>\n",
        "refresh_token=<redacted-secret>\n",
        "safe_after_multiline=ok\n",
    ] {
        assert!(redacted.contains(kept), "expected '{kept}' preserved in:\n{redacted}");
    }
    let (rescan, rescan_count) = redact_text(&redacted, &ctx);
    assert_eq!(rescan, redacted);
    assert_eq!(rescan_count, 0, "multi-line redaction must be idempotent");
    assert!(audit_no_pii_leaks(&redacted, &ctx).is_ok());
    assert!(audit_no_pii_leaks("Authorization:\n  Bearer RawFoldedTok\n", &ctx).is_err());
}

#[test]
fn redact_and_audit_handle_canonical_17_bidi_smuggling_without_leaks() {
    const CANONICAL_BIDI_17: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];
    let ctx = RedactionContext {
        username: Some("alice".to_string()),
        home_dir: Some("/home/alice".to_string()),
        hostname: Some("workstation".to_string()),
    };
    for ch in CANONICAL_BIDI_17 {
        let sample = format!(
            "Authorization:{ch}Bearer BidiHdrSecret{ch}End\n\
Cookie: {ch}sid=BidiCookieSecret; flag=1\r\n\
{ch}Bearer BidiStandaloneSecret\n\
token={ch}BidiKvSecret{ch}Tail safe=ok\n\
{ch}ghp_0123456789abcdefghij{ch}after\n\
path={ch}/home/alice{ch}\n"
        );
        let (redacted, count) = redact_text(&sample, &ctx);
        assert_eq!(
            count, 6,
            "expected exactly 6 redactions for U+{:04X}, got {count}:\n{redacted}",
            ch as u32
        );
        for leaked in [
            "BidiHdrSecret",
            "BidiCookieSecret",
            "flag=1",
            "BidiStandaloneSecret",
            "BidiKvSecret",
            "Tail",
            "ghp_0123456789abcdefghij",
            "/home/alice",
            "alice",
        ] {
            assert!(
                !redacted.contains(leaked),
                "leaked '{leaked}' for U+{:04X} in:\n{redacted}",
                ch as u32
            );
        }
        for kept in [
            "Authorization:<redacted-secret>\n",
            "Cookie: <redacted-secret>\r\n",
            "Bearer <redacted-secret>\n",
            "token=<redacted-secret> safe=ok\n",
            "after\n",
        ] {
            assert!(
                redacted.contains(kept),
                "expected '{kept}' preserved for U+{:04X} in:\n{redacted}",
                ch as u32
            );
        }
        let (rescan, rescan_count) = redact_text(&redacted, &ctx);
        assert_eq!(rescan, redacted);
        assert_eq!(rescan_count, 0, "redaction must be idempotent for U+{:04X}", ch as u32);
        assert!(
            audit_no_pii_leaks(&sample, &ctx).is_err(),
            "audit must reject raw Bidi-smuggled sample for U+{:04X}",
            ch as u32
        );
        assert!(
            audit_no_pii_leaks(&redacted, &ctx).is_ok(),
            "audit rejected redacted output for U+{:04X}:\n{redacted}",
            ch as u32
        );
        for raw in [
            format!("Authorization:{ch}Bearer Raw"),
            format!("Cookie: {ch}sid=raw"),
            format!("{ch}Bearer Raw"),
            format!("{ch}ghp_0123456789abcdefghij"),
        ] {
            assert!(
                audit_no_pii_leaks(&raw, &ctx).is_err(),
                "audit missed Bidi-smuggled '{raw}' (U+{:04X})",
                ch as u32
            );
        }
    }
}

#[test]
fn redact_and_audit_handle_interior_bidi_in_headers_labels_schemes_and_prefixes() {
    const CANONICAL_BIDI_17: [char; 17] = [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];
    let ctx = RedactionContext {
        username: Some("alice".to_string()),
        home_dir: Some("/home/alice".to_string()),
        hostname: Some("workstation".to_string()),
    };
    for ch in CANONICAL_BIDI_17 {
        let sample = format!(
            concat!(
                "Authori{ch}zation: Bearer hdr_tok\r\n",
                "Proxy-Authori{ch}zation: Bearer px_tok\r\n",
                "Cook{ch}ie: sid=ck_raw\r\n",
                "Set-Cook{ch}ie: sid=sc_raw; HttpOnly\r\n",
                "X-API{ch}-Key: xak_raw\r\n",
                "X-Auth{ch}-Token=xat_raw\r\n",
                "{{\"Cook{ch}ie\"{ch}:{ch} \"sid=jck_raw\", \"ok\": true}}\n",
                "Authori{ch}zation:\n",
                "  Bearer{ch} folded_tok\n",
                "Bearer{ch} scheme_tok\n",
                "tok{ch}en=kv_tok safe=ok\n",
                "pass{ch}word='kv pw'\n",
                "gh{ch}p_0123456789abcdefghij\n",
                "ghp_{ch}0123456789abcdefghij\n",
                "ghp_0123{ch}456789abcdefghij\n",
                "sk-{ch}0123456789abcdefghij\n",
                "sk{ch}-proj-{ch}0123456789_abcdef-GHIJ\n",
                "AK{ch}IA{ch}IOSFODNN7EXAMPLE\n",
                "path=dead::beef::cafe uuid=550e8400-e29b-41d4-a716-446655440000\n",
                "my-sk-{ch}configuration-manager-service ghp_{ch}short\n",
            ),
            ch = ch
        );
        let (redacted, count) = redact_text(&sample, &ctx);
        assert_eq!(
            count, 17,
            "expected exactly 17 redactions for U+{:04X}, got {count}:\n{redacted}",
            ch as u32
        );
        for leaked in [
            "hdr_tok",
            "px_tok",
            "ck_raw",
            "sc_raw",
            "HttpOnly",
            "xak_raw",
            "xat_raw",
            "jck_raw",
            "folded_tok",
            "scheme_tok",
            "kv_tok",
            "kv pw",
            "0123456789abcdefghij",
            "456789abcdefghij",
            "0123456789_abcdef-GHIJ",
            "IOSFODNN7EXAMPLE",
        ] {
            assert!(
                !redacted.contains(leaked),
                "leaked '{leaked}' for U+{:04X} in:\n{redacted}",
                ch as u32
            );
        }
        for kept in [
            format!("Authori{ch}zation: <redacted-secret>\r\n"),
            format!("Cook{ch}ie: <redacted-secret>\r\n"),
            format!("{{\"Cook{ch}ie\"{ch}:<redacted-secret>\n"),
            format!("Authori{ch}zation:\n  Bearer{ch} <redacted-secret>\n"),
            format!("Bearer{ch} <redacted-secret>\n"),
            format!("tok{ch}en=<redacted-secret> safe=ok\n"),
            "path=dead::beef::cafe uuid=550e8400-e29b-41d4-a716-446655440000\n".to_string(),
            format!("my-sk-{ch}configuration-manager-service ghp_{ch}short\n"),
        ] {
            assert!(
                redacted.contains(&kept),
                "expected '{kept}' preserved for U+{:04X} in:\n{redacted}",
                ch as u32
            );
        }
        let (rescan, rescan_count) = redact_text(&redacted, &ctx);
        assert_eq!(rescan, redacted);
        assert_eq!(rescan_count, 0, "interior Bidi redaction must be idempotent for U+{:04X}", ch as u32);
        assert!(
            audit_no_pii_leaks(&redacted, &ctx).is_ok(),
            "audit rejected redacted output for U+{:04X}:\n{redacted}",
            ch as u32
        );
        for raw in [
            format!("Bearer{ch} secret"),
            format!("Authori{ch}zation: Bearer tok"),
            format!("Cook{ch}ie: sid=raw"),
            format!("ghp_{ch}0123456789abcdefghij"),
            format!("sk-{ch}0123456789abcdefghij"),
        ] {
            assert!(
                audit_no_pii_leaks(&raw, &ctx).is_err(),
                "audit missed interior Bidi '{raw}' (U+{:04X})",
                ch as u32
            );
        }
    }
}
