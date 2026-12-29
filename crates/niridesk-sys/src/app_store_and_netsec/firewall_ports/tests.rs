//! Unit tests for `firewall_ports`: bind classification, `ss -H -tulpn` parsing, isolated mock
//! `/proc` listening socket probing, bounded UFW file reads, `ufw`/`firewalld` rule parsers, and
//! Polkit argument builder validation (port/protocol/service/injection/overflow boundaries).
//!
//! - **What this file owns**: Deterministic offline pure-Rust tests using RAII temp dirs; never
//!   spawns `pkexec`, touches `/etc`, mutates process env (`env::set_var`), or hardcodes host paths.
//! - **Explicitly does NOT own**: Live host `firewalld`/`ufw` integration or Polkit auth dialogs.
//! - **Safety & fault-isolation boundaries**: Verifies all untrusted input caps, Bidi/control/ANSI
//!   sanitization, and exact native command arguments so malformed inputs never execute or panic.

mod wire;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::listening::{is_public_bind_addr, parse_ss_tulpn_output, probe_listening_ports_in};
use super::probe_and_polkit::{
    build_apply_firewall_port_rule_args, build_delete_firewalld_port_rule_args,
    build_delete_ufw_rule_args,
};
use super::rules_parse::{
    FirewallBackendKind, MAX_FIREWALL_RULES, parse_firewalld_list_ports, parse_ufw_status_numbered,
    parse_ufw_user_rules,
};
use super::ufw::MAX_UFW_RULES_BYTES;
use crate::text_sanitize::is_bidi_or_invisible_format;

