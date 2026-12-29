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
    assert!(!is_docker_permission_denied(&sock_only));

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

        assert_ne!(none_inst, none_inst_ro);
        for msg in [
            probing,
            none_inst,
            none_inst_ro,
            perm,
            daemon_down,
            none_found,
        ] {
            assert_eq!(
                validate_single_language_copy(loc, msg),
                Ok(()),
                "empty message violated {loc:?}: {msg:?}"
            );
        }
        assert!(!perm.contains("/var/run/"));
        assert!(!perm.contains("docker group"));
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
    assert_eq!(
        sanitize_container_display_text("alpha   \u{202E}\x07", 5),
        "alpha"
    );
    assert_eq!(sanitize_container_display_text("alpha beta", 7), "alpha…");
    assert_eq!(
        sanitize_container_display_text("你好世界测试", 4),
        "你好世…"
    );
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

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const MAX_SCAN_BYTES: usize = 64 * 1024;

fn all_65_c0_c1_controls() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for cp in 0x00_u32..=0x1F {
        out.push(char::from_u32(cp).unwrap());
    }
    out.push('\u{007F}');
    for cp in 0x80_u32..=0x9F {
        out.push(char::from_u32(cp).unwrap());
    }
    assert_eq!(out.len(), 65);
    out
}

#[test]
fn runtime_chip_states_cover_unreachable_and_uninstalled_precedence() {
    for loc in UiLocale::ALL {
        // Docker uninstalled wins even if daemon_reachable is erroneously true.
        let bad_docker = LiveContainersReport {
            docker_installed: false,
            docker_daemon_reachable: true,
            ..LiveContainersReport::default()
        };
        let (dk, dt) = docker_chip_state(&bad_docker, loc);
        assert_eq!(dk, BadgeKind::Neutral);
        assert_eq!(validate_single_language_copy(loc, dt), Ok(()));

        // Podman uninstalled ignores `probed = false` and `podman_reachable = true`.
        let bad_podman = LiveContainersReport {
            podman_installed: false,
            podman_reachable: true,
            ..LiveContainersReport::default()
        };
        let (pk_unprobed, pt_unprobed) = podman_chip_state(&bad_podman, false, loc);
        let (pk_probed, pt_probed) = podman_chip_state(&bad_podman, true, loc);
        assert_eq!((pk_unprobed, pt_unprobed), (pk_probed, pt_probed));
        assert_eq!(pk_probed, BadgeKind::Neutral);
        assert_eq!(validate_single_language_copy(loc, pt_probed), Ok(()));

        // Installed Podman with `probed = false` always reports probing even if reachable.
        let podman_ready = LiveContainersReport {
            podman_installed: true,
            podman_reachable: true,
            ..LiveContainersReport::default()
        };
        let (pk_wait, pt_wait) = podman_chip_state(&podman_ready, false, loc);
        let (pk_ok, pt_ok) = podman_chip_state(&podman_ready, true, loc);
        assert_eq!(pk_wait, BadgeKind::Neutral);
        assert_eq!(pk_ok, BadgeKind::Ok);
        assert_ne!(pt_wait, pt_ok);
        assert_eq!(validate_single_language_copy(loc, pt_wait), Ok(()));
        assert_eq!(validate_single_language_copy(loc, pt_ok), Ok(()));
    }
}

