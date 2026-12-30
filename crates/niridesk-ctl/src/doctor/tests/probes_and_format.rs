//! Unit tests for `doctor` sysfs topology probes, CLI parsing, single-language output formatting,
//! bounded command collection, stage IPC probing, and check synthesis branches.
//!
//! - **Owns**: Offline mock tests for `doctor::{topology,collect,stage_probe,checks,mod}`.
//! - **Does NOT own**: PII redaction or `.tar.gz` archive integrity tests (see `bundle_and_archive`).
//! - **Safety boundary**: Uses synthetic temp dirs and local Unix sockets cleaned up at test exit.

use std::fs;
use std::path::PathBuf;

use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;

use crate::cli::{CliCommand, DoctorCliArgs, parse_cli, parse_cli_request};

use super::*;

#[test]
fn probe_topology_in_handles_hybrid_cpu_and_skips_suspended_dgpu_connectors() {
    let dir = temp_dir("topo");
    let sys = dir.join("sys");
    let proc = dir.join("proc");
    let os_rel = dir.join("os-release");
    fs::create_dir_all(sys.join("devices/system/cpu/cpufreq/policy6")).unwrap();
    fs::create_dir_all(sys.join("devices/cpu_core")).unwrap();
    fs::create_dir_all(sys.join("devices/cpu_atom")).unwrap();
    fs::create_dir_all(sys.join("kernel/sched_ext/root")).unwrap();
    fs::create_dir_all(sys.join("class/drm/card0/device/power")).unwrap();
    fs::create_dir_all(sys.join("class/drm/card0-DP-1")).unwrap();
    fs::create_dir_all(sys.join("class/drm/card1/device/power")).unwrap();
    fs::create_dir_all(sys.join("class/drm/card1-HDMI-A-1")).unwrap();
    fs::create_dir_all(proc.join("sys/kernel")).unwrap();

    fs::write(&os_rel, "PRETTY_NAME=\"Test Arch\"\n").unwrap();
    fs::write(proc.join("sys/kernel/osrelease"), "6.14.2-zen\n").unwrap();
    fs::write(proc.join("meminfo"), "MemTotal:       32768000 kB\nMemAvailable:   16384000 kB\n").unwrap();
    fs::write(proc.join("swaps"), "Filename Type Size Used Priority\n/dev/zram0 partition 1 0 100\n").unwrap();
    fs::write(proc.join("cpuinfo"), "model name\t: Mock x86_64 Processor\n").unwrap();
    fs::write(sys.join("devices/system/cpu/online"), "0-15\n").unwrap();
    fs::write(sys.join("devices/cpu_core/cpus"), "0-7\n").unwrap();
    fs::write(sys.join("devices/cpu_atom/cpus"), "8-15\n").unwrap();
    fs::write(sys.join("devices/system/cpu/cpufreq/policy6/scaling_governor"), "powersave\n").unwrap();
    fs::write(sys.join("kernel/sched_ext/state"), "enabled\n").unwrap();
    fs::write(sys.join("kernel/sched_ext/root/ops"), "lavd\n").unwrap();

    fs::write(sys.join("class/drm/card0/device/vendor"), "0x8086\n").unwrap();
    fs::write(sys.join("class/drm/card0/device/device"), "0x7d55\n").unwrap();
    fs::write(sys.join("class/drm/card0/device/uevent"), "DRIVER=xe\n").unwrap();
    fs::write(sys.join("class/drm/card0/device/power/runtime_status"), "active\n").unwrap();
    fs::write(sys.join("class/drm/card0-DP-1/status"), "connected\n").unwrap();

    fs::write(sys.join("class/drm/card1/device/vendor"), "0x1002\n").unwrap();
    fs::write(sys.join("class/drm/card1/device/device"), "0x744c\n").unwrap();
    fs::write(sys.join("class/drm/card1/device/uevent"), "DRIVER=amdgpu\n").unwrap();
    fs::write(sys.join("class/drm/card1/device/power/runtime_status"), "suspended\n").unwrap();
    fs::write(sys.join("class/drm/card1-HDMI-A-1/status"), "connected\n").unwrap();

    let topo = probe_topology_in(&sys, &proc, &os_rel);
    assert_eq!(topo.os_pretty_name, "Test Arch");
    assert!(topo.zram_active);
    assert_eq!(topo.scaling_governor.as_deref(), Some("powersave"));
    assert_eq!(topo.cpu_core_list.as_deref(), Some("0-7"));
    assert_eq!(topo.cpu_atom_list.as_deref(), Some("8-15"));
    assert_eq!(topo.sched_ext_ops.as_deref(), Some("lavd"));
    assert_eq!(topo.gpus.len(), 2);
    assert_eq!(topo.gpus[0].connected_connectors, Some(1));
    assert_eq!(topo.gpus[1].connected_connectors, None);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn doctor_cli_parsing_and_single_language_output_pass() {
    assert_eq!(
        parse_cli(["doctor"]).unwrap().command,
        CliCommand::Doctor(DoctorCliArgs::default())
    );
    assert_eq!(
        parse_cli([
            "doctor",
            "--bundle",
            "/tmp/out.tar.gz",
            "--no-journal",
            "--journal-lines",
            "50",
        ])
        .unwrap()
        .command,
        CliCommand::Doctor(DoctorCliArgs {
            bundle_path: Some(PathBuf::from("/tmp/out.tar.gz")),
            bundle_parent: None,
            include_journal: false,
            journal_lines: 50,
        })
    );
    assert!(parse_cli(["doctor", "--bundle="]).is_err());
    assert!(parse_cli(["doctor", "--journal-lines", "0"]).is_err());
    assert!(parse_cli(["doctor", "--journal-lines", "501"]).is_err());
    assert!(parse_cli(["doctor", "--bogus"]).is_err());
    assert!(parse_cli_request(["doctor"]).is_err());

    let report = sample_report();
    let bundle = DoctorBundleOutcome {
        path: "/tmp/out.tar.gz".into(),
        bytes: 2048,
        entries: 9,
        redactions_applied: 5,
    };
    for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
        let rendered = format_doctor_human(&report, Some(&bundle), locale);
        assert!(
            rendered.contains(&bundle.path),
            "doctor output for {locale} must display actual bundle path: {rendered:?}"
        );
        // Strip dynamic runtime kernel release, arch, and bundle path before static copy audit.
        let static_view = rendered
            .replace(&report.topology.kernel_release, "")
            .replace(&report.topology.arch, "")
            .replace(&bundle.path, "");
        assert!(
            validate_single_language_copy(locale, &static_view).is_ok(),
            "doctor output violated {locale}: {rendered:?} -> {:?}",
            validate_single_language_copy(locale, &static_view)
        );
    }
}

