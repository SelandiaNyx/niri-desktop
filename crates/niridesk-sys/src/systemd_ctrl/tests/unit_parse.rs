//! Unit tests for systemd unit-file JSON parsing, `systemd-analyze` parsing, Snapper JSON,
//! and UTF-8 truncation boundaries:
//!
//! - **What this file owns**: Pure parser and boundary tests for `systemd_ctrl`.
//! - **Explicitly does NOT touch**: Never executes `systemctl` or touches host state.

use super::super::units::truncate_utf8_with_notice;
use super::super::*;

#[test]
fn parses_unit_files_json_with_template_fallback() {
    let raw = r#"[
        {"unit_file":"bluetooth.service","state":"enabled","preset":"disabled"},
        {"unit_file":"arch-audit.service","state":"disabled","preset":"disabled"},
        {"unit_file":"dconf.service","state":"static","preset":null},
        {"unit_file":"cups.service","state":"masked","preset":"disabled"},
        {"unit_file":"user@.service","state":"static","preset":null}
    ]"#;
    let map = parse_unit_files_json(raw);
    assert_eq!(
        lookup_unit_enablement(&map, "bluetooth.service"),
        Some("enabled")
    );
    assert_eq!(
        lookup_unit_enablement(&map, "arch-audit.service"),
        Some("disabled")
    );
    assert_eq!(
        lookup_unit_enablement(&map, "dconf.service"),
        Some("static")
    );
    assert_eq!(lookup_unit_enablement(&map, "cups.service"), Some("masked"));
    assert_eq!(
        lookup_unit_enablement(&map, "user@1000.service"),
        Some("static")
    );
    assert_eq!(lookup_unit_enablement(&map, "nonexistent.service"), None);

    assert!(parse_unit_files_json("not valid json").is_empty());
}

#[test]
fn parses_systemd_analyze_time_and_blame_accurately() {
    let time_raw = "\
Startup finished in 15.925s (firmware) + 3.545s (loader) + 1.663s (kernel) + 1.598s (initrd) + 2.733s (userspace) = 25.464s
graphical.target reached after 2.481s in userspace.";
    let parsed = parse_systemd_analyze_time(time_raw);
    assert!(parsed.available);
    assert_eq!(parsed.total_ms, Some(25_464));
    assert_eq!(parsed.firmware_ms, Some(15_925));
    assert_eq!(parsed.loader_ms, Some(3_545));
    assert_eq!(parsed.kernel_ms, Some(1_663));
    assert_eq!(parsed.initrd_ms, Some(1_598));
    assert_eq!(parsed.userspace_ms, Some(2_733));

    let vm_time = "Startup finished in 890ms (kernel) + 1min 2.110s (userspace) = 1min 3.000s";
    let vm = parse_systemd_analyze_time(vm_time);
    assert!(vm.available);
    assert_eq!(vm.firmware_ms, None);
    assert_eq!(vm.kernel_ms, Some(890));
    assert_eq!(vm.userspace_ms, Some(62_110));
    assert_eq!(vm.total_ms, Some(63_000));

    let container_err = "Bootup is not yet finished.\nPlease try again later.";
    let unavail = parse_systemd_analyze_time(container_err);
    assert!(!unavail.available);
    assert_eq!(unavail.total_ms, None);

    let blame_raw = "\
10min 43.108s archlinux-keyring-wkd-sync.service
      11.401s niridesk-restic-backup.service
       518ms docker.service
       820us systemd-random-seed.service
       120ms man-db.timer
";
    let blame = parse_systemd_analyze_blame(blame_raw, 4);
    assert_eq!(blame.len(), 4);
    assert_eq!(blame[0].unit, "archlinux-keyring-wkd-sync.service");
    assert_eq!(blame[0].duration_ms, 643_108);
    assert_eq!(blame[0].duration_label, "10min 43.108s");
    assert_eq!(blame[1].duration_ms, 11_401);
    assert_eq!(blame[2].duration_ms, 518);
    assert_eq!(blame[3].duration_ms, 1);
}