#[test]
fn empty_containers_message_precedence_and_permission_edge_cases() {
    let empty_err = LiveContainersReport {
        docker_installed: true,
        docker_error: Some(String::new()),
        ..LiveContainersReport::default()
    };
    assert!(!is_docker_permission_denied(
        &LiveContainersReport::default()
    ));
    assert!(!is_docker_permission_denied(&empty_err));

    let upper_perm = LiveContainersReport {
        docker_installed: true,
        docker_error: Some("\u{202E}PERMISSION DENIED\x07".into()),
        ..LiveContainersReport::default()
    };
    assert!(is_docker_permission_denied(&upper_perm));

    // Missing socket / daemon-stopped messages mentioning `docker.sock` are not permission denied.
    let missing_sock = LiveContainersReport {
        docker_installed: true,
        docker_error: Some("dial unix /var/run/docker.sock: no such file or directory".into()),
        ..LiveContainersReport::default()
    };
    assert!(!is_docker_permission_denied(&missing_sock));

    let eacces_err = LiveContainersReport {
        docker_installed: true,
        docker_error: Some("connect unix /var/run/docker.sock: EACCES".into()),
        ..LiveContainersReport::default()
    };
    assert!(is_docker_permission_denied(&eacces_err));

    let docker_down_podman_up = LiveContainersReport {
        docker_installed: true,
        docker_daemon_reachable: false,
        podman_installed: true,
        podman_reachable: true,
        ..LiveContainersReport::default()
    };
    let docker_perm_podman_up = LiveContainersReport {
        docker_installed: true,
        docker_daemon_reachable: false,
        podman_installed: true,
        podman_reachable: true,
        docker_error: Some("Permission denied".into()),
        ..LiveContainersReport::default()
    };
    let podman_only_down = LiveContainersReport {
        docker_installed: false,
        podman_installed: true,
        podman_reachable: false,
        ..LiveContainersReport::default()
    };
    let perm_no_docker = LiveContainersReport {
        docker_installed: false,
        podman_installed: true,
        podman_reachable: true,
        docker_error: Some("Permission Denied".into()),
        ..LiveContainersReport::default()
    };
    let perm_neither = LiveContainersReport {
        docker_installed: false,
        podman_installed: false,
        docker_error: Some("Permission Denied".into()),
        ..LiveContainersReport::default()
    };
    assert!(!is_docker_permission_denied(&perm_no_docker));
    assert!(!is_docker_permission_denied(&perm_neither));

    for loc in UiLocale::ALL {
        let probing = empty_containers_message(&upper_perm, false, false, loc);
        let perm_ro = empty_containers_message(&upper_perm, false, true, loc);
        assert_ne!(probing, perm_ro);

        let none_inst =
            empty_containers_message(&LiveContainersReport::default(), true, false, loc);
        let daemon_down = empty_containers_message(&missing_sock, true, false, loc);
        let generic_podman_up = empty_containers_message(&docker_down_podman_up, true, false, loc);
        let perm_ignored_when_podman_up =
            empty_containers_message(&docker_perm_podman_up, true, false, loc);
        let perm_ignored_no_docker = empty_containers_message(&perm_no_docker, true, false, loc);
        let stale_perm_neither = empty_containers_message(&perm_neither, true, false, loc);
        let podman_down = empty_containers_message(&podman_only_down, true, false, loc);

        assert_eq!(stale_perm_neither, none_inst);
        assert_eq!(perm_ignored_no_docker, generic_podman_up);
        assert_eq!(perm_ignored_when_podman_up, generic_podman_up);
        assert_ne!(podman_down, generic_podman_up);
        assert_ne!(podman_down, daemon_down);
        assert_ne!(podman_down, none_inst);
        assert_ne!(daemon_down, perm_ro);
        assert_eq!(
            validate_single_language_copy(loc, generic_podman_up),
            Ok(())
        );
        assert_eq!(validate_single_language_copy(loc, podman_down), Ok(()));
        assert_eq!(validate_single_language_copy(loc, daemon_down), Ok(()));
        assert_eq!(validate_single_language_copy(loc, none_inst), Ok(()));
    }
}

#[test]
fn has_running_container_handles_all_states_and_mixed_lists() {
    let paused = sample_container("p1", ContainerState::Paused, "");
    let exited = sample_container("e1", ContainerState::Exited, "");
    let other = sample_container("o1", ContainerState::Other, "");
    let running = sample_container("r1", ContainerState::Running, "");

    assert!(!has_running_container(std::slice::from_ref(&paused)));
    assert!(!has_running_container(std::slice::from_ref(&exited)));
    assert!(!has_running_container(std::slice::from_ref(&other)));
    assert!(!has_running_container(&[
        paused.clone(),
        exited.clone(),
        other.clone()
    ]));
    assert!(has_running_container(&[paused, exited, other, running]));
}

