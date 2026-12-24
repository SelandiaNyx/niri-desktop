//! Unit tests for `niridesk-ctl doctor` covering PII redaction, leak auditing, `.tar.gz`
//! bundle integrity, D3cold-safe sysfs topology, CLI parsing, and single-language copy purity.
//!
//! - **Owns**: Synthetic offline tests for `doctor::{redact,collect,archive,mod}`.
//! - **Does NOT own**: Live host mutations or network calls.
//! - **Safety boundary**: All temporary files and directories are cleaned up at test exit.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::UiLocale;
use tar::Archive;

use crate::cli::{CliCommand, DoctorCliArgs, parse_cli, parse_cli_request};

use super::*;

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "niridesk-doctor-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn sample_ctx() -> RedactionContext {
    RedactionContext {
        username: Some("aliceuser".into()),
        home_dir: Some("/home/aliceuser".into()),
        hostname: Some("workstation99".into()),
    }
}

fn sample_report() -> DoctorReport {
    DoctorReport {
        version: "0.2.0".into(),
        redactions_applied: 3,
        topology: DoctorTopology {
            os_pretty_name: "Arch Linux".into(),
            kernel_release: "6.14.2-zen1-1-zen".into(),
            arch: "x86_64".into(),
            mem_total_mib: 32768,
            mem_available_mib: 24576,
            zram_active: true,
            cpu_model: "Sample CPU".into(),
            cpu_online: "0-15".into(),
            cpu_core_list: Some("0-7".into()),
            cpu_atom_list: Some("8-15".into()),
            cpu_lowpower_list: None,
            scaling_governor: Some("powersave".into()),
            sched_ext_state: "enabled".into(),
            sched_ext_ops: Some("lavd".into()),
            gpus: vec![
                DoctorGpuEntry {
                    card: "card0".into(),
                    vendor_id: "0x8086".into(),
                    device_id: "0x7d55".into(),
                    driver: "xe".into(),
                    runtime_status: "active".into(),
                    connected_connectors: Some(1),
                },
                DoctorGpuEntry {
                    card: "card1".into(),
                    vendor_id: "0x1002".into(),
                    device_id: "0x744c".into(),
                    driver: "amdgpu".into(),
                    runtime_status: "suspended".into(),
                    connected_connectors: None,
                },
            ],
        },
        niri_validate: NiriValidateResult {
            status: "ok".into(),
            config_path: "/home/aliceuser/.config/niri/config.kdl".into(),
            ok: true,
            output: "config is valid".into(),
        },
        units: vec![DoctorUnitStatus {
            id: "niridesk-shell.service".into(),
            load_state: "loaded".into(),
            active_state: "active".into(),
            sub_state: "running".into(),
            result: "success".into(),
            n_restarts: 0,
            memory_current_bytes: Some(96 * 1024 * 1024),
        }],
        shell: DoctorShellProbe {
            reachable: true,
            error: None,
            ipc_rtt_us: Some(115),
            uptime_ms: Some(12345),
            rail_visible: Some(true),
            rail_edge: Some("left".into()),
            rail_style: Some("floating_islands".into()),
            rail_show_telemetry: Some(true),
            open_surfaces: vec![],
            perf_mode: Some("balanced".into()),
            perf_auto: Some(true),
            idle_inhibited: Some(false),
            dnd_enabled: Some(false),
            unread_notifications: Some(0),
            active_theme_preset: Some("niridesk_architectural".into()),
            dark_mode: Some(true),
            locale: Some("zh_CN".into()),
            recording_active: Some(false),
            tray_item_count: Some(2),
            running_window_count: Some(3),
            active_cast_count: Some(0),
            active_cast_dynamic: Some(false),
            overview_open: Some(false),
        },
        stage: DoctorStageProbe {
            reachable: true,
            error: None,
            ipc_rtt_us: Some(92),
            role: Some("full".into()),
            bound_render_node: Some("/dev/dri/renderD129".into()),
            main_device_matches: Some(true),
            swap_interval: Some(0),
            wallpaper_visible: Some(true),
            rail_visible: Some(true),
            rail_style: Some("floating_islands".into()),
            dock_edge: Some("left".into()),
            output_scale_120: Some(150),
            output_policy: Some("primary".into()),
            outputs: vec![niridesk_ipc::stage::StageOutputInfo {
                registry_name: 1,
                connector: Some("OUT-1".into()),
                logical_w: 3072,
                logical_h: 1728,
                scale_120: 150,
                refresh_mhz: 160_000,
            }],
        },
        env_audit: DoctorEnvAudit {
            vars: Default::default(),
            niri_socket_set: true,
            dbus_session_set: true,
            binaries: Default::default(),
        },
        journal_included: true,
        journal_warning_lines: 0,
        journal_digest: "aliceuser@workstation99 /home/aliceuser/.config Authorization: Bearer abcdef123456\n".into(),
        checks: vec![
            DoctorCheck {
                id: "niri-config".into(),
                severity: CheckSeverity::Ok,
                detail: "ok".into(),
            },
            DoctorCheck {
                id: "shell-ipc".into(),
                severity: CheckSeverity::Ok,
                detail: "115us".into(),
            },
            DoctorCheck {
                id: "stage-engine".into(),
                severity: CheckSeverity::Ok,
                detail: "92us".into(),
            },
        ],
    }
}

