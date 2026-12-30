//! System proxy `environment.d` drop-in and lossless `/etc/hosts` marker-patch tests.

use crate::fs_safe::transaction::PrivateStage;
use std::fs;

use super::super::*;

#[test]
fn validates_writes_reads_and_isolates_proxy_environment_d_dropin() {
    assert_eq!(
        validate_proxy_url("http://127.0.0.1:7890").unwrap(),
        "http://127.0.0.1:7890"
    );
    assert_eq!(
        validate_proxy_url("SOCKS5H://[::1]:1080").unwrap(),
        "socks5h://[::1]:1080"
    );
    assert_eq!(
        validate_proxy_url("https://user:pass@proxy.corp.local:8443/").unwrap(),
        "https://user:pass@proxy.corp.local:8443/"
    );

    for bad_url in [
        "ftp://127.0.0.1:21",
        "http://127.0.0.1",
        "http://127.0.0.1:0",
        "http://127.0.0.1:70000",
        "http://bad host:8080",
        "http://127.0.0.1:7890/path",
        "http://127.0.0.1:7890\nEVIL=1",
        "http://127.0.0.1:7890;rm",
    ] {
        assert!(
            validate_proxy_url(bad_url).is_err(),
            "expected proxy URL validation failure for {bad_url:?}"
        );
    }

    assert_eq!(
        validate_no_proxy_list("localhost, 127.0.0.1, ::1, .corp.local, 10.0.0.0/8").unwrap(),
        "localhost,127.0.0.1,::1,.corp.local,10.0.0.0/8"
    );
    assert!(validate_no_proxy_list("localhost,,127.0.0.1").is_err());
    assert!(validate_no_proxy_list("bad host").is_err());
    assert!(validate_no_proxy_list("localhost\nEVIL=1").is_err());

    let tmp_guard = PrivateStage::in_runtime("proxy").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let env_dir = tmp.join("environment.d");
    fs::create_dir_all(&env_dir).unwrap();
    let sibling = env_dir.join("10-user-custom.conf");
    fs::write(&sibling, "EDITOR=nvim\n").unwrap();

    let target = env_dir.join("60-niridesk-proxy.conf");
    let cfg = SystemProxyConfig {
        enabled: true,
        http_proxy: "http://127.0.0.1:7890".into(),
        https_proxy: "http://127.0.0.1:7890".into(),
        all_proxy: "socks5://127.0.0.1:7891".into(),
        no_proxy: "localhost, 127.0.0.1, ::1".into(),
    };
    apply_system_proxy_config_at(&target, &cfg).unwrap();
    assert!(target.is_file());
    let raw = fs::read_to_string(&target).unwrap();
    assert!(raw.contains("HTTP_PROXY=http://127.0.0.1:7890\n"));
    assert!(raw.contains("http_proxy=http://127.0.0.1:7890\n"));
    assert!(raw.contains("HTTPS_PROXY=http://127.0.0.1:7890\n"));
    assert!(raw.contains("ALL_PROXY=socks5://127.0.0.1:7891\n"));
    assert!(raw.contains("no_proxy=localhost,127.0.0.1,::1\n"));

    let parsed = probe_system_proxy_config_at(&target);
    assert!(parsed.enabled);
    assert_eq!(parsed.http_proxy, "http://127.0.0.1:7890");
    assert_eq!(parsed.all_proxy, "socks5://127.0.0.1:7891");
    assert_eq!(parsed.no_proxy, "localhost,127.0.0.1,::1");

    // Disabling removes ONLY 60-niridesk-proxy.conf and leaves sibling untouched
    let disabled = SystemProxyConfig {
        enabled: false,
        ..cfg
    };
    apply_system_proxy_config_at(&target, &disabled).unwrap();
    assert!(!target.exists());
    assert_eq!(fs::read_to_string(&sibling).unwrap(), "EDITOR=nvim\n");

    // Cannot enable with all proxy URLs empty
    assert!(
        apply_system_proxy_config_at(
            &target,
            &SystemProxyConfig {
                enabled: true,
                http_proxy: String::new(),
                https_proxy: String::new(),
                all_proxy: String::new(),
                no_proxy: "localhost".into(),
            }
        )
        .is_err()
    );
}