#[tokio::test]
async fn run_bounded_cmd_caps_oversized_stdout_without_deadlock() {
    let (ok, out) = collect::run_bounded_cmd(
        "sh",
        &["-c", "head -c 524288 /dev/zero | tr '\\0' 'A'"],
    )
    .await
    .expect("bounded command completes cleanly");
    assert!(ok, "producer must not abort with premature SIGPIPE");
    assert_eq!(out.len(), collect::MAX_DOCTOR_CMD_STREAM_BYTES);
    assert!(out.bytes().all(|b| b == b'A'));
}

#[tokio::test]
async fn probe_stage_ipc_reads_pong_omits_wallpaper_path_and_flags_mismatches() {
    use niridesk_ipc::stage::{StageOutputInfo, StageRailOutputPolicy, StageResponse, StageRole};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    let dir = niridesk_fs::sockets::SocketWorkspace::new().unwrap();
    let sock = dir.join("stage.sock");
    let listener = UnixListener::bind(&sock).unwrap();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (rd, mut wr) = stream.into_split();
        let mut line = String::new();
        let _ = BufReader::new(rd).read_line(&mut line).await.unwrap();
        assert!(line.contains("\"ping\""));
        let pong = StageResponse::Pong {
            pid: 4242,
            role: StageRole::Full,
            bound_render_node: Some("/dev/dri/renderD129".into()),
            main_device_matches: true,
            swap_interval: 0,
            active_wallpaper: Some("/home/aliceuser/private-photo.png".into()),
            window_adjacent: false,
            adaptive_fade: 1.0,
            wallpaper_visible: true,
            rail_visible: true,
            rail_style: "floating_islands".into(),
            dock_edge: "left".into(),
            output_scale_120: 150,
            osd_visible: false,
            tooltip_visible: false,
            output_policy: StageRailOutputPolicy::Primary,
            outputs: vec![StageOutputInfo {
                registry_name: 1,
                connector: Some("OUT-1".into()),
                logical_w: 3072,
                logical_h: 1728,
                scale_120: 150,
                refresh_mhz: 160_000,
            }],
        };
        let mut out = serde_json::to_string(&pong).unwrap();
        out.push('\n');
        wr.write_all(out.as_bytes()).await.unwrap();
    });

    let probe = probe_stage_ipc(&sock).await;
    server.await.unwrap();
    assert!(probe.reachable);
    assert_eq!(probe.role.as_deref(), Some("full"));
    assert_eq!(probe.bound_render_node.as_deref(), Some("/dev/dri/renderD129"));
    assert_eq!(probe.outputs.len(), 1);
    let json = serde_json::to_string(&probe).unwrap();
    assert!(!json.contains("private-photo"));
    assert!(!json.contains("aliceuser"));

    let ok_chk = stage_probe::synthesize_stage_check(&probe);
    assert_eq!(ok_chk.severity, CheckSeverity::Ok);
    assert_eq!(
        stage_probe::synthesize_stage_check(&DoctorStageProbe::default()).detail,
        "offline"
    );
    let mismatch = DoctorStageProbe {
        main_device_matches: Some(false),
        ..probe.clone()
    };
    assert_eq!(stage_probe::synthesize_stage_check(&mismatch).detail, "gpu_mismatch");
    let nonzero_swap = DoctorStageProbe {
        swap_interval: Some(1),
        ..probe
    };
    assert_eq!(
        stage_probe::synthesize_stage_check(&nonzero_swap).detail,
        "swap_interval_nonzero"
    );

}

