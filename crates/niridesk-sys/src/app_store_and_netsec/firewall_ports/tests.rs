//! Focused unit tests for `firewall_ports` bounded UFW reads, Bidi/control stripping, and
//! IPv4-mapped IPv6 bind classification.
//!
//! - **What this file owns**: Isolated temp-dir tests without spawning `pkexec` or touching `/etc`.

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use super::listening::{is_public_bind_addr, parse_ss_tulpn_output};
use super::probe_and_polkit::{MAX_UFW_RULES_BYTES, read_ufw_rules_files_bounded};
use super::rules_parse::FirewallBackendKind;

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
}