#[test]
fn lossless_hosts_marker_patch_and_read_only_probes() {
    assert_eq!(validate_hosts_ip("127.0.0.1").unwrap(), "127.0.0.1");
    assert_eq!(validate_hosts_ip("2001:db8:0:0::1").unwrap(), "2001:db8::1");
    assert!(validate_hosts_ip("999.0.0.1").is_err());
    assert!(validate_hosts_ip("127.0.0.1/24").is_err());

    assert_eq!(
        validate_hosts_hostname("api.dev.local").unwrap(),
        "api.dev.local"
    );
    assert!(validate_hosts_hostname("-bad.local").is_err());
    assert!(validate_hosts_hostname("bad..local").is_err());
    assert!(validate_hosts_hostname("bad host").is_err());

    let base_hosts = "\
# Static table lookup for hostnames.
# See hosts(5) for details.
127.0.0.1\tlocalhost
::1\t\tlocalhost
192.168.1.50\tnas.home # manual entry
";
    let entries = vec![
        CustomHostEntry {
            ip: "127.0.0.1".into(),
            hostnames: vec!["api.local".into(), "web.local".into()],
            comment: Some("local dev".into()),
        },
        CustomHostEntry {
            ip: "::1".into(),
            hostnames: vec!["ipv6-dev.local".into()],
            comment: None,
        },
    ];

    let patched = patch_etc_hosts_block(base_hosts, &entries).unwrap();
    assert!(patched.starts_with(base_hosts));
    assert!(patched.contains("# BEGIN NIRIDESK HOSTS\n"));
    assert!(patched.contains("127.0.0.1 api.local web.local # local dev\n"));
    assert!(patched.contains("::1 ipv6-dev.local\n"));
    assert!(patched.contains("# END NIRIDESK HOSTS\n"));

    let parsed_entries = parse_niridesk_hosts_block(&patched).unwrap();
    assert_eq!(parsed_entries, entries);
    assert_eq!(count_external_hosts_entries(&patched), 3);

    // Update block in place while preserving trailing manual entry added later
    let with_tail = format!("{patched}\n10.0.0.99 extra-manual\n");
    let updated = patch_etc_hosts_block(
        &with_tail,
        &[CustomHostEntry {
            ip: "10.10.0.5".into(),
            hostnames: vec!["db.internal".into()],
            comment: None,
        }],
    )
    .unwrap();
    assert!(updated.contains("192.168.1.50\tnas.home # manual entry\n"));
    assert!(updated.contains("10.0.0.99 extra-manual\n"));
    assert!(!updated.contains("api.local"));
    assert!(updated.contains("10.10.0.5 db.internal\n"));
    assert_eq!(count_external_hosts_entries(&updated), 4);

    // Removing all custom entries leaves all original lines intact
    let cleared = patch_etc_hosts_block(&patched, &[]).unwrap();
    assert_eq!(cleared, base_hosts);

    // Unclosed / unmatched markers are safely rejected instead of corrupting /etc/hosts
    let broken = format!("{base_hosts}\n{HOSTS_BEGIN_MARKER}\n127.0.0.1 broken.local\n");
    assert!(patch_etc_hosts_block(&broken, &entries).is_err());

    // Probe the isolated fixture and reject a symlink to it
    let tmp_guard = PrivateStage::in_runtime("hosts").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let hosts_tmp = tmp.join("hosts");
    fs::write(&hosts_tmp, &patched).unwrap();
    let snap = probe_etc_hosts_entries_at(&hosts_tmp).unwrap();
    assert!(snap.hosts_file_exists);
    assert_eq!(snap.custom_entries, entries);
    assert_eq!(snap.system_entries_count, 3);

    let missing_snap = probe_etc_hosts_entries_at(&tmp.join("missing-hosts")).unwrap();
    assert!(!missing_snap.hosts_file_exists);
    assert!(missing_snap.custom_entries.is_empty());

    let link=tmp.join("hosts-link");
    std::os::unix::fs::symlink(&hosts_tmp,&link).unwrap();
    assert!(probe_etc_hosts_entries_at(&link).is_err());
    assert!(niridesk_config::hosts::validate_change(Some(base_hosts),Some(&patched)).is_ok());
    assert!(niridesk_config::hosts::validate_change(Some(&patched),Some(base_hosts)).is_ok());
    assert!(niridesk_config::hosts::validate_change(Some(&patched),None).is_err());
}

