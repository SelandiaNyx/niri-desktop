//! Unit tests for `rail_modules_ui` helpers, sanitization, probe formatting,
//! rail control reordering/toggle boundaries, `RailLayoutConfig::sanitized`, and copy purity.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    DeclarativeProbeKind, DeclarativeStatusCapsule, MAX_CAPSULE_INTERVAL_SECS,
    MAX_DECLARATIVE_CAPSULES, MIN_CAPSULE_INTERVAL_SECS, RailClockFormat, RailControlSlot,
    RailLayoutConfig, is_valid_capsule_id, is_valid_thermal_zone_query,
};

use super::helpers::{
    CapsuleKindChoice, describe_probe, is_safe_thermal_zone, sanitize_capsule_input,
    unique_capsule_id,
};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

fn make_capsule(id: &str, label: &str, enabled: bool) -> DeclarativeStatusCapsule {
    DeclarativeStatusCapsule {
        id: id.to_string(),
        label: label.to_string(),
        enabled,
        interval_secs: 15,
        hide_when_inactive: false,
        probe: DeclarativeProbeKind::LocalTcpPort { port: 8080 },
    }
}

#[test]
fn unique_capsule_id_and_input_sanitization_work_cleanly() {
    assert_eq!(
        sanitize_capsule_input("  \u{202E}CPU\x07\t\nTemp\u{2066}  "),
        "CPU Temp"
    );
    assert!(is_safe_thermal_zone("x86_pkg_temp"));
    assert!(is_safe_thermal_zone(""));
    assert!(!is_safe_thermal_zone("../secret"));
    assert!(!is_safe_thermal_zone("a/b"));

    let existing = [make_capsule("api", "API", true)];
    assert_eq!(unique_capsule_id("API", &existing), "api_2");
    assert_eq!(unique_capsule_id("中文", &existing), "cap");
}

#[test]
fn describe_probe_formats_clean_copy_in_both_locales() {
    let port = DeclarativeProbeKind::LocalTcpPort { port: 5432 };
    assert_eq!(describe_probe(&port, UiLocale::ZhCn), "本地端口 5432");
    assert_eq!(describe_probe(&port, UiLocale::EnUs), "Loopback port 5432");

    let unit = DeclarativeProbeKind::SystemdUnit {
        unit: "docker.service".to_string(),
        user_bus: false,
    };
    assert_eq!(describe_probe(&unit, UiLocale::ZhCn), "docker.service (系统)");
    assert_eq!(describe_probe(&unit, UiLocale::EnUs), "docker.service (system)");

    let therm = DeclarativeProbeKind::SysfsThermal {
        zone_name: String::new(),
        warn_c: 85,
    };
    assert_eq!(describe_probe(&therm, UiLocale::ZhCn), "温度 自动峰值 · 告警 85°");
    assert_eq!(describe_probe(&therm, UiLocale::EnUs), "Thermal auto peak · warn 85°");
}

#[test]
fn sanitize_capsule_input_strips_all_17_bidi_and_separates_whitespace_before_controls() {
    let mut hostile = String::from("  \u{202E}CPU\r\n\t\u{000B}\u{000C}\u{0085}\u{00A0}\u{3000}Temp");
    for ch in ALL_17_BIDI_CHARS {
        hostile.push(ch);
    }
    hostile.push_str("\x00\x07\x1b\x7f\u{009F} 90°C  ");

    let cleaned = sanitize_capsule_input(&hostile);
    assert_eq!(cleaned, "CPU Temp 90°C");
    assert_eq!(sanitize_capsule_input(&cleaned), cleaned);

    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(sanitize_capsule_input(&ch.to_string()), "");
        assert_eq!(sanitize_capsule_input(&format!("a{ch}b")), "ab");
    }
    assert_eq!(sanitize_capsule_input(""), "");
    assert_eq!(sanitize_capsule_input(" \r\n\t\x00\x07\x1b\x7f\u{200B} "), "");

    // `sanitize_capsule_input` passes `usize::MAX`, so long Unicode labels remain intact.
    let long_unicode = "状态胶囊🦀".repeat(12);
    assert_eq!(sanitize_capsule_input(&long_unicode), long_unicode);
}