#[test]
fn sanitize_strips_all_17_bidi_all_65_controls_and_all_18_unicode_ws() {
    // All 17 Bidi/invisible format chars (including ZWSP/ZWNJ/ZWJ/WJ missed previously).
    let mut all_bidi_dirty = String::from("a");
    for ch in ALL_17_BIDI_CHARS {
        all_bidi_dirty.push(ch);
        assert_eq!(
            sanitize_container_display_text(&format!("x{ch}y"), 16),
            "xy"
        );
    }
    all_bidi_dirty.push('b');
    assert_eq!(sanitize_container_display_text(&all_bidi_dirty, 32), "ab");

    // All 65 C0+C1 controls, tested both without ESC and with ANSI CSI present.
    let mut ws_ctrl_count = 0_usize;
    let mut non_ws_ctrl_count = 0_usize;
    for ch in all_65_c0_c1_controls() {
        let plain = format!("a{ch}b");
        let with_ansi = format!("a\x1b[31m{ch}\x1b[0mb");
        let clean_plain = sanitize_container_display_text(&plain, 32);
        let clean_ansi = sanitize_container_display_text(&with_ansi, 32);
        assert!(!clean_plain.contains(ch), "leaked control {ch:?} in plain");
        assert!(!clean_ansi.contains(ch), "leaked control {ch:?} in ansi");
        if ch.is_whitespace() {
            assert_eq!(clean_plain, "a b", "ws ctrl {ch:?}");
            assert_eq!(clean_ansi, "a b", "ws ctrl+ansi {ch:?}");
            ws_ctrl_count += 1;
        } else {
            assert_eq!(clean_plain, "ab", "non-ws ctrl {ch:?}");
            non_ws_ctrl_count += 1;
        }
    }
    assert_eq!((ws_ctrl_count, non_ws_ctrl_count), (6, 59));

    // ANSI CSI, unterminated CSI, OSC (BEL & ST), DCS/APC/PM/SOS, and standalone ESC.
    assert_eq!(
        sanitize_container_display_text("\x1b[31;1mred\x1b[0m", 32),
        "red"
    );
    assert_eq!(sanitize_container_display_text("pre\x1b[31", 32), "pre");
    assert_eq!(
        sanitize_container_display_text("\x1b]0;title\x07ok", 32),
        "ok"
    );
    assert_eq!(
        sanitize_container_display_text("\x1b]0;title\x1b\\ok", 32),
        "ok"
    );
    assert_eq!(
        sanitize_container_display_text("\x1bPdcs\x1b\\\x1b_apc\x07ok", 32),
        "ok"
    );
    assert_eq!(
        sanitize_container_display_text("\x1b^pm\x07\x1bXsos\x1b\\ok", 32),
        "ok"
    );
    assert_eq!(sanitize_container_display_text("a\x1b7b", 32), "a7b");

    // All 18 non-control Unicode whitespace chars collapse to ASCII space and trim edges.
    for ws in ALL_18_UNICODE_WS {
        assert_eq!(
            sanitize_container_display_text(&format!("{ws}foo{ws}{ws}bar{ws}"), 32),
            "foo bar"
        );
    }
    assert_eq!(
        sanitize_container_display_text("a\u{00A0}\u{202E}\u{200B}\r\n\t\u{3000}b", 32),
        "a b"
    );
}

