//! Unit tests for `doctor::redact` covering PEM/SSH keys, Rust `::` vs IPv6 paths,
//! single-quoted/JSON/custom-home delimiters, and benign false-positive guards.
//!
//! - **Owns**: Path, key-block, and false-positive redaction tests.
//! - **Does NOT own**: Header/token-prefix and Bidi smuggling edge tests (see `secrets_and_edges`).

use super::{RedactionContext, audit_no_pii_leaks, redact_text};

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