#[test]
fn is_safe_thermal_zone_boundaries_vs_query_validator() {
    for safe in [
        "",
        "x86_pkg_temp",
        "acpitz",
        "coretemp",
        "nvme0n1",
        "k10temp-pci-00c3",
        "TCPU_PCI",
        "zone 1",
    ] {
        assert!(is_safe_thermal_zone(safe), "expected safe zone: {safe:?}");
        assert!(is_valid_thermal_zone_query(safe), "expected valid query: {safe:?}");
    }

    for rejected in [
        "/",
        "//",
        "..",
        "../",
        "../secret",
        "a/b",
        "foo/../bar",
        "..hidden",
        "a..b",
    ] {
        assert!(!is_safe_thermal_zone(rejected), "expected unsafe zone: {rejected:?}");
    }

    // `is_safe_thermal_zone` only guards `/` and `..`; `is_valid_thermal_zone_query` enforces
    // the strict ASCII allowlist and 48-byte length cap used by `capsule_form`.
    let too_long = "x".repeat(49);
    assert!(is_safe_thermal_zone("a\\b"));
    assert!(!is_valid_thermal_zone_query("a\\b"));
    assert!(is_safe_thermal_zone(&too_long));
    assert!(!is_valid_thermal_zone_query(&too_long));
}

#[test]
fn unique_capsule_id_slugging_truncation_and_collision_boundaries() {
    assert_eq!(unique_capsule_id("  My   API  ", &[]), "my_api");
    assert_eq!(unique_capsule_id("  ___foo---  ", &[]), "foo");
    assert_eq!(unique_capsule_id("gpu-temp", &[]), "gpu-temp");
    assert_eq!(unique_capsule_id("My - API", &[]), "my_-_api");

    for fallback_input in ["中文", "🚀", "", "   ", "___---"] {
        assert_eq!(unique_capsule_id(fallback_input, &[]), "cap");
    }

    let with_cap = [make_capsule("cap", "Cap", true)];
    assert_eq!(unique_capsule_id("中文", &with_cap), "cap_2");

    let with_gap = [
        make_capsule("api", "API", true),
        make_capsule("api_3", "API 3", true),
    ];
    assert_eq!(unique_capsule_id("API", &with_gap), "api_2");

    let with_seq = [
        make_capsule("cap", "Cap", true),
        make_capsule("cap_2", "Cap 2", true),
        make_capsule("cap_3", "Cap 3", true),
    ];
    assert_eq!(unique_capsule_id("🚀", &with_seq), "cap_4");

    // Base slug is capped at 18 chars; suffixing keeps total <= 24 chars and valid.
    let long_id = unique_capsule_id("abcdefghijklmnopqrstuvwxyz", &[]);
    assert_eq!(long_id, "abcdefghijklmnopqr");
    assert_eq!(long_id.len(), 18);
    assert!(is_valid_capsule_id(&long_id));

    let long_collision = unique_capsule_id(
        "abcdefghijklmnopqrstuvwxyz",
        &[make_capsule("abcdefghijklmnopqr", "Long", true)],
    );
    assert_eq!(long_collision, "abcdefghijklmnopqr_2");
    assert_eq!(long_collision.len(), 20);
    assert!(is_valid_capsule_id(&long_collision));

    assert_eq!(
        unique_capsule_id("abcdefghijklmnopq ", &[]),
        "abcdefghijklmnopq"
    );

    // Exhausting suffixes 2..=999 falls back cleanly to `cap_{len + 1}`.
    let mut exhausted = Vec::with_capacity(999);
    exhausted.push(make_capsule("cap", "Cap", true));
    for suffix in 2..=999 {
        exhausted.push(make_capsule(&format!("cap_{suffix}"), "Cap", true));
    }
    assert_eq!(unique_capsule_id("cap", &exhausted), "cap_1000");
}

