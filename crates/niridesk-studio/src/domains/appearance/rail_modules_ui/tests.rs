//! Unit tests for `rail_modules_ui` helpers, sanitization, and bilingual probe descriptions.

use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{DeclarativeProbeKind, DeclarativeStatusCapsule};

use super::helpers::{
    describe_probe, is_safe_thermal_zone, sanitize_capsule_input, unique_capsule_id,
};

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

    let existing = vec![DeclarativeStatusCapsule {
        id: "api".to_string(),
        label: "API".to_string(),
        enabled: true,
        interval_secs: 15,
        hide_when_inactive: false,
        probe: DeclarativeProbeKind::LocalTcpPort { port: 8080 },
    }];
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