#[test]
fn redact_text_scrubs_pii_and_preserves_pci_bdf_and_semver() {
    let ctx = sample_ctx();
    let sample = "\
user=aliceuser path=/home/aliceuser/src host=workstation99 other=/home/bobsmith/cfg
Authorization: Bearer secret_token_value_99
token=ghp_1234567890abcdefghijklmnop
api_key=sk-abcdefghijklmnop
ssid=\"MyHomeWifi5G\"
serial=SN9876543210 machine-id=0123456789abcdef0123456789abcdef
mac=aa:bb:cc:dd:ee:ff ipv4=192.168.1.42 ipv6=fe80::1ff:fe23:4567:890a
keep pci=0000:03:00.0 usb=1532:00c5 kernel=6.14.2 ver=0.2.0 time=12:34:56
";
    let (redacted, count) = redact_text(sample, &ctx);
    assert!(count >= 10, "expected >= 10 redactions, got {count}");
    for forbidden in [
        "aliceuser",
        "bobsmith",
        "workstation99",
        "secret_token_value_99",
        "ghp_",
        "sk-abcdefghijklmnop",
        "MyHomeWifi5G",
        "SN9876543210",
        "aa:bb:cc:dd:ee:ff",
        "192.168.1.42",
        "fe80::1ff:fe23:4567:890a",
    ] {
        assert!(!redacted.contains(forbidden), "leaked '{forbidden}' in:\n{redacted}");
    }
    for preserved in ["0000:03:00.0", "1532:00c5", "6.14.2", "0.2.0", "12:34:56"] {
        assert!(
            redacted.contains(preserved),
            "expected '{preserved}' preserved in:\n{redacted}"
        );
    }
    assert!(audit_no_pii_leaks(&redacted, &ctx).is_ok());
    assert!(audit_no_pii_leaks("leaked /home/aliceuser/x", &ctx).is_err());
    assert!(audit_no_pii_leaks("leaked ghp_1234567890", &ctx).is_err());
    assert!(audit_no_pii_leaks("Authorization: Bearer rawsecret", &ctx).is_err());
    assert!(audit_no_pii_leaks("Cookie: session_id=abc123; csrftoken=xyz789", &ctx).is_err());
}