#[test]
fn rejects_symlinked_proxy_dropin_on_read() {
    let tmp_guard = PrivateStage::in_runtime("proxy-symlink").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let env_dir = tmp.join("environment.d");
    fs::create_dir_all(&env_dir).unwrap();

    // Each explicit editor is restricted to its own basename. Both files
    // use the canonical name so this test exercises the symlink check itself.
    let real_target = tmp.join("target").join("60-niridesk-proxy.conf");
    assert!(apply_system_proxy_config_at(&env_dir.join("other.conf"), &SystemProxyConfig::default()).is_err());
    let link_path = env_dir.join("60-niridesk-proxy.conf");
    let cfg = SystemProxyConfig {
        enabled: true,
        http_proxy: "http://127.0.0.1:7890".into(),
        https_proxy: String::new(),
        all_proxy: String::new(),
        no_proxy: "localhost,127.0.0.1".into(),
    };
    apply_system_proxy_config_at(&real_target, &cfg).unwrap();
    let regular = probe_system_proxy_config_at(&real_target);

    std::os::unix::fs::symlink(&real_target, &link_path).unwrap();
    let via_link = probe_system_proxy_config_at(&link_path);
    let write_rejected = apply_system_proxy_config_at(&link_path, &cfg).is_err();
    let remove_rejected = apply_system_proxy_config_at(
        &link_path,
        &SystemProxyConfig {
            enabled: false,
            ..cfg
        },
    )
    .is_err();
    let target_intact = fs::read_to_string(&real_target)
        .unwrap()
        .contains("HTTP_PROXY=http://127.0.0.1:7890\n");

    assert!(regular.enabled);
    assert_eq!(regular.http_proxy, "http://127.0.0.1:7890");
    assert!(!via_link.enabled);
    assert!(via_link.http_proxy.is_empty());
    assert!(via_link.https_proxy.is_empty());
    assert!(via_link.all_proxy.is_empty());
    assert_eq!(via_link.no_proxy, "localhost,127.0.0.1,::1");
    assert!(write_rejected);
    assert!(remove_rejected);
    assert!(target_intact);
}

#[test]
fn proxy_url_no_proxy_and_dropin_codec_cover_edge_cases() {
    use std::os::unix::fs::PermissionsExt;

    assert!(validate_proxy_url("   ").unwrap().is_empty());
    for scheme in ["HTTP", "Https", "SOCKS4", "socks4a", "SoCkS5", "socks5h"] {
        assert_eq!(validate_proxy_url(&format!("{scheme}://127.0.0.1:1080")).unwrap(), format!("{}://127.0.0.1:1080", scheme.to_ascii_lowercase()));
    }
    assert_eq!(validate_proxy_url("http://[2001:db8::1]:1").unwrap(), "http://[2001:db8::1]:1");
    assert_eq!(validate_proxy_url("http://127.0.0.1:65535").unwrap(), "http://127.0.0.1:65535");
    assert!(validate_proxy_url(&format!("http://{}@127.0.0.1:8080", "u".repeat(490))).is_ok());
    assert!(validate_proxy_url(&format!("http://{}@127.0.0.1:8080", "u".repeat(491))).is_err());
    for bad in [
        "127.0.0.1:8080", "http:///", "http://127.0.0.1:8080//", "http://@127.0.0.1:8080",
        "http://user@:8080", "http://[::1:8080", "http://[notv6]:8080", "http://[::1]",
        "http://-bad:8080", "http://127.0.0.1:", "http://127.0.0.1:+80", "http://127.0.0.1:65536",
        "http://127.0.0.1:8080?x=1", "http://127.0.0.1:8080\"x", "http://127.0.0.1:8080$x", "http://127.0.0.1:8080`id`",
    ] {
        assert!(validate_proxy_url(bad).is_err(), "expected err for {bad:?}");
    }

    assert!(validate_no_proxy_list("   ").unwrap().is_empty());
    assert_eq!(
        validate_no_proxy_list("*, LocalHost, localhost, [::1], 10.0.0.0/8, 192.168.1.0/32, fd00::/128, .corp.local:443, 127.0.0.1:3128").unwrap(),
        "*,LocalHost,[::1],10.0.0.0/8,192.168.1.0/32,fd00::/128,.corp.local:443,127.0.0.1:3128"
    );
    for bad in ["10.0.0.0/33", "fd00::/129", "10.0.0.0/abc", "10.0.0.0/", "localhost:0", "localhost:65536", ".::1", ",localhost", "localhost,"] {
        assert!(validate_no_proxy_list(bad).is_err(), "expected err for {bad:?}");
    }
    assert!(validate_no_proxy_list(&format!("{}:8080", "a".repeat(1020))).is_err());

    let parsed = parse_proxy_environment_d_conf(
        "# comment\nNO_EQUALS_LINE\nOTHER=ignored\nhttp_proxy=http://127.0.0.1:1001\n\
         HTTP_PROXY='http://127.0.0.1:1002'\nhttps_proxy=\"http://127.0.0.1:1003\"\n\
         ALL_PROXY=\"socks5://127.0.0.1:1004\nNO_PROXY=localhost\u{200B}\x07\n",
    );
    assert!(parsed.enabled);
    assert_eq!(parsed.http_proxy, "http://127.0.0.1:1002");
    assert_eq!(parsed.https_proxy, "http://127.0.0.1:1003");
    assert_eq!(parsed.all_proxy, "\"socks5://127.0.0.1:1004");
    assert_eq!(parsed.no_proxy, "localhost");
    assert!(!parse_proxy_environment_d_conf("NO_PROXY=localhost\n").enabled);

    let rendered = render_proxy_environment_d_conf(&SystemProxyConfig {
        enabled: false, http_proxy: "http://127.0.0.1:7890".into(), ..Default::default()
    }).unwrap();
    assert!(rendered.contains("HTTP_PROXY=http://127.0.0.1:7890\n") && !rendered.contains("HTTPS_PROXY=") && !rendered.contains("NO_PROXY="));
    assert!(render_proxy_environment_d_conf(&SystemProxyConfig::default()).is_err());
    assert!(render_proxy_environment_d_conf(&SystemProxyConfig {
        http_proxy: "http://127.0.0.1:7890".into(), no_proxy: "bad host".into(), ..Default::default()
    }).is_err());

    let tmp_guard = PrivateStage::in_runtime("proxy-edge").unwrap();
    let tmp = tmp_guard.path().to_owned();
    let target = tmp.join("60-niridesk-proxy.conf");
    let missing = probe_system_proxy_config_at(&target);
    assert!(!missing.enabled);
    assert_eq!(missing.no_proxy, "localhost,127.0.0.1,::1");
    assert!(apply_system_proxy_config_at(&target, &missing).is_ok());
    apply_system_proxy_config_at(&target, &SystemProxyConfig { enabled: true, http_proxy: "http://127.0.0.1:7890".into(), ..Default::default() }).unwrap();
    let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;

    assert_eq!(mode, 0o600);
}