#[test]
fn describe_probe_covers_all_variants_sanitization_and_copy_purity() {
    assert_ne!(CapsuleKindChoice::LocalPort, CapsuleKindChoice::SystemdUnit);
    assert_ne!(CapsuleKindChoice::SystemdUnit, CapsuleKindChoice::Thermal);
    assert_ne!(CapsuleKindChoice::LocalPort, CapsuleKindChoice::Thermal);

    for port in [1_u16, 5432, 65535] {
        let probe = DeclarativeProbeKind::LocalTcpPort { port };
        assert_eq!(describe_probe(&probe, UiLocale::ZhCn), format!("本地端口 {port}"));
        assert_eq!(describe_probe(&probe, UiLocale::EnUs), format!("Loopback port {port}"));
        for loc in UiLocale::ALL {
            assert_eq!(
                validate_single_language_copy(loc, &describe_probe(&probe, loc)),
                Ok(())
            );
        }
    }

    let user_unit = DeclarativeProbeKind::SystemdUnit {
        unit: "pipewire.service".to_string(),
        user_bus: true,
    };
    let sys_unit = DeclarativeProbeKind::SystemdUnit {
        unit: "docker.service".to_string(),
        user_bus: false,
    };
    assert_eq!(describe_probe(&user_unit, UiLocale::ZhCn), "pipewire.service (用户)");
    assert_eq!(describe_probe(&user_unit, UiLocale::EnUs), "pipewire.service (user)");
    for probe in [&user_unit, &sys_unit] {
        for loc in UiLocale::ALL {
            assert_eq!(
                validate_single_language_copy(loc, &describe_probe(probe, loc)),
                Ok(())
            );
        }
    }

    for blank_zone in ["", "   \t "] {
        let peak = DeclarativeProbeKind::SysfsThermal {
            zone_name: blank_zone.to_string(),
            warn_c: 85,
        };
        assert_eq!(describe_probe(&peak, UiLocale::ZhCn), "温度 自动峰值 · 告警 85°");
        assert_eq!(describe_probe(&peak, UiLocale::EnUs), "Thermal auto peak · warn 85°");
        for loc in UiLocale::ALL {
            assert_eq!(
                validate_single_language_copy(loc, &describe_probe(&peak, loc)),
                Ok(())
            );
        }
    }

    let named_zone = DeclarativeProbeKind::SysfsThermal {
        zone_name: "x86_pkg_temp".to_string(),
        warn_c: 92,
    };
    assert_eq!(
        describe_probe(&named_zone, UiLocale::ZhCn),
        "温度 x86_pkg_temp · 告警 92°"
    );
    assert_eq!(
        describe_probe(&named_zone, UiLocale::EnUs),
        "Thermal x86_pkg_temp · warn 92°"
    );
    assert_eq!(
        validate_single_language_copy(UiLocale::EnUs, &describe_probe(&named_zone, UiLocale::EnUs)),
        Ok(())
    );

    let file_probe = DeclarativeProbeKind::FileText {
        path: "/run/status.txt".to_string(),
        max_chars: 10,
    };
    for loc in UiLocale::ALL {
        assert_eq!(describe_probe(&file_probe, loc), "/run/status.txt");
    }
    assert_eq!(
        validate_single_language_copy(UiLocale::EnUs, &describe_probe(&file_probe, UiLocale::EnUs)),
        Ok(())
    );

    // Mirrors `lists_refresh.rs`, which passes `describe_probe` through `sanitize_capsule_input`.
    let hostile_zone = DeclarativeProbeKind::SysfsThermal {
        zone_name: "\u{202E}cpu\x07\ntemp".to_string(),
        warn_c: 80,
    };
    assert_eq!(
        sanitize_capsule_input(&describe_probe(&hostile_zone, UiLocale::EnUs)),
        "Thermal cpu temp · warn 80°"
    );
    let hostile_file = DeclarativeProbeKind::FileText {
        path: "\u{2066}/run/a\x00\tb\u{2069}".to_string(),
        max_chars: 8,
    };
    assert_eq!(
        sanitize_capsule_input(&describe_probe(&hostile_file, UiLocale::ZhCn)),
        "/run/a b"
    );
}

