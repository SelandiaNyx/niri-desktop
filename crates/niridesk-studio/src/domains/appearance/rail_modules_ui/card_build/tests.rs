//! Headless unit tests for `card_build::capsule_form` validation, Bidi sanitization,
//! capacity limits, and single-language error copy purity.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    DeclarativeProbeKind, DeclarativeStatusCapsule, MAX_DECLARATIVE_CAPSULES,
};

use super::super::helpers::CapsuleKindChoice;
use super::capsule_form::build_capsule_from_inputs;

fn dummy_capsule(id: &str, label: &str) -> DeclarativeStatusCapsule {
    DeclarativeStatusCapsule {
        id: id.to_string(),
        label: label.to_string(),
        enabled: true,
        interval_secs: 15,
        hide_when_inactive: false,
        probe: DeclarativeProbeKind::LocalTcpPort { port: 8080 },
    }
}

fn assert_err_pure(res: Result<DeclarativeStatusCapsule, &'static str>, loc: UiLocale) -> &'static str {
    match res {
        Err(msg) => {
            assert_eq!(
                validate_single_language_copy(loc, msg),
                Ok(()),
                "capsule error failed ({loc:?}): {msg:?}"
            );
            msg
        }
        Ok(cap) => panic!("expected validation error, got {cap:?}"),
    }
}

#[test]
fn build_capsule_sanitizes_bidi_and_controls_and_dedupes_id() {
    let existing = vec![dummy_capsule("api", "API")];
    let res = build_capsule_from_inputs(
        CapsuleKindChoice::LocalPort,
        "  \u{202E}\u{061C}A\u{200B}P\u{FEFF}I\x07\t\n",
        "\u{2066}\u{2060}8443\u{2069}\x00",
        &existing,
        UiLocale::EnUs,
    );
    match res {
        Ok(cap) => {
            assert_eq!(cap.id, "api_2");
            assert_eq!(cap.label, "API");
            assert!(cap.enabled);
            assert_eq!(cap.interval_secs, 15);
            assert!(!cap.hide_when_inactive);
            assert_eq!(cap.probe, DeclarativeProbeKind::LocalTcpPort { port: 8443 });
        }
        Err(msg) => panic!("expected sanitized capsule, got error: {msg}"),
    }
}

#[test]
fn build_capsule_validates_all_probe_kinds_and_rejects_invalid_inputs() {
    for loc in UiLocale::ALL {
        assert_eq!(
            build_capsule_from_inputs(CapsuleKindChoice::LocalPort, "P1", "1", &[], loc)
                .map(|c| c.probe),
            Ok(DeclarativeProbeKind::LocalTcpPort { port: 1 })
        );
        assert_eq!(
            build_capsule_from_inputs(CapsuleKindChoice::LocalPort, "P2", "65535", &[], loc)
                .map(|c| c.probe),
            Ok(DeclarativeProbeKind::LocalTcpPort { port: 65535 })
        );
        for bad_port in ["0", "65536", "abc", ""] {
            assert_err_pure(
                build_capsule_from_inputs(CapsuleKindChoice::LocalPort, "P", bad_port, &[], loc),
                loc,
            );
        }

        assert_eq!(
            build_capsule_from_inputs(
                CapsuleKindChoice::SystemdUnit,
                "Docker",
                "docker.service",
                &[],
                loc,
            )
            .map(|c| c.probe),
            Ok(DeclarativeProbeKind::SystemdUnit {
                unit: "docker.service".to_string(),
                user_bus: false,
            })
        );
        for bad_unit in ["", "../bad", "-flag.service"] {
            assert_err_pure(
                build_capsule_from_inputs(CapsuleKindChoice::SystemdUnit, "U", bad_unit, &[], loc),
                loc,
            );
        }

        assert_eq!(
            build_capsule_from_inputs(CapsuleKindChoice::Thermal, "CPU", "x86_pkg_temp", &[], loc)
                .map(|c| c.probe),
            Ok(DeclarativeProbeKind::SysfsThermal {
                zone_name: "x86_pkg_temp".to_string(),
                warn_c: 85,
            })
        );
        assert_eq!(
            build_capsule_from_inputs(CapsuleKindChoice::Thermal, "Peak", "", &[], loc)
                .map(|c| c.probe),
            Ok(DeclarativeProbeKind::SysfsThermal {
                zone_name: String::new(),
                warn_c: 85,
            })
        );
        let too_long = "x".repeat(49);
        for bad_zone in ["../secret", "a/b", "a\\b", too_long.as_str()] {
            assert_err_pure(
                build_capsule_from_inputs(CapsuleKindChoice::Thermal, "T", bad_zone, &[], loc),
                loc,
            );
        }
    }
}

#[test]
fn build_capsule_enforces_limit_and_empty_label_with_pure_copy() {
    let full: Vec<DeclarativeStatusCapsule> = (0..MAX_DECLARATIVE_CAPSULES)
        .map(|i| dummy_capsule(&format!("c{i}"), &format!("C{i}")))
        .collect();
    for loc in UiLocale::ALL {
        assert_err_pure(
            build_capsule_from_inputs(CapsuleKindChoice::LocalPort, "New", "8080", &full, loc),
            loc,
        );
        assert_err_pure(
            build_capsule_from_inputs(
                CapsuleKindChoice::LocalPort,
                " \u{202E}\x07\t ",
                "8080",
                &[],
                loc,
            ),
            loc,
        );
    }
}
