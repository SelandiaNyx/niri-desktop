//! Isolated Unit Test Suite for `app_store_and_netsec` (`catalog_store`, `repo_upgrade`,
//! `firewall_ports`, and `account_greeter`).
//!
//! - **What this file owns**: Temporary RAII directory fixture (`TempDirGuard`) and deterministic
//!   unit/async guardrail tests exercising all parsers, Polkit argument builders, input validators,
//!   and non-privileged read-only probes.
//! - **Explicitly does NOT touch**: Production host state, `/etc`, `/var/lib/pacman`, or `pkexec`
//!   elevation prompts.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::system_ops::SystemOpsError;

use super::*;

pub(super) struct TempDirGuard(pub(super) PathBuf);

impl TempDirGuard {
    pub(super) fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = env::temp_dir().join(format!(
            "niridesk-appstore-netsec-{label}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn curated_app_store_catalog_and_local_pacman_dir_probe_work() {
    // Every category has non-empty pure labels and curated apps populate all 6 categories.
    for cat in CuratedAppCategory::ALL {
        assert!(!cat.label(true).is_empty());
        assert!(!cat.label(false).is_empty());
    }

    let installed = HashSet::from([
        "firefox".to_string(),
        "gpu-screen-recorder".to_string(),
        "libreoffice-fresh".to_string(),
    ]);
    let catalog = curated_app_store_catalog(&installed);
    assert!(
        catalog.len() >= 70,
        "curated store should offer rich mainstream Linux coverage, got {}",
        catalog.len()
    );
    let mut seen_pkgs = HashSet::new();
    for entry in &catalog {
        assert!(
            seen_pkgs.insert(entry.package_name.as_str()),
            "duplicate curated package: {}",
            entry.package_name
        );
        assert!(
            validate_arch_package_name(&entry.package_name).is_ok(),
            "invalid curated package name: {}",
            entry.package_name
        );
    }
    for cat in CuratedAppCategory::ALL {
        let count = catalog.iter().filter(|e| e.category == cat).count();
        assert!(
            count >= 10,
            "expected >=10 curated apps for category {cat:?}, got {count}"
        );
    }
    // Verify original software brand names & Yazi placed under Files & Office.
    let yazi = catalog.iter().find(|e| e.package_name == "yazi").unwrap();
    assert_eq!(yazi.category, CuratedAppCategory::FilesOffice);
    assert_eq!(yazi.title(true), "Yazi");
    assert_eq!(
        catalog.iter().find(|e| e.package_name == "gimp").unwrap().title(true),
        "GIMP"
    );
    assert_eq!(
        catalog.iter().find(|e| e.package_name == "chromium").unwrap().title(true),
        "Chromium"
    );
    assert_eq!(
        catalog.iter().find(|e| e.package_name == "dolphin").unwrap().category,
        CuratedAppCategory::FilesOffice
    );
    assert!(catalog.iter().find(|e| e.package_name == "firefox").unwrap().installed);
    assert!(
        catalog
            .iter()
            .find(|e| e.package_name == "gpu-screen-recorder")
            .unwrap()
            .installed
    );
    assert!(!catalog.iter().find(|e| e.package_name == "gimp").unwrap().installed);

    // Verify zero-spawn `/var/lib/pacman/local` directory scanner parses hyphenated names cleanly.
    let tmp = TempDirGuard::new("pacman-local");
    fs::create_dir_all(tmp.0.join("firefox-162.0.1-2")).unwrap();
    fs::create_dir_all(tmp.0.join("gpu-screen-recorder-r1329.ab12-1")).unwrap();
    fs::create_dir_all(tmp.0.join("libreoffice-fresh-26.2.1-1")).unwrap();
    fs::write(tmp.0.join("ALPM_DB_VERSION"), "9\n").unwrap();

    let probed = probe_curated_app_store_in(&tmp.0);
    assert!(probed.iter().find(|e| e.package_name == "firefox").unwrap().installed);
    assert!(
        probed
            .iter()
            .find(|e| e.package_name == "gpu-screen-recorder")
            .unwrap()
            .installed
    );
    assert!(
        probed
            .iter()
            .find(|e| e.package_name == "libreoffice-fresh")
            .unwrap()
            .installed
    );
    assert!(!probed.iter().find(|e| e.package_name == "steam").unwrap().installed);
}

#[test]
fn parse_pacman_ss_output_handles_pacman_paru_and_yay_formats() {
    let sample = "\
\x1b[1;35mextra/\x1b[0m\x1b[1mniri\x1b[0m \x1b[32m26.04-1\x1b[0m [6.37 MiB 24.87 MiB] [installed]
    A scrollable-tiling Wayland compositor
extra/firefox 162.0.1-2
    Fast, Private & Safe Web Browser
extra/oniri 1.3.11-1 (wayland-tools) [installed: 1.3.10-1]
    Automatically maximizes the only window
aur/ashell 0.12.1-1 [+21 ~1.45]
    A ready to go Wayland status bar
aur/zen-browser-bin 1.12b-1 [+300 ~4.10] [Installed]
    Performance oriented Firefox fork
";
    let parsed = parse_pacman_ss_output(sample);
    assert_eq!(parsed.len(), 5);

    assert_eq!(parsed[0].repo, "extra");
    assert_eq!(parsed[0].name, "niri");
    assert_eq!(parsed[0].version, "26.04-1");
    assert!(parsed[0].installed);
    assert!(!parsed[0].is_aur);
    assert_eq!(parsed[0].description, "A scrollable-tiling Wayland compositor");

    assert_eq!(parsed[1].name, "firefox");
    assert!(!parsed[1].installed);
    assert!(!parsed[1].is_aur);

    assert_eq!(parsed[2].name, "oniri");
    assert!(parsed[2].installed);

    assert_eq!(parsed[3].repo, "aur");
    assert_eq!(parsed[3].name, "ashell");
    assert!(parsed[3].is_aur);
    assert!(!parsed[3].installed);

    assert_eq!(parsed[4].repo, "aur");
    assert_eq!(parsed[4].name, "zen-browser-bin");
    assert!(parsed[4].is_aur);
    assert!(parsed[4].installed);
}

#[test]
fn package_validation_protected_core_and_polkit_arg_builders_enforce_guards() {
    assert!(validate_arch_package_name("firefox").is_ok());
    assert!(validate_arch_package_name("gtk4").is_ok());
    assert!(validate_arch_package_name("ttf-noto-cjk+extra_1.0@test").is_ok());

    for bad in ["", "-Syu", "--noconfirm", "Firefox", "foo;rm", "foo/bar", "a b"] {
        assert!(
            validate_arch_package_name(bad).is_err(),
            "expected invalid package name rejection for {bad:?}"
        );
    }
    assert!(validate_arch_package_name(&"a".repeat(129)).is_err());

    for bad_q in ["", "   ", "-Ss", "--help", "foo -x", "foo\nbar", "bad\0"] {
        assert!(
            validate_arch_search_query(bad_q).is_err(),
            "expected search query rejection for {bad_q:?}"
        );
    }
    assert_eq!(
        validate_arch_search_query("screen recorder").unwrap(),
        vec!["screen", "recorder"]
    );

    for core in [
        "base",
        "linux",
        "linux-lts",
        "linux-zen",
        "glibc",
        "systemd",
        "systemd-libs",
        "pacman",
        "bash",
        "coreutils",
        "filesystem",
        "niri",
        "gtk4",
        "libadwaita",
        "polkit",
        "sudo",
        "grub",
        "networkmanager",
    ] {
        assert!(is_protected_core_package(core), "{core} must be protected");
    }
    assert!(!is_protected_core_package("firefox"));
    assert!(!is_protected_core_package("gimp"));

    let install_args =
        build_polkit_install_packages_args(&["firefox".into(), "gimp".into(), "firefox".into()])
            .unwrap();
    assert_eq!(
        install_args,
        vec!["pacman", "-S", "--needed", "--noconfirm", "--", "firefox", "gimp"]
    );
    assert!(!install_args.iter().any(|a| a == "-Sy"));

    assert!(build_polkit_uninstall_packages_args(&["linux-zen".into()]).is_err());
    assert!(build_polkit_uninstall_packages_args(&["niri".into()]).is_err());
    let rm_args = build_polkit_uninstall_packages_args(&["gimp".into()]).unwrap();
    assert_eq!(rm_args, vec!["pacman", "-R", "--noconfirm", "--", "gimp"]);
    assert!(!rm_args.iter().any(|a| a.contains("-Rns")));

    assert_eq!(
        build_polkit_snapper_pre_upgrade_args(),
        vec![
            "snapper",
            "-c",
            "root",
            "create",
            "--print-number",
            "--description",
            "NiriDesk Studio Pre-Upgrade"
        ]
    );
    assert_eq!(
        build_polkit_system_upgrade_args(),
        vec!["pacman", "-Syu", "--noconfirm"]
    );
}

#[test]
fn parse_ss_tulpn_output_handles_ipv4_ipv6_wildcard_and_process_metadata() {
    let sample = "\
Netid State  Recv-Q Send-Q Local Address:Port Peer Address:Port Process
tcp   LISTEN 0      128    [::]:22            [::]:*            users:((\"sshd\",pid=123,fd=4))
tcp   LISTEN 0      512    127.0.0.1:39277    0.0.0.0:*         users:((\"Web Content\",pid=999,fd=3))
tcp   LISTEN 0      128    [::1]:631          [::]:*            users:((\"cupsd\",pid=456,fd=7))
udp   UNCONN 0      0      *:27036            *:*               users:((\"steam\",pid=370220,fd=130))
udp   UNCONN 0      0      0.0.0.0%waydroid0:67 0.0.0.0:*
tcp   LISTEN 0      128    :::8080            :::*
";
    let ports = parse_ss_tulpn_output(sample);
    assert_eq!(ports.len(), 6);

    assert_eq!(ports[0].proto, "tcp");
    assert_eq!(ports[0].local_addr, "[::]");
    assert_eq!(ports[0].port, 22);
    assert_eq!(ports[0].process_name, "sshd");
    assert_eq!(ports[0].pid, Some(123));
    assert!(ports[0].is_public_bind);

    assert_eq!(ports[1].local_addr, "127.0.0.1");
    assert_eq!(ports[1].port, 39277);
    assert_eq!(ports[1].process_name, "Web Content");
    assert_eq!(ports[1].pid, Some(999));
    assert!(!ports[1].is_public_bind);

    assert_eq!(ports[2].local_addr, "[::1]");
    assert_eq!(ports[2].port, 631);
    assert!(!ports[2].is_public_bind);

    assert_eq!(ports[3].proto, "udp");
    assert_eq!(ports[3].local_addr, "*");
    assert_eq!(ports[3].port, 27036);
    assert!(ports[3].is_public_bind);

    assert_eq!(ports[4].port, 67);
    assert_eq!(ports[4].process_name, "");
    assert_eq!(ports[4].pid, None);
    assert!(ports[4].is_public_bind);

    assert_eq!(ports[5].local_addr, "::");
    assert_eq!(ports[5].port, 8080);
    assert!(ports[5].is_public_bind);
}

#[test]
fn firewall_parsers_and_polkit_rule_builders_work_for_ufw_and_firewalld() {
    let inactive = parse_ufw_status_numbered("Status: inactive\n");
    assert_eq!(inactive.backend, FirewallBackendKind::Ufw);
    assert!(!inactive.active);
    assert!(inactive.rules.is_empty());

    let ufw_raw = "\
Status: active

     To                         Action      From
     --                         ------      ----
[ 1] 22/tcp                     ALLOW IN    Anywhere
[ 2] 5353/udp                   DENY IN     192.168.1.0/24             # block mDNS
[ 3] 22/tcp (v6)                ALLOW IN    Anywhere (v6)
[ 4] 8080/tcp                   LIMIT IN    10.0.0.0/8
";
    let snap = parse_ufw_status_numbered(ufw_raw);
    assert_eq!(snap.backend, FirewallBackendKind::Ufw);
    assert!(snap.active);
    assert_eq!(snap.rules.len(), 4);
    assert_eq!(snap.rules[0].rule_num, Some(1));
    assert_eq!(snap.rules[0].target, "22/tcp");
    assert_eq!(snap.rules[0].action, "ALLOW IN");
    assert_eq!(snap.rules[0].from, "Anywhere");
    assert_eq!(snap.rules[1].from, "192.168.1.0/24");
    assert_eq!(snap.rules[2].target, "22/tcp (v6)");
    assert_eq!(snap.rules[3].action, "LIMIT IN");

    let v4_rules = "\
### tuple ### allow udp 67 0.0.0.0/0 any 0.0.0.0/0 in_waydroid0 comment=abc
### tuple ### route:allow any any 0.0.0.0/0 any 0.0.0.0/0 in_docker0
";
    let v6_rules = "\
### tuple ### allow tcp 22 ::/0 any ::/0 in
";
    let tuple_snap = parse_ufw_user_rules(v4_rules, v6_rules, true);
    assert!(tuple_snap.active);
    assert_eq!(tuple_snap.rules.len(), 3);
    assert_eq!(tuple_snap.rules[0].rule_num, Some(1));
    assert_eq!(tuple_snap.rules[0].target, "67/udp on waydroid0");
    assert_eq!(tuple_snap.rules[1].action, "ALLOW FWD");
    assert_eq!(tuple_snap.rules[2].rule_num, Some(3));
    assert_eq!(tuple_snap.rules[2].target, "22/tcp (v6)");

    let fwd_rules = parse_firewalld_list_ports("22/tcp 443/tcp 5353/udp\n8000-8010/tcp");
    assert_eq!(fwd_rules.len(), 4);
    assert_eq!(fwd_rules[0].target, "22/tcp");
    assert_eq!(fwd_rules[0].action, "ALLOW");
    assert_eq!(fwd_rules[2].target, "5353/udp");
    assert_eq!(fwd_rules[3].target, "8000-8010/tcp");

    assert!(build_apply_firewall_port_rule_args(FirewallBackendKind::Ufw, 0, "tcp", true).is_err());
    assert!(
        build_apply_firewall_port_rule_args(FirewallBackendKind::Ufw, 22, "icmp", true).is_err()
    );
    assert!(
        build_apply_firewall_port_rule_args(FirewallBackendKind::None, 22, "tcp", true).is_err()
    );
    assert_eq!(
        build_apply_firewall_port_rule_args(FirewallBackendKind::Ufw, 443, "tcp", true)
            .unwrap(),
        vec!["ufw", "allow", "443/tcp"]
    );
    assert_eq!(
        build_apply_firewall_port_rule_args(FirewallBackendKind::Ufw, 22, "tcp", false)
            .unwrap(),
        vec!["ufw", "deny", "22/tcp"]
    );
    let fwd_add =
        build_apply_firewall_port_rule_args(FirewallBackendKind::Firewalld, 8080, "udp", true)
            .unwrap();
    assert!(fwd_add.contains(&"--add-port=8080/udp".to_string()));
    let fwd_rm =
        build_apply_firewall_port_rule_args(FirewallBackendKind::Firewalld, 8080, "udp", false)
            .unwrap();
    assert!(fwd_rm.contains(&"--remove-port=8080/udp".to_string()));

    assert!(build_delete_ufw_rule_args(0).is_err());
    // Mutable row numbers cannot identify a rule across a Polkit confirmation.
    assert!(build_delete_ufw_rule_args(3).is_err());
    assert!(build_delete_firewalld_port_rule_args("0/tcp").is_err());
    assert!(build_delete_firewalld_port_rule_args("80/icmp").is_err());
    assert!(build_delete_firewalld_port_rule_args("service:bad;id").is_err());
    assert!(build_delete_firewalld_port_rule_args("service:-ssh").is_err());
    let rm_port = build_delete_firewalld_port_rule_args("8080/tcp").unwrap();
    assert_eq!(rm_port.last().map(String::as_str), Some("--remove-port=8080/tcp"));
    let rm_svc = build_delete_firewalld_port_rule_args("service:ssh").unwrap();
    assert_eq!(rm_svc.last().map(String::as_str), Some("ssh"));
}

#[test]
fn user_account_shells_passwd_and_greeter_wallpaper_validation_work() {
    let shells_raw = "\
# Pathnames of valid login shells.

/bin/sh
/bin/bash
/usr/bin/fish
/bin/bash
invalid-relative
/usr/bin/bad shell
";
    let shells = parse_etc_shells(shells_raw);
    assert_eq!(shells, vec!["/bin/sh", "/bin/bash", "/usr/bin/fish"]);

    let passwd_raw = "\
root:x:0:0::/root:/usr/bin/bash
sample-user:x:1000:1000:Sample User,Room 42:/home/sample-user:/usr/bin/fish
";
    let parsed_pw = parse_etc_passwd_for_uid(passwd_raw, 1000).unwrap();
    assert_eq!(parsed_pw.0, "sample-user");
    assert_eq!(parsed_pw.1, "Sample User");
    assert_eq!(parsed_pw.2, "/usr/bin/fish");
    assert!(parse_etc_passwd_for_uid(passwd_raw, 9999).is_none());
    // SAFETY: `getuid()` is thread-safe and infallible.
    let groups = super::account_greeter::probe_user_groups_libc(unsafe { libc::getuid() });
    assert!(!groups.is_empty(), "libc getgrouplist must return current user's groups");

    assert!(validate_posix_username("sample-user").is_ok());
    assert!(validate_posix_username("-evil").is_err());
    assert!(validate_posix_username("bad user").is_err());
    assert!(validate_posix_username("..").is_err());

    // Reject shell not in /etc/shells or invalid syntax without invoking pkexec.
    assert!(
        build_chsh_args_with_shells("sample-user", "/usr/bin/zsh", &shells, false).is_err()
    );
    assert_eq!(
        build_chsh_args_with_shells("sample-user", "/usr/bin/fish", &shells, false).unwrap(),
        vec!["chsh", "-s", "/usr/bin/fish", "sample-user"]
    );

    let tmp = TempDirGuard::new("greeter-wp");
    let bad_ext = tmp.0.join("script.sh");
    fs::write(&bad_ext, b"#!/bin/sh\necho hi\n").unwrap();
    assert!(validate_greeter_wallpaper_source(&bad_ext).is_err());

    let empty_png = tmp.0.join("empty.png");
    fs::write(&empty_png, b"").unwrap();
    assert!(validate_greeter_wallpaper_source(&empty_png).is_err());

    let spoofed_png = tmp.0.join("spoofed.png");
    fs::write(&spoofed_png, b"#!/bin/sh\necho not-a-png\n").unwrap();
    assert!(validate_greeter_wallpaper_source(&spoofed_png).is_err());

    assert!(validate_greeter_wallpaper_source(&tmp.0).is_err());

    let good_webp = tmp.0.join("backdrop.WEBP");
    fs::write(&good_webp, b"RIFF\x00\x00\x00\x00WEBP").unwrap();
    let link_webp = tmp.0.join("link.webp");
    std::os::unix::fs::symlink(&good_webp, &link_webp).unwrap();
    assert!(matches!(
        validate_greeter_wallpaper_source(&link_webp),
        Err(SystemOpsError::PermissionDenied(_))
    ));
    let validated = validate_greeter_wallpaper_source(&good_webp).unwrap();
    assert_eq!(
        build_greeter_wallpaper_install_args(&validated),
        vec![
            "install",
            "-Dm0644",
            validated.to_string_lossy().as_ref(),
            GREETER_BG_TARGET_PATH
        ]
    );
}

#[test]
fn probes_listening_ports_from_mock_proc_without_ss() {
    let tmp = TempDirGuard::new("niridesk-proc-ports");
    fs::create_dir_all(tmp.0.join("net")).unwrap();
    fs::create_dir_all(tmp.0.join("4242/fd")).unwrap();
    fs::write(tmp.0.join("4242/comm"), "demo-srv\n").unwrap();
    let _ = std::os::unix::fs::symlink("socket:[99991]", tmp.0.join("4242/fd/3"));
    fs::write(
        tmp.0.join("net/tcp"),
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
         0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 99991 1 0 100 0\n\
         1: 00000000:0050 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 12345 1 0 100 0\n",
    )
    .unwrap();
    fs::write(
        tmp.0.join("net/udp"),
        "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
         0: 00000000:14E9 00000000:0000 07 00000000:00000000 00:00000000 00000000   100        0 55555 2 0 0\n",
    )
    .unwrap();

    let ports = super::firewall_ports::probe_listening_ports_in(&tmp.0);
    assert_eq!(ports.len(), 3);
    assert_eq!(ports[0].port, 80);
    assert_eq!(ports[0].proto, "tcp");
    assert!(ports[0].is_public_bind);
    assert_eq!(ports[1].port, 5353);
    assert_eq!(ports[1].proto, "udp");
    assert_eq!(ports[2].port, 8080);
    assert_eq!(ports[2].pid, Some(4242));
    assert_eq!(ports[2].process_name, "demo-srv");
    assert!(!ports[2].is_public_bind);
}

#[tokio::test]
async fn async_api_guards_reject_unsafe_inputs_without_invoking_polkit() {
    assert!(matches!(
        search_arch_packages("--noconfirm", false, 10).await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        search_arch_packages("bad\x07query", true, 10).await,
        Err(SystemOpsError::Validation(_))
    ));
    assert_eq!(search_arch_packages("firefox", false, 0).await.unwrap(), Vec::new());

    assert!(matches!(
        install_official_packages_via_polkit(&[]).await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        uninstall_packages_via_polkit(&["systemd".to_string()]).await,
        Err(SystemOpsError::PermissionDenied(_))
    ));
    assert!(matches!(
        apply_firewall_port_rule_via_polkit(0, "tcp", true).await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        apply_firewall_port_rule_via_polkit(22, "sctp", true).await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        delete_ufw_rule_via_polkit(0).await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        set_user_login_shell_via_polkit("-evil", "/bin/bash").await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        set_user_login_shell_via_polkit("nobody", "/tmp/nonexistent-evil-shell").await,
        Err(SystemOpsError::Validation(_))
    ));
    assert!(matches!(
        sync_wallpaper_to_greeter_via_polkit(Path::new("/tmp/not-an-image.txt")).await,
        Err(SystemOpsError::Validation(_))
    ));

    // Read-only probes run cleanly without modifying live system or invoking pkexec.
    let store = probe_curated_app_store();
    assert!(store.len() >= 28);
    let acct = probe_user_account_info().await;
    assert!(!acct.username.is_empty());
}