#[test]
fn sanitize_scan_byte_bound_and_overflow_saturation() {
    // UTF-8 boundary back-off at 64 KiB scan limit with 3-byte CJK and 4-byte emoji.
    let mut cjk_edge = "a".repeat(MAX_SCAN_BYTES - 1);
    cjk_edge.push('中');
    let out_cjk = sanitize_container_display_text(&cjk_edge, 16);
    assert_eq!(out_cjk, format!("{}…", "a".repeat(15)));

    let mut emoji_edge = "a".repeat(MAX_SCAN_BYTES - 2);
    emoji_edge.push('🦀');
    let out_emoji = sanitize_container_display_text(&emoji_edge, 16);
    assert_eq!(out_emoji, format!("{}…", "a".repeat(15)));

    let mut spaces_then_secret = " ".repeat(MAX_SCAN_BYTES);
    spaces_then_secret.push_str("secret");
    assert_eq!(sanitize_container_display_text(&spaces_then_secret, 32), "");

    let mut ansi_edge = "a".repeat(MAX_SCAN_BYTES - 1);
    ansi_edge.push_str("\x1b[31m");
    assert_eq!(sanitize_container_display_text(&ansi_edge, 8), "aaaaaaa…");

    // Saturation check: `max_chars = usize::MAX` must not overflow or over-allocate.
    assert_eq!(
        sanitize_container_display_text("hello world", usize::MAX),
        "hello world"
    );

    // Tight scalar caps with spaces at the cut point.
    assert_eq!(sanitize_container_display_text("a   b", 2), "a…");
    assert_eq!(sanitize_container_display_text("a b", 3), "a b");
    assert_eq!(sanitize_container_display_text("a b c", 4), "a b…");
    assert_eq!(
        sanitize_container_display_text("alpha \u{200B}b", 6),
        "alpha…"
    );
    let emoji_long = "🦀🚀✨🔥🎯💎";
    let emoji_cut = sanitize_container_display_text(emoji_long, 4);
    assert_eq!(emoji_cut, "🦀🚀✨…");
    assert_eq!(emoji_cut.chars().count(), 4);
}

#[test]
fn format_short_id_name_and_meta_cover_caps_and_all_blank_segments() {
    // ID > 64 chars sanitizes to 64 then slices to 12 without ellipsis.
    assert_eq!(format_short_container_id(&"a".repeat(80)), "aaaaaaaaaaaa");
    assert_eq!(
        format_short_container_id(&"中".repeat(14)).chars().count(),
        12
    );
    assert_eq!(
        format_short_container_id("abcdef01234\x1b[31m\x075"),
        "abcdef012345"
    );
    assert_eq!(
        format_short_container_id("abcdef01234\u{00A0}x"),
        "abcdef01234"
    );
    assert_eq!(
        format_short_container_id("\u{200B}\u{2060}\x1b[31m\x00"),
        ""
    );

    // Name cap: 128 exact vs 129 truncated.
    let name_128 = "n".repeat(128);
    let name_129 = "n".repeat(129);
    assert_eq!(format_container_name(&name_128), name_128);
    let name_cut = format_container_name(&name_129);
    assert_eq!(name_cut.chars().count(), 128);
    assert!(name_cut.ends_with('…'));

    // All-blank metadata yields empty string; single segments never emit stray separators.
    let all_blank = LiveContainerInfo {
        runtime: ContainerRuntime::Docker,
        id: "\u{202E}\u{200B}\x07".into(),
        name: String::new(),
        image: " \r\n\u{00A0} ".into(),
        status: "\x1b[31m\x1b[0m".into(),
        state: ContainerState::Exited,
        state_raw: String::new(),
        ports: "\u{FEFF}\t".into(),
    };
    assert_eq!(format_container_meta(&all_blank), "");
    assert_eq!(
        format_container_meta(&LiveContainerInfo {
            id: "deadbeef".into(),
            ..all_blank.clone()
        }),
        "deadbeef"
    );
    assert_eq!(
        format_container_meta(&LiveContainerInfo {
            ports: "8080/tcp".into(),
            ..all_blank.clone()
        }),
        "8080/tcp"
    );

    // Per-field scalar caps: image 160, status 120, ports 160.
    let capped = LiveContainerInfo {
        id: "1234567890abcdef".into(),
        image: "i".repeat(161),
        status: "s".repeat(121),
        ports: "p".repeat(161),
        ..all_blank
    };
    let meta = format_container_meta(&capped);
    let parts: Vec<&str> = meta.split(" · ").collect();
    assert_eq!(parts.len(), 4);
    assert_eq!(parts[0], "1234567890ab");
    assert_eq!(parts[1].chars().count(), 160);
    assert!(parts[1].ends_with('…'));
    assert_eq!(parts[2].chars().count(), 120);
    assert!(parts[2].ends_with('…'));
    assert_eq!(parts[3].chars().count(), 160);
    assert!(parts[3].ends_with('…'));
}