#[test]
fn parses_snapper_json_and_truncates_utf8_cleanly() {
    let configs_raw =
        r#"{"configs":[{"config":"home","subvolume":"/home"},{"config":"root","subvolume":"/"}]}"#;
    assert_eq!(
        parse_snapper_configs_json(configs_raw),
        vec!["home".to_string(), "root".to_string()]
    );

    let snaps_raw = r#"{
      "root": [
        {"number": 0, "type": "single", "date": "", "description": "current"},
        {"number": 100, "type": "single", "date": "2026-11-28 06:14:50", "description": "Baseline"},
        {"number": 610, "type": "pre", "date": "2026-12-14 09:18:48", "description": "pacman upgrade"},
        {"number": 611, "type": "post", "date": "2026-12-14 09:18:49", "description": "antigravity-cli"}
      ]
    }"#;
    let parsed = parse_snapper_json(snaps_raw, 2);
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].id, 611);
    assert_eq!(parsed[0].snap_type, "post");
    assert_eq!(parsed[0].config, "root");
    assert_eq!(parsed[1].id, 610);

    assert!(parse_snapper_json("invalid", 5).is_empty());

    let long = "中".repeat(15_000);
    let truncated = truncate_utf8_with_notice(&long, MAX_UNIT_DEFINITION_BYTES);
    assert!(truncated.len() <= MAX_UNIT_DEFINITION_BYTES);
    assert!(truncated.contains("[truncated at 32 KiB]"));
}

#[test]
fn truncates_systemctl_cat_output_at_32kib_on_utf8_boundaries() {
    const NOTICE: &str = "\n... [truncated at 32 KiB]";

    // Exact cap passes through unmodified without appending the truncation notice.
    let exact = "x".repeat(MAX_UNIT_DEFINITION_BYTES);
    let exact_out = truncate_utf8_with_notice(&exact, MAX_UNIT_DEFINITION_BYTES);
    assert_eq!(exact_out.len(), MAX_UNIT_DEFINITION_BYTES);
    assert_eq!(exact_out, exact);
    assert!(!exact_out.contains("[truncated at 32 KiB]"));

    // One byte over cap triggers truncation and stays strictly at 32 KiB.
    let over_one = "y".repeat(MAX_UNIT_DEFINITION_BYTES + 1);
    let over_out = truncate_utf8_with_notice(&over_one, MAX_UNIT_DEFINITION_BYTES);
    assert_eq!(over_out.len(), MAX_UNIT_DEFINITION_BYTES);
    assert!(over_out.ends_with(NOTICE));
    assert_eq!(
        over_out.strip_suffix(NOTICE).map(str::len),
        Some(MAX_UNIT_DEFINITION_BYTES - NOTICE.len())
    );

    // Multi-byte UTF-8 (2-, 3-, and 4-byte scalars) always land on a valid char boundary.
    for ch in ['é', '中', '🚀'] {
        let width = ch.len_utf8();
        let count = MAX_UNIT_DEFINITION_BYTES / width + 16;
        let raw = ch.to_string().repeat(count);
        let out = truncate_utf8_with_notice(&raw, MAX_UNIT_DEFINITION_BYTES);
        assert!(out.len() <= MAX_UNIT_DEFINITION_BYTES);
        assert!(out.ends_with(NOTICE));
        let prefix = out.strip_suffix(NOTICE).unwrap();
        let budget = MAX_UNIT_DEFINITION_BYTES - NOTICE.len();
        assert!(prefix.len() <= budget);
        assert!(prefix.len() > budget - width);
        assert!(prefix.chars().all(|c| c == ch));
    }

    // Tiny budgets below and equal to NOTICE length never panic or cut mid-scalar.
    assert_eq!(truncate_utf8_with_notice("🚀ab", 0), "");
    assert_eq!(truncate_utf8_with_notice("🚀ab", 3), "");
    assert_eq!(truncate_utf8_with_notice("🚀ab", 4), "🚀");
    let just_below = "z".repeat(100);
    assert_eq!(
        truncate_utf8_with_notice(&just_below, NOTICE.len() - 1),
        "z".repeat(NOTICE.len() - 1)
    );
    assert_eq!(truncate_utf8_with_notice(&just_below, NOTICE.len()), NOTICE);
}