#[test]
fn rail_control_order_swap_and_capsule_toggle_boundaries() {
    let mut cfg = RailLayoutConfig::default();
    let original = cfg.end_controls_order.clone();
    assert_eq!(original.len(), RailControlSlot::CANONICAL.len());

    // Moving index 0 up or last index down must be guarded no-ops (matching `lists_refresh.rs`).
    let move_up = |order: &mut Vec<RailControlSlot>, idx: usize| {
        if idx > 0 && idx < order.len() {
            order.swap(idx, idx - 1);
        }
    };
    let move_down = |order: &mut Vec<RailControlSlot>, idx: usize| {
        if idx + 1 < order.len() {
            order.swap(idx, idx + 1);
        }
    };
    move_up(&mut cfg.end_controls_order, 0);
    assert_eq!(cfg.end_controls_order, original);

    let last = cfg.end_controls_order.len() - 1;
    move_down(&mut cfg.end_controls_order, last);
    assert_eq!(cfg.end_controls_order, original);

    // Interior swaps preserve every canonical slot exactly once.
    move_up(&mut cfg.end_controls_order, 2);
    assert_eq!(cfg.end_controls_order[1], original[2]);
    assert_eq!(cfg.end_controls_order[2], original[1]);
    move_down(&mut cfg.end_controls_order, 2);
    assert_eq!(cfg.end_controls_order[2], original[3]);
    assert_eq!(cfg.end_controls_order[3], original[1]);
    assert_eq!(cfg.sanitized().end_controls_order, cfg.end_controls_order);

    // Toggle and removal by ID must isolate changes to the targeted capsule only.
    cfg.capsules = vec![
        make_capsule("api", "API", true),
        make_capsule("db", "DB", false),
    ];
    if let Some(c) = cfg.capsules.iter_mut().find(|x| x.id == "api") {
        c.enabled = false;
    }
    assert!(!cfg.capsules[0].enabled);
    assert!(!cfg.capsules[1].enabled);

    if let Some(c) = cfg.capsules.iter_mut().find(|x| x.id == "missing") {
        c.enabled = true;
    }
    assert!(!cfg.capsules[0].enabled);
    assert!(!cfg.capsules[1].enabled);

    cfg.capsules.retain(|x| x.id != "missing");
    assert_eq!(cfg.capsules.len(), 2);
    cfg.capsules.retain(|x| x.id != "api");
    assert_eq!(cfg.capsules.len(), 1);
    assert_eq!(cfg.capsules[0].id, "db");
}

