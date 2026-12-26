//! Focused unit tests for `firewall_ports` bounded UFW reads, Bidi/control stripping, and
//! IPv4-mapped IPv6 bind classification.
//!
//! - **What this file owns**: Isolated temp-dir tests without spawning `pkexec` or touching `/etc`.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use super::listening::{is_public_bind_addr, parse_ss_tulpn_output};
use super::probe_and_polkit::{
    MAX_UFW_RULES_BYTES, build_delete_firewalld_port_rule_args, read_ufw_rules_files_bounded,
};
use super::rules_parse::{
    FirewallBackendKind, MAX_FIREWALL_RULES, parse_firewalld_list_ports, parse_ufw_status_numbered,
    parse_ufw_user_rules,
};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = crate::fs_safe::private_runtime_or_temp_dir("fw-ports-test")
            .unwrap_or_else(|_| std::env::temp_dir())
            .join(format!("{prefix}-{}-{nanos}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn read_ufw_rules_files_bounded_parses_valid_and_skips_oversized_files() {
    let tmp = TempDir::new("ufw-bounded");
    let conf = tmp.0.join("ufw.conf");
    let v4 = tmp.0.join("user.rules");
    let v6 = tmp.0.join("user6.rules");

    fs::write(&conf, "ENABLED=yes\n").unwrap();
    fs::write(
        &v4,
        "### tuple ### allow tcp 22 0.0.0.0/0 any 0.0.0.0/0 in\n",
    )
    .unwrap();
    let mut oversized = String::from("### tuple ### allow tcp 443 ::/0 any ::/0 in\n");
    oversized.push_str(&"#".repeat(MAX_UFW_RULES_BYTES + 128));
    fs::write(&v6, oversized).unwrap();

    let snap = read_ufw_rules_files_bounded(&conf, &v4, &v6, true);
    assert_eq!(snap.backend, FirewallBackendKind::Ufw);
    assert!(snap.active);
    assert_eq!(snap.rules.len(), 1);
    assert_eq!(snap.rules[0].target, "22/tcp");
    assert_eq!(snap.rules[0].action, "ALLOW IN");
}

#[test]
fn listening_port_parser_strips_control_and_bidi_chars_and_classifies_v4_mapped_v6() {
    assert!(!is_public_bind_addr("[::ffff:127.0.0.1]"));
    assert!(!is_public_bind_addr("::ffff:127.0.0.1"));
    assert!(is_public_bind_addr("[::ffff:10.0.0.5]"));
    assert!(is_public_bind_addr("0.0.0.0"));
    assert!(!is_public_bind_addr("127.0.0.1"));

    let sample = concat!(
        "tcp LISTEN 0 128 [::ffff:127.0.0.1]:8080 [::]:* users:((\"ssh\u{202E}d\x1b\",pid=42,fd=3))\n",
        "tcp LISTEN 0 128 [::ffff:10.0.0.5]:443 [::]:* users:((\"nginx-worker\",pid=99,fd=5))\n",
    );
    let ports = parse_ss_tulpn_output(sample);
    assert_eq!(ports.len(), 2);
    assert_eq!(ports[0].process_name, "sshd");
    assert!(!ports[0].is_public_bind);
    assert_eq!(ports[0].pid, Some(42));
    assert_eq!(ports[1].process_name, "nginx-worker");
    assert!(ports[1].is_public_bind);
    assert_eq!(ports[1].pid, Some(99));

    // Port 0 is skipped by `parse_ss_tulpn_output` to match `/proc/net` probing.
    assert!(parse_ss_tulpn_output("tcp LISTEN 0 128 0.0.0.0:0 0.0.0.0:*\n").is_empty());
}

#[test]
fn firewall_parsers_and_delete_builders_enforce_port_bounds_caps_and_bidi_sanitization() {
    let parsed_fwd = parse_firewalld_list_ports(
        "22/tcp 0/tcp 65536/tcp 8000-7000/tcp 80-90-100/tcp +443/tcp 22\u{202E}/tcp abc/xyz 53/udp 5000/sctp 1000-1005/tcp",
    );
    let targets: Vec<&str> = parsed_fwd.iter().map(|r| r.target.as_str()).collect();
    assert_eq!(targets, vec!["22/tcp", "53/udp", "5000/sctp", "1000-1005/tcp"]);

    let flood_fwd = (1..=(MAX_FIREWALL_RULES + 25))
        .map(|p| format!("{p}/tcp"))
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(parse_firewalld_list_ports(&flood_fwd).len(), MAX_FIREWALL_RULES);

    // Reject rule number 0 and strip Bidi/control chars from UFW display fields.
    let ufw = "\
Status: active
[ 0] 22/tcp ALLOW IN Anywhere
[ 1] 80\u{202E}/tcp\x1b[31m ALLOW IN 10.0.0.1\u{2066}
";
    let ufw_snap = parse_ufw_status_numbered(ufw);
    assert_eq!(ufw_snap.rules.len(), 1);
    assert_eq!(ufw_snap.rules[0].rule_num, Some(1));
    assert_eq!(ufw_snap.rules[0].target, "80/tcp");
    assert_eq!(ufw_snap.rules[0].from, "10.0.0.1");

    let v4_dirty = "### tuple ### allow tcp 443 0.0.0.0/0 any 0.0.0.0/0 in_eth\u{202E}0\n";
    let tuple_snap = parse_ufw_user_rules(v4_dirty, "", true);
    assert_eq!(tuple_snap.rules.len(), 1);
    assert_eq!(tuple_snap.rules[0].target, "443/tcp on eth0");

    // Reject signed ports (`+22/tcp`), multi-dash ranges, and leading-dot service names.
    assert!(build_delete_firewalld_port_rule_args("+22/tcp").is_err());
    assert!(build_delete_firewalld_port_rule_args("+80-+90/tcp").is_err());
    assert!(build_delete_firewalld_port_rule_args("80-90-100/tcp").is_err());
    assert!(build_delete_firewalld_port_rule_args("service:.hidden").is_err());
}