#[test]
fn handles_systemd_analyze_duration_time_and_blame_edge_cases() {
    // Duration units, rounding, compound forms, and invalid tokens.
    assert_eq!(parse_systemd_duration_ms(""), None);
    assert_eq!(parse_systemd_duration_ms("   \t\n  "), None);
    assert_eq!(parse_systemd_duration_ms("499us"), Some(0));
    assert_eq!(parse_systemd_duration_ms("500us"), Some(1));
    assert_eq!(parse_systemd_duration_ms("1499us"), Some(1));
    assert_eq!(parse_systemd_duration_ms("1500us"), Some(2));
    assert_eq!(parse_systemd_duration_ms("2µs"), Some(0));
    assert_eq!(parse_systemd_duration_ms("1500µs"), Some(2));
    assert_eq!(parse_systemd_duration_ms(".5s"), Some(500));
    assert_eq!(parse_systemd_duration_ms("1w"), Some(604_800_000));
    assert_eq!(
        parse_systemd_duration_ms("1d 2h 3m 4s 5ms 600us"),
        Some(93_784_006)
    );
    for bad in ["123", "ms", "-5s", "1.2.3s", "5y", "10ns", "NaNs", "infs"] {
        assert_eq!(parse_systemd_duration_ms(bad), None, "must reject {bad:?}");
    }

    // `systemd-analyze time` edge cases: empty input, missing `=`, unclosed paren, case-insensitive/unknown phase.
    let empty = parse_systemd_analyze_time("   \n\t  ");
    assert!(!empty.available);
    assert_eq!(empty.summary_line, "");
    assert_eq!(empty.total_ms, None);

    let no_total =
        parse_systemd_analyze_time("Startup finished in 1.2s (kernel) + 2.3s (userspace)");
    assert!(no_total.available);
    assert_eq!(no_total.total_ms, None);
    assert_eq!(no_total.kernel_ms, Some(1_200));
    assert_eq!(no_total.userspace_ms, Some(2_300));

    let unclosed =
        parse_systemd_analyze_time("Startup finished in 1.2s (kernel + 2.3s (userspace) = 3.5s");
    assert!(unclosed.available);
    assert_eq!(unclosed.kernel_ms, None);
    assert_eq!(unclosed.userspace_ms, Some(2_300));
    assert_eq!(unclosed.total_ms, Some(3_500));

    let mixed_phase =
        parse_systemd_analyze_time("Startup finished in 1.5s (KERNEL) + 250ms (custom) = 1.75s");
    assert!(mixed_phase.available);
    assert_eq!(mixed_phase.kernel_ms, Some(1_500));
    assert_eq!(mixed_phase.total_ms, Some(1_750));

    // `systemd-analyze blame` edge cases: zero limit, malformed rows, whitespace normalization, Bidi stripping.
    assert!(parse_systemd_analyze_blame("1.0s foo.service\n", 0).is_empty());
    let blame = parse_systemd_analyze_blame(
        "\n\
         onlyonefield.service\n\
         2.0s not_a_unit\n\
         bads foo.service\n\
         1.0s \u{202E}\x07\n\
           1min   2.500s\tfoo.service  \n\
         1.2s evil\u{202E}\u{200B}\u{FEFF}\x07.service\n\
         500ms skipped_by_limit.service\n",
        2,
    );
    assert_eq!(blame.len(), 2);
    assert_eq!(blame[0].duration_ms, 62_500);
    assert_eq!(blame[0].duration_label, "1min 2.500s");
    assert_eq!(blame[0].unit, "foo.service");
    assert_eq!(blame[1].duration_ms, 1_200);
    assert_eq!(blame[1].unit, "evil.service");
}

