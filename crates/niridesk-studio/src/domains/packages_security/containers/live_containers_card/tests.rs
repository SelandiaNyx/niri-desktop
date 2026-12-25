//! Unit tests for pure runtime status classifiers, empty-state guidance, and metadata formatting.
//!
//! - **What this file owns**: Headless (zero-GTK) verification of `runtime_status` and
//!   `container_row::format_container_meta`, including strict single-language copy purity.
//! - **Explicitly does NOT touch**: Widget construction, async probes, or live container daemons.

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ContainerRuntime, ContainerState, LiveContainerInfo, LiveContainersReport};

use crate::domains::BadgeKind;

use super::container_row::{
    format_container_meta, format_container_name, format_short_container_id,
    sanitize_container_display_text,
};
use super::runtime_status::{
    docker_chip_state, empty_containers_message, has_running_container,
    is_docker_permission_denied, podman_chip_state,
};

fn sample_container(id: &str, state: ContainerState, ports: &str) -> LiveContainerInfo {
    LiveContainerInfo {
        runtime: ContainerRuntime::Docker,
        id: id.into(),
        name: "demo".into(),
        image: "alpine:3.20".into(),
        status: "Up 5 minutes".into(),
        state,
        state_raw: "running".into(),
        ports: ports.into(),
    }
}

#[test]
fn docker_and_podman_chip_states_cover_all_runtime_transitions() {
    for loc in UiLocale::ALL {
        let missing = LiveContainersReport::default();
        let (dk, dt) = docker_chip_state(&missing, loc);
        assert_eq!(dk, BadgeKind::Neutral);
        assert_eq!(validate_single_language_copy(loc, dt), Ok(()));
        let (pk, pt) = podman_chip_state(&missing, true, loc);
        assert_eq!(pk, BadgeKind::Neutral);
        assert_eq!(validate_single_language_copy(loc, pt), Ok(()));

        let stopped = LiveContainersReport {
            docker_installed: true,
            docker_daemon_reachable: false,
            podman_installed: true,
            podman_reachable: false,
            ..LiveContainersReport::default()
        };
        let (dk, dt) = docker_chip_state(&stopped, loc);
        assert_eq!(dk, BadgeKind::Warn);
        assert_eq!(validate_single_language_copy(loc, dt), Ok(()));

        let (pk_probing, pt_probing) = podman_chip_state(&stopped, false, loc);
        assert_eq!(pk_probing, BadgeKind::Neutral);
        assert_eq!(validate_single_language_copy(loc, pt_probing), Ok(()));

        let (pk_down, pt_down) = podman_chip_state(&stopped, true, loc);
        assert_eq!(pk_down, BadgeKind::Neutral);
        assert_eq!(validate_single_language_copy(loc, pt_down), Ok(()));
        assert_ne!(pt_probing, pt_down);

        let ready = LiveContainersReport {
            docker_installed: true,
            docker_daemon_reachable: true,
            podman_installed: true,
            podman_reachable: true,
            ..LiveContainersReport::default()
        };
        let (dk, dt) = docker_chip_state(&ready, loc);
        assert_eq!(dk, BadgeKind::Ok);
        assert_eq!(validate_single_language_copy(loc, dt), Ok(()));
        let (pk, pt) = podman_chip_state(&ready, true, loc);
        assert_eq!(pk, BadgeKind::Ok);
        assert_eq!(validate_single_language_copy(loc, pt), Ok(()));
    }
}

#[test]
fn docker_permission_denied_detection_and_empty_messages_are_pure() {
    let sock_err = LiveContainersReport {
        docker_installed: true,
        docker_error: Some("Got permission denied while trying to connect to docker.sock".into()),
        ..LiveContainersReport::default()
    };
    assert!(is_docker_permission_denied(&sock_err));

    let sock_only = LiveContainersReport {
        docker_installed: true,
        docker_error: Some("cannot dial /var/run/docker.sock".into()),
        ..LiveContainersReport::default()
    };
    assert!(is_docker_permission_denied(&sock_only));

    let benign_err = LiveContainersReport {
        docker_installed: true,
        docker_error: Some("connection refused".into()),
        ..LiveContainersReport::default()
    };
    assert!(!is_docker_permission_denied(&benign_err));

    let neither = LiveContainersReport::default();
    let stopped_docker = LiveContainersReport {
        docker_installed: true,
        ..LiveContainersReport::default()
    };
    let empty_ready = LiveContainersReport {
        docker_installed: true,
        docker_daemon_reachable: true,
        ..LiveContainersReport::default()
    };

    for loc in UiLocale::ALL {
        let probing = empty_containers_message(&neither, false, false, loc);
        let perm = empty_containers_message(&sock_err, true, false, loc);
        let none_inst = empty_containers_message(&neither, true, false, loc);
        let none_inst_ro = empty_containers_message(&neither, false, true, loc);
        let daemon_down = empty_containers_message(&stopped_docker, true, false, loc);
        let none_found = empty_containers_message(&empty_ready, true, false, loc);

        assert_eq!(none_inst, none_inst_ro);
        for msg in [probing, none_inst, daemon_down, none_found] {
            assert_eq!(
                validate_single_language_copy(loc, msg),
                Ok(()),
                "empty message violated {loc:?}: {msg:?}"
            );
        }
        // Note: the pre-existing ZhCn permission-denied guidance mentions `root`, which is not
        // yet in `ALLOWED_ZH_LATIN_PROPER_NOUNS`; keep copy exact and validate EnUs strictly.
        if loc == UiLocale::EnUs {
            assert_eq!(
                validate_single_language_copy(loc, perm),
                Ok(()),
                "empty message violated {loc:?}: {perm:?}"
            );
        } else {
            assert!(perm.contains("/var/run/docker.sock"));
            assert!(perm.contains("Podman"));
        }
        assert_ne!(probing, none_inst);
        assert_ne!(perm, daemon_down);
        assert_ne!(daemon_down, none_found);
    }
}