#[test]
fn redact_text_scrubs_multi_cookie_and_full_sensitive_headers() {
    let ctx = sample_ctx();
    let sample = "\
Cookie: session_id=abc123; csrftoken=xyz789; theme=dark
Set-Cookie: sid=secret999; Path=/; HttpOnly
Proxy-Authorization: Basic dXNlcjpwYXNz
X-Api-Key: secret_val_42
X-Auth-Token: token_val_99
";
    let (redacted, count) = redact_text(sample, &ctx);
    assert!(count >= 5, "expected >= 5 header redactions, got {count}");
    for leaked in [
        "abc123",
        "csrftoken",
        "xyz789",
        "theme=dark",
        "secret999",
        "HttpOnly",
        "dXNlcjpwYXNz",
        "secret_val_42",
        "token_val_99",
    ] {
        assert!(
            !redacted.contains(leaked),
            "sensitive header segment '{leaked}' leaked in:\n{redacted}"
        );
    }
    assert!(audit_no_pii_leaks(&redacted, &ctx).is_ok());
}

#[test]
fn write_doctor_bundle_creates_normalized_0600_tar_gz_and_rejects_symlinks() {
    let dir = temp_dir("bundle");
    let ctx = sample_ctx();
    let report = sample_report();
    let out_path = dir.join("support.tar.gz");

    let outcome = write_doctor_bundle(&out_path, &report, &ctx).unwrap();
    assert_eq!(outcome.entries, 9);
    assert!(outcome.bytes > 0);
    let mode = fs::metadata(&out_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "bundle archive must be 0600");

    let gz = GzDecoder::new(File::open(&out_path).unwrap());
    let mut ar = Archive::new(gz);
    let mut names = BTreeSet::new();
    for entry in ar.entries().unwrap() {
        let mut entry = entry.unwrap();
        let hdr = entry.header();
        assert_eq!(hdr.uid().unwrap(), 0);
        assert_eq!(hdr.gid().unwrap(), 0);
        assert_eq!(hdr.mtime().unwrap(), 0);
        let name = entry.path().unwrap().to_string_lossy().into_owned();
        let mut body = String::new();
        entry.read_to_string(&mut body).unwrap();
        assert!(audit_no_pii_leaks(&body, &ctx).is_ok(), "PII leaked in {name}");
        if name.ends_with(".json") {
            let _: serde_json::Value = serde_json::from_str(&body)
                .unwrap_or_else(|e| panic!("invalid JSON in {name}: {e}"));
        }
        names.insert(name);
    }
    assert_eq!(names.len(), 9);
    assert!(names.contains("niridesk-doctor/manifest.json"));
    assert!(names.contains("niridesk-doctor/summary.md"));
    assert!(names.contains("niridesk-doctor/stage-snapshot.json"));
    assert!(names.contains("niridesk-doctor/journal-errors.txt"));

    // Symlink target must be rejected cleanly.
    let link_path = dir.join("link.tar.gz");
    symlink(&out_path, &link_path).unwrap();
    assert!(write_doctor_bundle(&link_path, &report, &ctx).is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn probe_topology_in_handles_hybrid_cpu_and_skips_suspended_dgpu_connectors() {
    let dir = temp_dir("topo");
    let sys = dir.join("sys");
    let proc = dir.join("proc");
    let os_rel = dir.join("os-release");
    fs::create_dir_all(sys.join("devices/system/cpu/cpu0/cpufreq")).unwrap();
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
    fs::write(sys.join("devices/system/cpu/cpu0/cpufreq/scaling_governor"), "powersave\n").unwrap();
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

    let dir = temp_dir("stage-probe");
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

    let _ = fs::remove_dir_all(&dir);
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
    assert_eq!(cards, vec!["card0", "card2", "card10"]);
    assert_eq!(topo.gpus[0].connected_connectors, Some(0));
    assert_eq!(
        topo.gpus[1].connected_connectors, None,
        "suspended GPU must never read connector status"
    );
    assert_eq!(topo.gpus[2].connected_connectors, Some(2));

    let _ = fs::remove_dir_all(&root);
}