#[test]
fn rail_layout_sanitized_enforces_order_dedup_clamps_and_capsule_limits() {
    let mut empty_order = RailLayoutConfig::default();
    empty_order.end_controls_order.clear();
    assert_eq!(
        empty_order.sanitized().end_controls_order,
        RailControlSlot::CANONICAL.to_vec()
    );

    let dup_order = RailLayoutConfig {
        end_controls_order: vec![
            RailControlSlot::Notifications,
            RailControlSlot::Volume,
            RailControlSlot::Notifications,
        ],
        ..Default::default()
    };
    assert_eq!(
        dup_order.sanitized().end_controls_order,
        vec![
            RailControlSlot::Notifications,
            RailControlSlot::Volume,
            RailControlSlot::Network,
            RailControlSlot::Bluetooth,
            RailControlSlot::WirelessBattery,
            RailControlSlot::PerfMode,
        ]
    );

    let too_long_id = "a".repeat(25);
    let long_zone = format!("{}Z", "z".repeat(60));
    let dirty = RailLayoutConfig {
        capsules: vec![
            make_capsule("", "EmptyId", true),
            make_capsule("bad/id", "BadId", true),
            make_capsule(&too_long_id, "TooLongId", true),
            // Empty label dropped *before* `seen_ids` records `"api"`, so the valid `"API"` survives.
            make_capsule("api", "  \u{202E}\x07  ", true),
            DeclarativeStatusCapsule {
                id: "  API ".to_string(),
                label: "1234567890".to_string(),
                enabled: true,
                interval_secs: 1,
                hide_when_inactive: true,
                probe: DeclarativeProbeKind::SysfsThermal {
                    zone_name: long_zone,
                    warn_c: 10,
                },
            },
            // Duplicate case-insensitive ID must be dropped.
            make_capsule("api", "DupAPI", false),
            DeclarativeStatusCapsule {
                id: "svc".to_string(),
                label: "SVC".to_string(),
                enabled: true,
                interval_secs: 999,
                hide_when_inactive: false,
                probe: DeclarativeProbeKind::SystemdUnit {
                    unit: "  docker.service  ".to_string(),
                    user_bus: false,
                },
            },
            DeclarativeStatusCapsule {
                id: "file_lo".to_string(),
                label: "FLO".to_string(),
                enabled: true,
                interval_secs: 15,
                hide_when_inactive: false,
                probe: DeclarativeProbeKind::FileText {
                    path: "  /run/a.txt  ".to_string(),
                    max_chars: 0,
                },
            },
            DeclarativeStatusCapsule {
                id: "file_hi".to_string(),
                label: "FHI".to_string(),
                enabled: true,
                interval_secs: 15,
                hide_when_inactive: false,
                probe: DeclarativeProbeKind::SysfsThermal {
                    zone_name: "acpitz".to_string(),
                    warn_c: 200,
                },
            },
            DeclarativeStatusCapsule {
                id: "overflow".to_string(),
                label: "OVR".to_string(),
                enabled: true,
                interval_secs: 15,
                hide_when_inactive: false,
                probe: DeclarativeProbeKind::FileText {
                    path: "/run/b.txt".to_string(),
                    max_chars: 99,
                },
            },
        ],
        ..Default::default()
    };

    let clean = dirty.sanitized();
    assert_eq!(clean.capsules.len(), MAX_DECLARATIVE_CAPSULES);
    assert_eq!(clean.capsules[0].id, "api");
    assert_eq!(clean.capsules[0].label.chars().count(), 8);
    assert_eq!(clean.capsules[0].interval_secs, MIN_CAPSULE_INTERVAL_SECS);
    match &clean.capsules[0].probe {
        DeclarativeProbeKind::SysfsThermal { zone_name, warn_c } => {
            assert_eq!(zone_name.chars().count(), 48);
            assert_eq!(*warn_c, 40);
        }
        other => panic!("expected SysfsThermal, got {other:?}"),
    }

    assert_eq!(clean.capsules[1].id, "svc");
    assert_eq!(clean.capsules[1].interval_secs, MAX_CAPSULE_INTERVAL_SECS);
    assert_eq!(
        clean.capsules[1].probe,
        DeclarativeProbeKind::SystemdUnit {
            unit: "docker.service".to_string(),
            user_bus: false,
        }
    );

    assert_eq!(clean.capsules[2].id, "file_lo");
    assert_eq!(
        clean.capsules[2].probe,
        DeclarativeProbeKind::FileText {
            path: "/run/a.txt".to_string(),
            max_chars: 1,
        }
    );

    assert_eq!(clean.capsules[3].id, "file_hi");
    assert_eq!(
        clean.capsules[3].probe,
        DeclarativeProbeKind::SysfsThermal {
            zone_name: "acpitz".to_string(),
            warn_c: 120,
        }
    );

    // Verify upper `max_chars` clamp in isolation when under the capsule cap.
    let hi_file = RailLayoutConfig {
        capsules: vec![DeclarativeStatusCapsule {
            id: "fmax".to_string(),
            label: "FMAX".to_string(),
            enabled: true,
            interval_secs: 15,
            hide_when_inactive: false,
            probe: DeclarativeProbeKind::FileText {
                path: "/run/c.txt".to_string(),
                max_chars: 99,
            },
        }],
        ..Default::default()
    };
    assert_eq!(
        hi_file.sanitized().capsules[0].probe,
        DeclarativeProbeKind::FileText {
            path: "/run/c.txt".to_string(),
            max_chars: 12,
        }
    );
}

#[test]
fn rail_clock_and_control_labels_obey_single_language_copy() {
    for fmt in RailClockFormat::ALL {
        assert_eq!(RailClockFormat::from_slug(fmt.as_slug()), Some(fmt));
        for loc in UiLocale::ALL {
            assert_eq!(validate_single_language_copy(loc, fmt.label(loc)), Ok(()));
        }
    }
    assert_eq!(RailClockFormat::from_slug("unknown"), None);

    for slot in RailControlSlot::CANONICAL {
        assert_eq!(RailControlSlot::from_slug(slot.as_slug()), Some(slot));
        for loc in UiLocale::ALL {
            assert_eq!(validate_single_language_copy(loc, slot.label(loc)), Ok(()));
        }
    }
    assert_eq!(RailControlSlot::from_slug("unknown"), None);
}