type BindCase = (&'static str, bool);
type ApplyArgCase = (FirewallBackendKind, u16, &'static str, bool);
type DeleteExpect<'a> = (&'a str, Option<&'a str>);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const NON_CONTROL_UNICODE_WHITESPACE: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = crate::fs_safe::private_runtime_or_temp_dir("fw-ports-test")
            .unwrap_or_else(|_| std::env::temp_dir())
            .join(format!("{prefix}-{}-{nanos}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write_bytes(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn has_control_or_bidi(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_control() || is_bidi_or_invisible_format(c))
}

fn dirty_token(prefix: &str, suffix: &str) -> String {
    let mut s = String::from(prefix);
    for ch in ALL_17_BIDI_CHARS {
        s.push(ch);
    }
    // Omit `\r`/`\n` so line-oriented parsers keep the full token on one record.
    for code in (0x00_u32..=0x1F).chain(0x7F..=0x9F) {
        if matches!(code, 0x0A | 0x0D) {
            continue;
        }
        if let Some(c) = char::from_u32(code) {
            s.push(c);
        }
    }
    s.push_str("\x1b[31m\x1b]0;title\x07");
    for ws in NON_CONTROL_UNICODE_WHITESPACE {
        s.push(ws);
    }
    s.push_str(suffix);
    s
}

#[test]
fn compile_time_invariants_and_constants() {
    const {
        assert!(MAX_FIREWALL_RULES > 0);
        assert!(MAX_FIREWALL_RULES <= 10_000);
        assert!(MAX_UFW_RULES_BYTES >= 4 * 1024);
        assert!(ALL_17_BIDI_CHARS.len() == 17);
        assert!(NON_CONTROL_UNICODE_WHITESPACE.len() == 18);
    }
    assert!(
        ALL_17_BIDI_CHARS
            .iter()
            .all(|&c| is_bidi_or_invisible_format(c))
    );
}

#[test]
fn is_public_bind_addr_classifies_ipv4_ipv6_mapped_scoped_and_wildcards() {
    let cases: [BindCase; 19] = [
        ("", true),
        ("*", true),
        ("0.0.0.0", true),
        ("::", true),
        ("0.0.0.0%waydroid0", true),
        ("[::%eth0]", true),
        ("127.0.0.1", false),
        ("127.255.255.254", false),
        ("10.0.0.5", true),
        ("192.168.1.10", true),
        ("::1", false),
        ("[::1]", false),
        ("[::1%lo]", false),
        ("[::ffff:127.0.0.1]", false),
        ("::ffff:127.0.0.5", false),
        ("[::ffff:127.0.0.1%lo]", false),
        ("[::ffff:10.0.0.5]", true),
        ("localhost", false),
        ("LocalHost%lo", false),
    ];
    for (addr, expected) in cases {
        assert_eq!(is_public_bind_addr(addr), expected, "addr={addr:?}");
    }
    assert!(is_public_bind_addr("fe80::1%eth0"));
    assert!(is_public_bind_addr("[2001:db8::1]"));
    assert!(is_public_bind_addr("::ffff:0.0.0.0"));
    assert!(is_public_bind_addr("service.internal"));
}

#[test]
fn listening_port_parser_handles_formats_sanitization_and_caps() {
    let dirty_name = dirty_token("ssh", "d");
    let sample = format!(
        "Netid State Recv-Q Send-Q Local Address:Port Peer Address:Port Process\n\
         \n\
         sctp LISTEN 0 128 0.0.0.0:132 0.0.0.0:*\n\
         tcp LISTEN\n\
         tcp LISTEN 0 128 0.0.0.0 0.0.0.0:*\n\
         tcp LISTEN 0 128 0.0.0.0:0 0.0.0.0:*\n\
         tcp LISTEN 0 128 0.0.0.0:65536 0.0.0.0:*\n\
         tcp LISTEN 0 128 0.0.0.0:+80 0.0.0.0:*\n\
         tcp LISTEN 0 128 0.0.0.0:-80 0.0.0.0:*\n\
         tcp LISTEN 0 128 0.0.0.0: 0.0.0.0:*\n\
         tcp LISTEN 0 128 0.0.0.0:80\u{202E} 0.0.0.0:*\n\
         TCP LISTEN 0 128 [::ffff:127.0.0.1]:8080 [::]:* users:((\"{dirty_name}\",pid=42,fd=3))\n\
         UDP UNCONN 0 0 0.0.0.0%waydroid0:67 0.0.0.0:* users:((\"dnsmasq\",pid=77,fd=4))\n\
         tcp LISTEN 0 128 [::]:22 [::]:* users:((\"unterminated,pid=88,fd=2))\n\
         tcp LISTEN 0 128 :::8081 [::]:* users:((\"app\",pid=abc,fd=2))\n\
         tcp LISTEN 0 128 127.0.0.1:9100 0.0.0.0:* users:((\"foo-pid=999\",pid=123,fd=4))\n\
         tcp LISTEN 0 128 127.0.0.1:9101 0.0.0.0:* users:((\"foo-pid=999\",fd=4))\n\
         tcp LISTEN 0 128 127.0.0.1:9102 0.0.0.0:* users:((\"foo-pid=999\",pid=abc,fd=4))\n\
         tcp LISTEN 0 128 *:65535 *:*\n"
    );
    let ports = parse_ss_tulpn_output(&sample);
    assert_eq!(ports.len(), 8);

    assert_eq!(ports[0].proto, "tcp");
    assert_eq!(ports[0].port, 8080);
    assert!(!ports[0].is_public_bind);
    assert_eq!(ports[0].pid, Some(42));
    assert!(!has_control_or_bidi(&ports[0].process_name));
    assert!(ports[0].process_name.starts_with("ssh"));
    assert!(ports[0].process_name.ends_with('d'));

    assert_eq!(ports[1].proto, "udp");
    assert_eq!(ports[1].local_addr, "0.0.0.0%waydroid0");
    assert_eq!(ports[1].port, 67);
    assert!(ports[1].is_public_bind);
    assert_eq!(ports[1].process_name, "dnsmasq");
    assert_eq!(ports[1].pid, Some(77));

    assert_eq!(ports[2].local_addr, "[::]");
    assert_eq!(ports[2].port, 22);
    assert_eq!(ports[2].process_name, "");
    assert_eq!(ports[2].pid, Some(88));

    assert_eq!(ports[3].local_addr, "::");
    assert_eq!(ports[3].port, 8081);
    assert_eq!(ports[3].process_name, "app");
    assert_eq!(ports[3].pid, None);

    assert_eq!(ports[4].port, 9100);
    assert_eq!(ports[4].process_name, "foo-pid=999");
    assert_eq!(ports[4].pid, Some(123));

    assert_eq!(ports[5].port, 9101);
    assert_eq!(ports[5].process_name, "foo-pid=999");
    assert_eq!(ports[5].pid, None);

    assert_eq!(ports[6].port, 9102);
    assert_eq!(ports[6].process_name, "foo-pid=999");
    assert_eq!(ports[6].pid, None);

    assert_eq!(ports[7].local_addr, "*");
    assert_eq!(ports[7].port, 65_535);
    assert!(ports[7].is_public_bind);

    // Long process name is bounded to 128 scalar chars.
    let long_name = "w".repeat(220);
    let long_row =
        format!("tcp LISTEN 0 128 127.0.0.1:9000 0.0.0.0:* users:((\"{long_name}\",pid=9))\n");
    let long_parsed = parse_ss_tulpn_output(&long_row);
    assert_eq!(long_parsed.len(), 1);
    assert_eq!(long_parsed[0].process_name.chars().count(), 128);

    // Row flood is capped at `MAX_LISTENING_PORTS` (4096).
    let mut flood = String::new();
    for i in 1..=4_140_u16 {
        flood.push_str(&format!("tcp LISTEN 0 128 127.0.0.1:{i} 0.0.0.0:*\n"));
    }
    assert_eq!(parse_ss_tulpn_output(&flood).len(), 4_096);
}

#[test]
fn probe_listening_ports_in_reads_mock_proc_with_raii_tempdir() {
    let tmp = TempDir::new("mock-proc");
    assert!(probe_listening_ports_in(&tmp.0.join("missing")).is_empty());

    // TCP: LISTEN (0A) on 127.0.0.1:8080 (inode 1001), duplicate row (inode 1002),
    // ESTABLISHED (01) ignored, and port 0 ignored.
    let tcp = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1001 1 0 100 0 0 10 0
   1: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 1002 1 0 100 0 0 10 0
   2: 0100007F:1F91 0100007F:C000 01 00000000:00000000 00:00000000 00000000  1000        0 1003 1 0 100 0 0 10 0
   3: 00000000:0000 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 1004 1 0 100 0 0 10 0
";
    // TCP6: IPv4-mapped loopback ::ffff:127.0.0.1:443 (unowned).
    let tcp6 = "\
  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0000000000000000FFFF00000100007F:01BB 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 1005 1 0 100 0 0 10 0
";
    // UDP: state 07 (Bound) on 0.0.0.0:53 (inode 2002).
    let udp = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode ref pointer drops
   0: 00000000:0035 00000000:0000 07 00000000:00000000 00:00000000 00000000     0        0 2002 2 0 0
";
    tmp.write_bytes("net/tcp", tcp.as_bytes());
    tmp.write_bytes("net/tcp6", tcp6.as_bytes());
    tmp.write_bytes("net/udp", udp.as_bytes());

    let p42_fd = tmp.0.join("42/fd");
    let p100_fd = tmp.0.join("100/fd");
    fs::create_dir_all(&p42_fd).unwrap();
    fs::create_dir_all(&p100_fd).unwrap();
    fs::create_dir_all(tmp.0.join("not-a-pid/fd")).unwrap();

    tmp.write_bytes(
        "42/comm",
        "my\u{202E}\x1b[31m\t\r\n\u{000B}\u{000C}\u{0085}web\n".as_bytes(),
    );
    tmp.write_bytes("100/comm", b"unbound\n");
    symlink("socket:[1001]", p42_fd.join("3")).unwrap();
    symlink("socket:[1002]", p42_fd.join("4")).unwrap();
    symlink("pipe:[9999]", p42_fd.join("5")).unwrap();
    symlink("socket:[abc]", p42_fd.join("6")).unwrap();
    symlink("socket:[1009", p42_fd.join("7")).unwrap();
    symlink("socket:[2002]", p100_fd.join("3")).unwrap();

    let ports = probe_listening_ports_in(&tmp.0);
    assert_eq!(ports.len(), 3);

    // Sorted by (port, proto, local_addr): 53, 443, 8080.
    assert_eq!(ports[0].proto, "udp");
    assert_eq!(ports[0].port, 53);
    assert!(ports[0].is_public_bind);
    assert_eq!(ports[0].pid, Some(100));
    assert_eq!(ports[0].process_name, "unbound");

    assert_eq!(ports[1].proto, "tcp");
    assert_eq!(ports[1].port, 443);
    assert!(!ports[1].is_public_bind);
    assert_eq!(ports[1].pid, None);
    assert_eq!(ports[1].process_name, "");

    assert_eq!(ports[2].proto, "tcp");
    assert_eq!(ports[2].port, 8080);
    assert!(!ports[2].is_public_bind);
    assert_eq!(ports[2].pid, Some(42));
    assert!(!has_control_or_bidi(&ports[2].process_name));
    assert_eq!(ports[2].process_name, "my web");
}

#[test]
fn read_ufw_rules_files_bounded_covers_conf_limits_and_invalid_utf8() {
    let tmp = TempDir::new("ufw-bounded");
    let conf = tmp.0.join("ufw.conf");
    let v4 = tmp.0.join("user.rules");
    let v6 = tmp.0.join("user6.rules");

    let defaults = tmp.0.join("defaults");
    use niridesk_config::firewall::{File, Issue, ufw::Ufw};
    let read = || {
        let (data, _, safe) = Ufw::read_with(|file| {
            let path = match file {
                File::Config => &conf,
                File::Defaults => &defaults,
                File::Ipv4 => &v4,
                File::Ipv6 => &v6,
            };
            crate::fs_safe::read_string_bounded_strict(path, file.limit(), true)
                .map_err(|_| Issue::Unreadable)
        })
        .map_err(super::FirewallIssue::from)?;
        let view = super::ufw::project(data)?;
        assert_eq!(view.issue().is_none(), safe);
        Ok::<_, super::FirewallIssue>(view)
    };
    assert!(read().is_err());
    fs::write(&defaults, "IPV6=yes\n").unwrap();
    // Exact MAX_UFW_RULES_BYTES passes. Larger reads disable all mutations.
    let v4_header = "*filter\n### RULES ###\n### tuple ### allow tcp 22 0.0.0.0/0 any 0.0.0.0/0 in\n-A ufw-user-input -p tcp --dport 22 -j ACCEPT\n";
    let footer = "### END RULES ###\nCOMMIT\n";
    let mut exact = String::from(v4_header);
    exact.push_str(&"\n".repeat(MAX_UFW_RULES_BYTES - v4_header.len() - footer.len()));
    exact.push_str(footer);
    assert_eq!(exact.len(), MAX_UFW_RULES_BYTES);
    let mut too_big = String::from("### tuple ### allow tcp 443 ::/0 any ::/0 in\n");
    too_big.push_str(&"#".repeat(MAX_UFW_RULES_BYTES + 1 - too_big.len()));
    assert_eq!(too_big.len(), MAX_UFW_RULES_BYTES + 1);

    fs::write(&conf, "ENABLED=yes\n").unwrap();
    fs::write(&v4, exact).unwrap();
    fs::write(&v6, too_big).unwrap();

    let partial = read().unwrap();
    assert_eq!(partial.issue(), Some(super::FirewallIssue::Unreadable));
    assert_eq!(partial.rows(0)[0].target, "22/tcp");
    assert!(partial.active());
    let canonical = "*filter\n### RULES ###\n### tuple ### allow udp 53 ::/0 any ::/0 in\n-A ufw6-user-input -p udp --dport 53 -j ACCEPT\n### END RULES ###\nCOMMIT\n";
    fs::write(&v6, canonical).unwrap();
    assert_eq!(read().unwrap().issue(), None);
    assert!(read().unwrap().active());
    fs::write(&conf, "ENABLED=no\n").unwrap();
    assert!(!read().unwrap().active());
    fs::write(&v4, [0xff]).unwrap();
    let invalid = read().unwrap();
    assert_eq!(invalid.issue(), Some(super::FirewallIssue::Unreadable));
    assert_eq!(invalid.rows(1)[0].target, "53/udp (v6)");
    fs::write(&v4, "*filter\n### RULES ###\n### END RULES ###\nCOMMIT\n").unwrap();
    fs::write(&v6, canonical.replace("-j ACCEPT", "-j DROP")).unwrap();
    assert_eq!(
        read().unwrap().issue(),
        Some(super::FirewallIssue::Protected)
    );
    fs::write(&defaults, "IPV6=no\n").unwrap();
    assert_eq!(read().unwrap().scopes().count(), 1);
}

#[test]
fn parse_ufw_status_numbered_handles_actions_comments_bounds_and_sanitization() {
    let ufw = format!(
        "Status: inactive\n\
         status: active\n\
         [ 0] 22/tcp ALLOW IN Anywhere\n\
         [-1] 22/tcp ALLOW IN Anywhere\n\
         [abc] 22/tcp ALLOW IN Anywhere\n\
         [4294967296] 22/tcp ALLOW IN Anywhere\n\
         [ 1] 80\u{202E}/tcp\x1b[31m ALLOW IN 10.0.0.1\u{2066} # allow web\n\
         [ 2] ALLOWANCE/tcp ALLOW Anywhere\n\
         [ 3] 53/udp  AUDIT  10.0.0.0/8\n\
         [ 4] \u{202E}\x1b[31m ALLOW IN Anywhere\n\
         [ 5] 443/tcp REJECT OUT 192.168.0.0/16\n\
         [ 6] 8080/tcp LIMIT FWD Anywhere\n\
         [4294967295] 9000/tcp DENY IN {}\n",
        dirty_token("10.0.0.", "2")
    );
    let snap = parse_ufw_status_numbered(&ufw);
    assert_eq!(snap.backend, FirewallBackendKind::Ufw);
    assert!(snap.active);
    assert_eq!(snap.rules.len(), 6);

    assert_eq!(snap.rules[0].rule_num, Some(1));
    assert_eq!(snap.rules[0].target, "80/tcp");
    assert_eq!(snap.rules[0].action, "ALLOW IN");
    assert_eq!(snap.rules[0].from, "10.0.0.1");

    assert_eq!(snap.rules[1].target, "ALLOWANCE/tcp");
    assert_eq!(snap.rules[1].action, "ALLOW");
    assert_eq!(snap.rules[1].from, "Anywhere");

    assert_eq!(snap.rules[2].target, "53/udp");
    assert_eq!(snap.rules[2].action, "AUDIT");
    assert_eq!(snap.rules[2].from, "10.0.0.0/8");

    assert_eq!(snap.rules[3].action, "REJECT OUT");
    assert_eq!(snap.rules[4].action, "LIMIT FWD");
    assert_eq!(snap.rules[5].rule_num, Some(u32::MAX));
    assert!(!has_control_or_bidi(&snap.rules[5].from));

    // Overlong fields truncate at 128 chars; row count caps at MAX_FIREWALL_RULES.
    let long_from = "a".repeat(200);
    let mut flood = String::from("Status: active\n");
    for i in 1..=(MAX_FIREWALL_RULES + 25) {
        flood.push_str(&format!("[{i}] 80/tcp ALLOW IN {long_from}\n"));
    }
    let flood_snap = parse_ufw_status_numbered(&flood);
    assert_eq!(flood_snap.rules.len(), MAX_FIREWALL_RULES);
    assert_eq!(flood_snap.rules[0].from.chars().count(), 128);
}

#[test]
fn parse_ufw_user_rules_handles_tuples_ifaces_routes_comments_and_cap() {
    let v4 = "\
# ignored comment
### tuple ### allow tcp 22
### tuple ### allow tcp \u{202E} 0.0.0.0/0 any 0.0.0.0/0 in
### tuple ### allow any \u{202E} 0.0.0.0/0 any 0.0.0.0/0 in_eth0
### tuple ### \u{202E} tcp 443 0.0.0.0/0 any 0.0.0.0/0 in
### tuple ### route:\u{202E} tcp 443 0.0.0.0/0 any 0.0.0.0/0 in
### tuple ### allow \u{202E} 443 0.0.0.0/0 any 0.0.0.0/0 in
### tuple ### allow tcp 443 0.0.0.0/0 any 0.0.0.0/0 in_eth\u{202E}0
### tuple ### route:allow udp any 10.0.0.5 any 192.168.1.0/24 out_wg0 comment=deadbeef in_fake
### tuple ### deny any 8080 0.0.0.0/0 any 0.0.0.0/0 in_
### tuple ### limit tcp any 0.0.0.0/0 any 0.0.0.0/0 out
";
    let v6 = "\
### tuple ### allow tcp \u{202E} ::/0 any ::/0 in
### tuple ### allow tcp 8443 ::/0 any ::/0 in
";
    let snap = parse_ufw_user_rules(v4, v6, true);
    assert_eq!(snap.rules.len(), 5);

    assert_eq!(snap.rules[0].rule_num, Some(1));
    assert_eq!(snap.rules[0].target, "443/tcp on eth0");
    assert_eq!(snap.rules[0].action, "ALLOW IN");
    assert_eq!(snap.rules[0].from, "Anywhere");

    assert_eq!(snap.rules[1].rule_num, Some(2));
    assert_eq!(snap.rules[1].target, "10.0.0.5 on wg0");
    assert_eq!(snap.rules[1].action, "ALLOW FWD");
    assert_eq!(snap.rules[1].from, "192.168.1.0/24");

    assert_eq!(snap.rules[2].target, "8080");
    assert_eq!(snap.rules[2].action, "DENY IN");

    assert_eq!(snap.rules[3].target, "Anywhere");
    assert_eq!(snap.rules[3].action, "LIMIT OUT");

    assert_eq!(snap.rules[4].rule_num, Some(5));
    assert_eq!(snap.rules[4].target, "8443/tcp (v6)");
    assert_eq!(snap.rules[4].from, "Anywhere (v6)");

    // Combined v4 + v6 cap at MAX_FIREWALL_RULES.
    let v4_many =
        "### tuple ### allow tcp 80 0.0.0.0/0 any 0.0.0.0/0 in\n".repeat(MAX_FIREWALL_RULES);
    let v6_extra = "### tuple ### allow tcp 443 ::/0 any ::/0 in\n".repeat(10);
    let capped = parse_ufw_user_rules(&v4_many, &v6_extra, true);
    assert_eq!(capped.rules.len(), MAX_FIREWALL_RULES);
    assert!(!capped.rules.iter().any(|r| r.target.contains("(v6)")));
}

#[test]
fn parse_firewalld_list_ports_enforces_bounds_protocols_and_cap() {
    let raw = "\
        1/tcp 65535/udp 132/sctp 5000/dccp 1-65535/tcp 80-80/udp 1000-1005/sctp 4000-4001/dccp \
        0/tcp 65536/tcp 99999999999999999999/tcp +443/tcp -22/tcp 22/TCP 22/icmp 22/tcp/extra \
        22 /tcp 22/ 0-100/tcp 100-0/tcp 8000-7000/tcp 80-90-100/tcp 80-/tcp -90/tcp \
        +80-90/tcp 80-+90/tcp 80-65536/tcp 22\u{202E}/tcp abc/xyz";
    let parsed = parse_firewalld_list_ports(raw);
    let targets: Vec<&str> = parsed.iter().map(|r| r.target.as_str()).collect();
    assert_eq!(
        targets,
        vec![
            "1/tcp",
            "65535/udp",
            "132/sctp",
            "5000/dccp",
            "1-65535/tcp",
            "80-80/udp",
            "1000-1005/sctp",
            "4000-4001/dccp",
        ]
    );
    assert!(
        parsed
            .iter()
            .all(|r| r.rule_num.is_none() && r.action == "ALLOW")
    );

    let flood = (1..=(MAX_FIREWALL_RULES + 25))
        .map(|p| format!("{p}/tcp"))
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(parse_firewalld_list_ports(&flood).len(), MAX_FIREWALL_RULES);
}

#[test]
fn polkit_arg_builders_enforce_port_protocol_service_and_injection_boundaries() {
    let invalid_apply: [ApplyArgCase; 10] = [
        (FirewallBackendKind::Ufw, 0, "tcp", true),
        (FirewallBackendKind::Firewalld, 0, "udp", false),
        (FirewallBackendKind::None, 22, "tcp", true),
        (FirewallBackendKind::Ufw, 22, "sctp", true),
        (FirewallBackendKind::Ufw, 22, "dccp", true),
        (FirewallBackendKind::Ufw, 22, "TCP", true),
        (FirewallBackendKind::Ufw, 22, "icmp", true),
        (FirewallBackendKind::Ufw, 22, "", true),
        (FirewallBackendKind::Firewalld, 22, "tcp;id", true),
        (FirewallBackendKind::Firewalld, 22, "tcp\u{202E}", true),
    ];
    for (backend, port, proto, allow) in invalid_apply {
        assert!(
            build_apply_firewall_port_rule_args(backend, port, proto, allow).is_err(),
            "expected err for {backend:?} {port}/{proto}"
        );
    }

    assert_eq!(
        build_apply_firewall_port_rule_args(FirewallBackendKind::Ufw, 1, "tcp", true).unwrap(),
        vec!["ufw", "allow", "1/tcp"]
    );
    assert_eq!(
        build_apply_firewall_port_rule_args(FirewallBackendKind::Ufw, 65_535, "udp", false)
            .unwrap(),
        vec!["ufw", "deny", "65535/udp"]
    );

    let fwd_add =
        build_apply_firewall_port_rule_args(FirewallBackendKind::Firewalld, 8080, "tcp", true)
            .unwrap();
    assert_eq!(
        fwd_add,
        ["firewall-cmd", "--permanent", "--add-port=8080/tcp"]
    );

    let fwd_rm =
        build_apply_firewall_port_rule_args(FirewallBackendKind::Firewalld, 8080, "udp", false)
            .unwrap();
    assert_eq!(
        fwd_rm,
        ["firewall-cmd", "--permanent", "--remove-port=8080/udp"]
    );
    for number in [0, 1, u32::MAX] {
        assert!(build_delete_ufw_rule_args(number).is_err());
    }
    let max_svc_ok = format!("service:{}", "a".repeat(64));
    let max_svc_bad = format!("service:{}", "a".repeat(65));
    let max_svc_arg = "a".repeat(64);
    let delete_cases: [DeleteExpect<'_>; 29] = [
        ("22/tcp", Some("--remove-port=22/tcp")),
        ("  443/udp  ", Some("--remove-port=443/udp")),
        ("0022/tcp", Some("--remove-port=22/tcp")),
        ("1000-1005/tcp", Some("--remove-port=1000-1005/tcp")),
        ("80-80/udp", Some("--remove-port=80-80/udp")),
        ("1-65535/tcp", Some("--remove-port=1-65535/tcp")),
        ("service:ssh", Some("ssh")),
        ("service:http_alt-1.0", Some("http_alt-1.0")),
        (&max_svc_ok, Some(&max_svc_arg)),
        (&max_svc_bad, None),
        ("", None),
        ("22", None),
        ("/tcp", None),
        ("22/", None),
        ("0/tcp", None),
        ("65536/tcp", None),
        ("0-10/tcp", None),
        ("10-0/tcp", None),
        ("20-10/tcp", None),
        ("10-65536/tcp", None),
        ("10-20-30/tcp", None),
        ("+22/tcp", None),
        ("+80-+90/tcp", None),
        ("22/sctp", None),
        ("22/TCP", None),
        ("22/tcp;id", None),
        ("service:.hidden", None),
        ("service:-bad", None),
        ("service:ssh$(id)", None),
    ];
    for (input, expected_arg) in delete_cases {
        match expected_arg {
            Some(arg4) => {
                let args = build_delete_firewalld_port_rule_args(input).unwrap();
                assert_eq!(args[0], "firewall-cmd");
                assert_eq!(args.last().map(String::as_str), Some(arg4));
                assert!(args.iter().all(|a| a != "--reload"));
            }
            None => assert!(
                build_delete_firewalld_port_rule_args(input).is_err(),
                "expected err for {input:?}"
            ),
        }
    }
    for hostile in [
        "service:ssh`id`",
        "service:ssh\nid",
        "service:ssh\u{202E}",
        "service:a/b",
        "service:a b",
        "22\u{202E}/tcp",
        "22/tcp\nid",
    ] {
        assert!(
            build_delete_firewalld_port_rule_args(hostile).is_err(),
            "expected err for {hostile:?}"
        );
    }
}