#[test]
fn handles_unit_files_lookup_and_snapper_json_boundaries() {
    // Fallback `"unit"` key, `"unit_file"` precedence, control-only state drop, and all Bidi rejection.
    let mut entries = vec![
        serde_json::json!({"unit": "fallback.service", "state": "enabled"}),
        serde_json::json!({"unit_file": "primary.service", "unit": "ignored.service", "state": "disabled"}),
        serde_json::json!({"unit_file": "empty-state.service", "state": "\u{202E}\x07"}),
        serde_json::json!({"unit_file": "app@.service", "state": "static"}),
        serde_json::json!({"unit_file": "app@custom.service", "state": "enabled"}),
        serde_json::json!({"unit_file": "multi@.service", "state": "disabled"}),
    ];
    for ch in ['\u{061C}', '\u{200B}', '\u{202E}', '\u{2066}', '\u{FEFF}'] {
        entries.push(serde_json::json!({
            "unit_file": format!("bidi{ch}.service"),
            "state": "enabled"
        }));
    }
    let map = parse_unit_files_json(&serde_json::Value::Array(entries).to_string());
    assert_eq!(
        lookup_unit_enablement(&map, "fallback.service"),
        Some("enabled")
    );
    assert_eq!(
        lookup_unit_enablement(&map, "primary.service"),
        Some("disabled")
    );
    assert_eq!(lookup_unit_enablement(&map, "ignored.service"), None);
    assert_eq!(lookup_unit_enablement(&map, "empty-state.service"), None);
    assert_eq!(
        lookup_unit_enablement(&map, "app@custom.service"),
        Some("enabled")
    );
    assert_eq!(
        lookup_unit_enablement(&map, "app@other.service"),
        Some("static")
    );
    assert_eq!(lookup_unit_enablement(&map, "multi@a.b.service"), None);
    assert_eq!(lookup_unit_enablement(&map, "noext@instance"), None);
    assert_eq!(map.len(), 5);
    assert!(parse_unit_files_json("{}").is_empty());

    // Snapper config cap (64), invalid keys, u32 overflow, tie-break sort, and default fields.
    let cfg_list: Vec<_> = (0..70)
        .map(|i| serde_json::json!({"config": format!("cfg-{i:02}")}))
        .collect();
    let parsed_cfgs =
        parse_snapper_configs_json(&serde_json::json!({"configs": cfg_list}).to_string());
    assert_eq!(parsed_cfgs.len(), 64);
    assert_eq!(parsed_cfgs.first().map(String::as_str), Some("cfg-00"));
    assert_eq!(parsed_cfgs.last().map(String::as_str), Some("cfg-63"));

    assert!(parse_snapper_json("{}", 0).is_empty());
    assert!(parse_snapper_json("[]", 5).is_empty());
    let snaps = parse_snapper_json(
        &serde_json::json!({
            "-bad": [{"number": 1}],
            ".hidden": [{"number": 1}],
            "a..b": [{"number": 1}],
            "non_array": "nope",
            "root": [
                {"number": 0, "description": "live"},
                {"number": u64::MAX, "description": "overflow"},
                {"number": -5, "description": "negative"},
                {"number": 10, "date": "2026-05-01 10:00:00"},
                {"number": 12, "date": "2026-05-01 10:00:00", "type": "pre", "description": "tie-winner"},
                {"number": 9, "date": "2026-06-01 00:00:00"}
            ]
        })
        .to_string(),
        10,
    );
    assert_eq!(snaps.len(), 3);
    assert_eq!(snaps[0].id, 9);
    assert_eq!(snaps[0].snap_type, "single");
    assert_eq!(snaps[0].description, "");
    assert_eq!(snaps[1].id, 12);
    assert_eq!(snaps[1].snap_type, "pre");
    assert_eq!(snaps[2].id, 10);
    assert_eq!(snaps[2].snap_type, "single");
}