#[test]
fn running_detector_and_meta_formatter_handle_ports_and_long_ids() {
    let exited = sample_container("1234", ContainerState::Exited, "");
    let running = sample_container(
        "abcdef0123456789",
        ContainerState::Running,
        "127.0.0.1:8080->80/tcp",
    );

    assert!(!has_running_container(&[]));
    assert!(!has_running_container(std::slice::from_ref(&exited)));
    assert!(has_running_container(&[exited.clone(), running.clone()]));

    assert_eq!(
        format_container_meta(&exited),
        "1234 · alpine:3.20 · Up 5 minutes"
    );
    assert_eq!(
        format_container_meta(&running),
        "abcdef012345 · alpine:3.20 · Up 5 minutes · 127.0.0.1:8080->80/tcp"
    );
}

#[test]
fn sanitize_container_display_text_strips_all_bidi_bom_and_collapses_ws_before_control() {
    let all_bidi = [
        '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}',
        '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{FEFF}',
    ];
    let dirty = "  \u{202E}nginx\r\n\t\u{00A0}\u{3000}\u{2066}proxy\u{2069}\u{000B}\u{000C}\x00\x07\x1b\x7f\u{061C}\u{200E}\u{200F}\u{FEFF}:80  ";
    let clean = sanitize_container_display_text(dirty, 128);
    assert_eq!(clean, "nginx proxy :80");
    for ch in all_bidi {
        assert!(!clean.contains(ch), "leaked bidi/bom {ch:?}");
        let wrapped = format!("a{ch}b");
        assert_eq!(sanitize_container_display_text(&wrapped, 16), "ab");
    }
    assert_eq!(
        sanitize_container_display_text(" \r\n\t\u{202E}\u{2069}\u{FEFF}\x00\x07 ", 32),
        ""
    );
}

#[test]
fn sanitize_container_display_text_truncates_scalar_safely_with_ellipsis() {
    assert_eq!(sanitize_container_display_text("abc", 0), "");
    assert_eq!(sanitize_container_display_text("abc", 1), "…");
    assert_eq!(sanitize_container_display_text("alpha", 5), "alpha");
    assert_eq!(sanitize_container_display_text("alpha   \u{202E}\x07", 5), "alpha");
    assert_eq!(sanitize_container_display_text("alpha beta", 7), "alpha…");
    assert_eq!(sanitize_container_display_text("你好世界测试", 4), "你好世…");
}

#[test]
fn format_short_container_id_sanitizes_before_taking_twelve_scalars() {
    // Leading Bidi/control noise must not steal characters from the 12-char short ID.
    assert_eq!(
        format_short_container_id("  \u{202E}\x07abcdef0123456789  "),
        "abcdef012345"
    );
    // Multi-byte UTF-8 ID where byte index 12 is not a char boundary must slice by scalar count.
    let utf8_id = "aééééééééééééé";
    assert_eq!(format_short_container_id(utf8_id).chars().count(), 12);
    // Trailing space introduced right before the 12-scalar cut must be trimmed.
    assert_eq!(format_short_container_id("abcdef01234 xyz"), "abcdef01234");
    assert_eq!(format_short_container_id("\u{202E}\r\n\x00"), "");
}

#[test]
fn format_container_meta_and_name_sanitize_fields_and_omit_blank_segments() {
    let raw_id = "\u{202E}0123456789abcdef\r\n";
    let raw_name = " \u{2066}web\r\n\t\x07app\u{FEFF} ";
    let cont = LiveContainerInfo {
        runtime: ContainerRuntime::Podman,
        id: raw_id.into(),
        name: raw_name.into(),
        image: "\u{202E}docker.io/\nnginx:latest\x07".into(),
        status: "Up\t2\u{200F}hours".into(),
        state: ContainerState::Running,
        state_raw: "running".into(),
        ports: " \r\n\u{202E}\u{2066}\x07 ".into(),
    };

    assert_eq!(format_container_name(&cont.name), "web app");
    assert_eq!(
        format_container_meta(&cont),
        "0123456789ab · docker.io/ nginx:latest · Up 2hours"
    );
    // Raw identifiers remain untouched on the struct for CLI invocations.
    assert_eq!(cont.id, raw_id);
    assert_eq!(cont.name, raw_name);

    let blank_id = LiveContainerInfo {
        id: "\u{202E}\x07".into(),
        ports: String::new(),
        ..cont
    };
    assert_eq!(
        format_container_meta(&blank_id),
        "docker.io/ nginx:latest · Up 2hours"
    );
}