#[test]
fn probe_topology_sorts_drm_cards_numerically_and_preserves_d3cold_guard() {
    let root = temp_dir("drm-sort");
    let sys = root.join("sys");
    let proc_dir = root.join("proc");
    let drm = sys.join("class/drm");
    fs::create_dir_all(&proc_dir).unwrap();
    let os_rel = root.join("os-release");
    fs::write(&os_rel, "PRETTY_NAME=\"Arch Linux\"\n").unwrap();

    for (card, driver, runtime, connectors) in [
        ("card17", "nouveau", "resuming", vec![("DP-1", "connected")]),
        ("card10", "amdgpu", "active", vec![("HDMI-A-1", "connected"), ("DP-1", "connected")]),
        ("card2", "nvidia", "suspended", vec![("DP-2", "connected")]),
        ("card0", "xe", "active", vec![("eDP-1", "disconnected")]),
    ] {
        let dev = drm.join(card).join("device");
        fs::create_dir_all(dev.join("power")).unwrap();
        fs::write(dev.join("vendor"), "0x8086\n").unwrap();
        fs::write(dev.join("device"), "0x1234\n").unwrap();
        fs::write(dev.join("uevent"), format!("DRIVER={driver}\n")).unwrap();
        fs::write(dev.join("power/runtime_status"), format!("{runtime}\n")).unwrap();
        for (conn, status) in connectors {
            let cdir = drm.join(format!("{card}-{conn}"));
            fs::create_dir_all(&cdir).unwrap();
            fs::write(cdir.join("status"), format!("{status}\n")).unwrap();
        }
    }

    let topo = probe_topology_in(&sys, &proc_dir, &os_rel);
    let cards: Vec<&str> = topo.gpus.iter().map(|g| g.card.as_str()).collect();
    assert_eq!(cards, vec!["card0", "card2", "card10", "card17"]);
    assert_eq!(topo.gpus[0].connected_connectors, Some(0));
    assert_eq!(
        topo.gpus[1].connected_connectors, None,
        "suspended GPU must never read connector status"
    );
    assert_eq!(topo.gpus[2].connected_connectors, Some(2));
    assert_eq!(topo.gpus[3].connected_connectors, None);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn synthesize_checks_all_ok_branches() {
    let report = sample_report();
    let mut env_audit = report.env_audit.clone();
    env_audit
        .vars
        .insert("WAYLAND_DISPLAY".into(), "wayland-1".into());
    let mut units = report.units.clone();
    units.push(DoctorUnitStatus {
        id: "xdg-desktop-portal-gnome.service".into(),
        load_state: "loaded".into(),
        active_state: "active".into(),
        sub_state: "running".into(),
        result: "success".into(),
        n_restarts: 0,
        memory_current_bytes: None,
    });
    let checks = checks::synthesize_checks(
        &report.topology,
        &report.niri_validate,
        &units,
        &report.shell,
        &report.stage,
        &env_audit,
        0,
    );
    let expected = [
        ("niri-config", CheckSeverity::Ok, "ok"),
        ("shell-ipc", CheckSeverity::Ok, "115us"),
        ("stage-engine", CheckSeverity::Ok, "92us"),
        ("systemd-shell", CheckSeverity::Ok, "active"),
        ("screencast-portal", CheckSeverity::Ok, "active"),
        ("gpu-discovery", CheckSeverity::Ok, "2"),
        ("wayland-session", CheckSeverity::Ok, "online"),
        ("journal-warnings", CheckSeverity::Ok, "0"),
    ];
    assert_eq!(checks.len(), expected.len());
    for (chk, (id, sev, detail)) in checks.iter().zip(expected) {
        assert_eq!(chk.id, id);
        assert_eq!(chk.severity, sev, "unexpected severity for {id}");
        assert_eq!(chk.detail, detail, "unexpected detail for {id}");
    }
}

#[test]
fn synthesize_checks_warn_and_fail_branches_including_portal_wlr_and_tool_missing() {
    let report = sample_report();
    fn find_check<'a>(checks: &'a [DoctorCheck], id: &str) -> &'a DoctorCheck {
        checks
            .iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("missing check '{id}'"))
    }

    // Case 1: `niri` missing => Warn (not Fail), portal via wlr => Ok, empty GPUs/offline IPC => Warn.
    let mut empty_topo = report.topology.clone();
    empty_topo.gpus.clear();
    let missing_niri = NiriValidateResult {
        status: "tool_missing".into(),
        config_path: "~/.config/niri/config.kdl".into(),
        ok: false,
        output: String::new(),
    };
    let wlr_only = vec![DoctorUnitStatus {
        id: "xdg-desktop-portal-wlr.service".into(),
        load_state: "loaded".into(),
        active_state: "active".into(),
        sub_state: "running".into(),
        result: "success".into(),
        n_restarts: 0,
        memory_current_bytes: None,
    }];
    let offline_shell = DoctorShellProbe {
        reachable: false,
        ipc_rtt_us: None,
        ..report.shell.clone()
    };
    let offline_stage = DoctorStageProbe::default();
    let no_wayland = DoctorEnvAudit {
        vars: std::collections::BTreeMap::new(),
        niri_socket_set: false,
        dbus_session_set: false,
        binaries: std::collections::BTreeMap::new(),
    };
    let warn_checks = checks::synthesize_checks(
        &empty_topo,
        &missing_niri,
        &wlr_only,
        &offline_shell,
        &offline_stage,
        &no_wayland,
        7,
    );
    assert_eq!(find_check(&warn_checks, "niri-config").severity, CheckSeverity::Warn);
    assert_eq!(find_check(&warn_checks, "niri-config").detail, "tool_missing");
    assert_eq!(find_check(&warn_checks, "shell-ipc").severity, CheckSeverity::Warn);
    assert_eq!(find_check(&warn_checks, "shell-ipc").detail, "offline");
    assert_eq!(find_check(&warn_checks, "stage-engine").severity, CheckSeverity::Warn);
    assert_eq!(find_check(&warn_checks, "stage-engine").detail, "offline");
    assert_eq!(find_check(&warn_checks, "systemd-shell").severity, CheckSeverity::Warn);
    assert_eq!(find_check(&warn_checks, "systemd-shell").detail, "unknown");
    assert_eq!(find_check(&warn_checks, "screencast-portal").severity, CheckSeverity::Ok);
    assert_eq!(find_check(&warn_checks, "screencast-portal").detail, "active");
    assert_eq!(find_check(&warn_checks, "gpu-discovery").severity, CheckSeverity::Warn);
    assert_eq!(find_check(&warn_checks, "gpu-discovery").detail, "0");
    assert_eq!(find_check(&warn_checks, "wayland-session").severity, CheckSeverity::Warn);
    assert_eq!(find_check(&warn_checks, "wayland-session").detail, "headless_or_external");
    assert_eq!(find_check(&warn_checks, "journal-warnings").severity, CheckSeverity::Warn);
    assert_eq!(find_check(&warn_checks, "journal-warnings").detail, "7");

    // Case 2: Invalid Niri config => Fail, inactive units => Warn, socket without WAYLAND_DISPLAY => Warn.
    let invalid_niri = NiriValidateResult {
        status: "invalid".into(),
        config_path: "~/.config/niri/config.kdl".into(),
        ok: false,
        output: "syntax error".into(),
    };
    let inactive_units = vec![DoctorUnitStatus {
        id: "niridesk-shell.service".into(),
        load_state: "loaded".into(),
        active_state: "inactive".into(),
        sub_state: "dead".into(),
        result: "success".into(),
        n_restarts: 1,
        memory_current_bytes: None,
    }];
    let socket_only = DoctorEnvAudit {
        vars: std::collections::BTreeMap::new(),
        niri_socket_set: true,
        dbus_session_set: true,
        binaries: std::collections::BTreeMap::new(),
    };
    let fail_checks = checks::synthesize_checks(
        &report.topology,
        &invalid_niri,
        &inactive_units,
        &report.shell,
        &report.stage,
        &socket_only,
        0,
    );
    assert_eq!(find_check(&fail_checks, "niri-config").severity, CheckSeverity::Fail);
    assert_eq!(find_check(&fail_checks, "niri-config").detail, "invalid");
    assert_eq!(find_check(&fail_checks, "systemd-shell").severity, CheckSeverity::Warn);
    assert_eq!(find_check(&fail_checks, "systemd-shell").detail, "inactive");
    assert_eq!(find_check(&fail_checks, "screencast-portal").severity, CheckSeverity::Warn);
    assert_eq!(find_check(&fail_checks, "screencast-portal").detail, "inactive");
    assert_eq!(find_check(&fail_checks, "wayland-session").severity, CheckSeverity::Warn);
    assert_eq!(find_check(&fail_checks, "wayland-session").detail, "online");
}