#[test]
fn hosts_validation_crlf_marker_errors_and_malformed_lines() {
    let mk = |hosts: Vec<String>, comment: Option<String>| CustomHostEntry { ip: "127.0.0.1".into(), hostnames: hosts, comment };

    assert!(validate_hosts_ip("   ").is_err());
    assert_eq!(validate_hosts_ip("  2001:0db8::1  ").unwrap(), "2001:db8::1");
    assert!(validate_hosts_ip("fe80::1%eth0").is_err());

    let lbl63 = "a".repeat(63);
    assert_eq!(validate_hosts_hostname("localhost").unwrap(), "localhost");
    assert_eq!(validate_hosts_hostname("a.local.").unwrap(), "a.local.");
    assert!(validate_hosts_hostname(&lbl63).is_ok());
    assert!(validate_hosts_hostname(&"a".repeat(64)).is_err());
    assert!(validate_hosts_hostname(&format!("{lbl63}.{lbl63}.{lbl63}.{}", "b".repeat(61))).is_ok());
    assert!(validate_hosts_hostname(&format!("{lbl63}.{lbl63}.{lbl63}.{}", "b".repeat(62))).is_err());
    for bad in [".a.local", "a.local..", "a-.local", "api_dev.local", "本地.test"] {
        assert!(validate_hosts_hostname(bad).is_err(), "expected err for {bad:?}");
    }

    assert_eq!(parse_hostnames_input("API.local  api.local\tweb.local").unwrap(), vec!["API.local", "web.local"]);
    for bad in ["", "   ", "a\nb", "a\rb", "a\0b", "a #c"] { assert!(parse_hostnames_input(bad).is_err()); }

    let ok_16: Vec<String> = (0..16).map(|i| format!("h{i}.local")).collect();
    let bad_17: Vec<String> = (0..17).map(|i| format!("h{i}.local")).collect();
    assert!(validate_custom_host_entry(&mk(vec![], None)).is_err());
    assert!(validate_custom_host_entry(&mk(bad_17, None)).is_err());
    assert_eq!(validate_custom_host_entry(&mk(ok_16, Some("  #  note  ".into()))).unwrap().comment.as_deref(), Some("note"));
    assert_eq!(validate_custom_host_entry(&mk(vec!["a.local".into()], Some("  ###  ".into()))).unwrap().comment, None);
    assert!(validate_custom_host_entry(&mk(vec!["a.local".into()], Some("c".repeat(120)))).is_ok());
    for bad_c in ["c".repeat(121), "a\nb".into(), "a\rb".into(), "a\tb".into(), "a\x07b".into()] {
        assert!(validate_custom_host_entry(&mk(vec!["a.local".into()], Some(bad_c))).is_err());
    }

    let sample = CustomHostEntry { ip: "10.0.0.5".into(), hostnames: vec!["dev.local".into()], comment: None };
    assert!(patch_etc_hosts_block("", &[]).unwrap().is_empty());
    assert!(patch_etc_hosts_block("", std::slice::from_ref(&sample)).unwrap().starts_with(HOSTS_BEGIN_MARKER));
    assert!(patch_etc_hosts_block("127.0.0.1 localhost", std::slice::from_ref(&sample)).unwrap().ends_with("# END NIRIDESK HOSTS\n127.0.0.1 localhost"));
    assert!(!patch_etc_hosts_block("127.0.0.1 localhost\n\n", std::slice::from_ref(&sample)).unwrap().contains("\n\n\n"));

    let crlf_base = "127.0.0.1\tlocalhost\r\n::1\tlocalhost\r\n";
    let crlf_patched = patch_etc_hosts_block(crlf_base, std::slice::from_ref(&sample)).unwrap();
    assert!(crlf_patched.starts_with(crlf_base));
    assert_eq!(patch_etc_hosts_block(&crlf_patched, &[]).unwrap(), crlf_base);
    let crlf_mid = "127.0.0.1\tlocalhost\r\n# BEGIN NIRIDESK HOSTS\r\n10.0.0.1 old.local\r\n# END NIRIDESK HOSTS\r\n192.168.1.9\tkeep.local\r\n";
    assert_eq!(parse_niridesk_hosts_block(crlf_mid).unwrap().len(), 1);
    let crlf_updated = patch_etc_hosts_block(crlf_mid, std::slice::from_ref(&sample)).unwrap();
    assert!(crlf_updated.starts_with("127.0.0.1\tlocalhost\r\n") && crlf_updated.ends_with("192.168.1.9\tkeep.local\r\n"));
    assert_eq!(patch_etc_hosts_block(crlf_mid, &[]).unwrap(), "127.0.0.1\tlocalhost\r\n192.168.1.9\tkeep.local\r\n");

    let no_eof_nl = "127.0.0.1 localhost\n# BEGIN NIRIDESK HOSTS\n10.0.0.1 a.local\n# END NIRIDESK HOSTS";
    assert_eq!(parse_niridesk_hosts_block(no_eof_nl).unwrap().len(), 1);
    assert_eq!(patch_etc_hosts_block(no_eof_nl, &[]).unwrap(), "127.0.0.1 localhost\n");

    let dup_begin = format!("{HOSTS_BEGIN_MARKER}\n{HOSTS_BEGIN_MARKER}\n{HOSTS_END_MARKER}\n");
    let end_first = format!("{HOSTS_END_MARKER}\n{HOSTS_BEGIN_MARKER}\n");
    let dup_end = format!("{HOSTS_BEGIN_MARKER}\n{HOSTS_END_MARKER}\n{HOSTS_END_MARKER}\n");
    let unclosed = format!("127.0.0.1 localhost\n{HOSTS_BEGIN_MARKER}\n10.0.0.1 orphan.local\n");
    for broken in [&dup_begin, &end_first, &dup_end, &unclosed] {
        assert!(parse_niridesk_hosts_block(broken).is_err() && patch_etc_hosts_block(broken, std::slice::from_ref(&sample)).is_err());
    }
    assert_eq!(count_external_hosts_entries(&unclosed), 2);

    let messy = format!("{HOSTS_BEGIN_MARKER}\n\n# comment\nnot-an-ip a.local\n127.0.0.1\n127.0.0.1 bad_host good.local #\n{HOSTS_END_MARKER}\n");
    assert!(parse_niridesk_hosts_block(&messy).is_err());
    assert!(patch_etc_hosts_block(&messy,&[]).is_err());
}
