//! End-to-end integration tests exercising the REAL `selandia-shell --ephemeral --socket <path>`
//! GTK4 + Tokio spatial daemon binary, Unix IPC (`Bincode` & `Json` + `SubscribeEvents`),
//! `org.freedesktop.Notifications` D-Bus server on an isolated `dbus-daemon --session`,
//! all `DaemonRequest` & `MonkeyAction` variants, CSS hot-swap zero-warnings, and `SIGTERM` exit `0`.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use selandia_design::all_presets;
use selandia_ipc::{
    DaemonEvent, DaemonRequest, DaemonResponse, IpcClient, MediaCommand, MonkeyAction, OsdPayload,
    PerfMode, ShellSurface, StudioTab, SurfaceAction, WireCodec,
};
use zbus::{Str, Variant};

struct IsolatedDaemonFixture {
    temp_dir: PathBuf,
    socket_path: PathBuf,
    dbus_addr: Option<String>,
    dbus_child: Option<Child>,
    shell_child: Option<Child>,
}

impl IsolatedDaemonFixture {
    async fn spawn_if_display_available() -> Option<Self> {
        if env::var_os("WAYLAND_DISPLAY").is_none() && env::var_os("DISPLAY").is_none() {
            return None;
        }

        let temp_dir = env::temp_dir().join(format!(
            "selandia-shell-e2e-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&temp_dir).unwrap();

        let dbus_sock = temp_dir.join("private-session.sock");
        let dbus_addr_str = format!("unix:path={}", dbus_sock.display());
        let mut dbus_child = Command::new("dbus-daemon")
            .args([
                "--session",
                "--nofork",
                "--nopidfile",
                "--nosyslog",
                &format!("--address={dbus_addr_str}"),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok();

        let dbus_addr = if dbus_child.is_some() {
            for _ in 0..100 {
                if dbus_sock.exists() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            dbus_sock.exists().then_some(dbus_addr_str)
        } else {
            None
        };

        let socket_path = temp_dir.join("selandia-shell.sock");
        let bin = env!("CARGO_BIN_EXE_selandia-shell");

        let mut cmd = Command::new(bin);
        cmd.args([
            "--ephemeral",
            "--socket",
            socket_path.to_str().unwrap(),
        ])
        .env("GSETTINGS_BACKEND", "memory")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

        if let Some(ref addr) = dbus_addr {
            cmd.env("DBUS_SESSION_BUS_ADDRESS", addr);
        }

        let mut shell_child = cmd.spawn().expect("spawn selandia-shell binary");

        // Wait up to 4s for `selandia-shell` GTK4 + Tokio IPC listener to accept Ping
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut ready = false;
        while Instant::now() < deadline {
            if let Ok(Some(status)) = shell_child.try_wait() {
                let mut err_buf = String::new();
                if let Some(mut stderr) = shell_child.stderr.take() {
                    use std::io::Read;
                    let _ = stderr.read_to_string(&mut err_buf);
                }
                panic!(
                    "selandia-shell exited prematurely before socket ready: {status}\nstderr:\n{err_buf}"
                );
            }
            if socket_path.exists()
                && matches!(
                    IpcClient::send_oneshot(&socket_path, DaemonRequest::Ping).await,
                    Ok(DaemonResponse::Pong { .. })
                )
            {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(ready, "selandia-shell failed to respond to Ping within 4s");

        if dbus_addr.is_none()
            && let Some(mut c) = dbus_child.take()
        {
            let _ = c.kill();
            let _ = c.wait();
        }

        Some(Self {
            temp_dir,
            socket_path,
            dbus_addr,
            dbus_child,
            shell_child: Some(shell_child),
        })
    }
}

impl Drop for IsolatedDaemonFixture {
    fn drop(&mut self) {
        if let Some(mut sh) = self.shell_child.take() {
            let _ = sh.kill();
            let _ = sh.wait();
        }
        if let Some(mut db) = self.dbus_child.take() {
            let _ = db.kill();
            let _ = db.wait();
        }
        let _ = fs::remove_dir_all(&self.temp_dir);
    }
}

#[test]
fn cli_self_test_and_version_succeed() {
    let bin = env!("CARGO_BIN_EXE_selandia-shell");

    let ver = Command::new(bin).arg("--version").output().unwrap();
    assert!(ver.status.success());
    let stdout = String::from_utf8_lossy(&ver.stdout);
    assert!(stdout.contains("com.selandianyx.Shell"));

    let st = Command::new(bin).arg("--self-test").output().unwrap();
    assert!(
        st.status.success(),
        "self-test stderr: {}",
        String::from_utf8_lossy(&st.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_ephemeral_daemon_handles_all_rpc_dbus_monkey_and_graceful_sigterm() {
    let Some(mut fixture) = IsolatedDaemonFixture::spawn_if_display_available().await else {
        return;
    };

    let mut bincode_client =
        IpcClient::connect_with_codec(&fixture.socket_path, WireCodec::Bincode)
            .await
            .unwrap();
    let mut json_client = IpcClient::connect_with_codec(&fixture.socket_path, WireCodec::Json)
        .await
        .unwrap();

    // Subscribe to live DaemonEvents over JSON framing
    let mut ev_stream = IpcClient::connect_with_codec(&fixture.socket_path, WireCodec::Json)
        .await
        .unwrap()
        .subscribe_events()
        .await
        .unwrap();

    // 1. Exercise core surface & hardware RPCs across both Bincode and JSON codecs
    for req in [
        DaemonRequest::Launcher,
        DaemonRequest::Clipboard,
        DaemonRequest::QuickDeck,
        DaemonRequest::Studio(Some(StudioTab::VisualThemes)),
        DaemonRequest::Notifications,
        DaemonRequest::PowerMenu,
        DaemonRequest::BarToggle,
        DaemonRequest::BarToggle,
        DaemonRequest::PerfCycle,
        DaemonRequest::PerfSet {
            mode: PerfMode::Gaming,
        },
        DaemonRequest::PerfToggleAuto,
        DaemonRequest::IdleToggle,
        DaemonRequest::VolumeStep { delta: 5 },
        DaemonRequest::VolumeMuteToggle,
        DaemonRequest::MicMuteToggle,
        DaemonRequest::BrightnessStep { delta: -10 },
        DaemonRequest::MediaControl {
            command: MediaCommand::PlayPause,
        },
        DaemonRequest::WallpaperCycle,
        DaemonRequest::LockSession,
    ] {
        let resp = bincode_client.call(req).await.unwrap();
        assert!(
            !matches!(resp, DaemonResponse::Error { .. }),
            "unexpected RPC error: {resp:?}"
        );
    }

    // Verify live event push arrived
    let pushed = tokio::time::timeout(Duration::from_secs(1), ev_stream.next_event())
        .await
        .expect("event push timeout")
        .unwrap();
    assert!(matches!(pushed, Some(DaemonEvent::SurfaceVisibilityChanged { .. })));

    // 2. Verify InspectTree reports real GTK4 widget counts > 0 when surfaces are open
    let tree = match json_client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::InspectTree))
        .await
        .unwrap()
    {
        DaemonResponse::MonkeyReport(r) => r,
        other => panic!("expected MonkeyReport, got {other:?}"),
    };
    assert!(tree.ok, "warnings: {:?}", tree.warnings);
    assert!(tree.widget_count >= 50, "widget_count={}", tree.widget_count);
    assert!(tree.mapped_surfaces.contains(&"selandia-rail".to_string()));

    // 3. Exercise D-Bus `org.freedesktop.Notifications` on isolated private bus
    if let Some(ref addr) = fixture.dbus_addr {
        // Wait briefly for zbus name registration on private session bus
        tokio::time::sleep(Duration::from_millis(80)).await;
        let conn = zbus::connection::Builder::address(addr.as_str())
            .build()
            .await
            .unwrap();

        let caps_reply = conn
            .call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "GetCapabilities",
                &(),
            )
            .await
            .unwrap();
        let caps: Vec<String> = caps_reply.body().deserialize().unwrap();
        assert!(caps.contains(&"actions".to_string()));

        // Send toxic broken Pango markup + wrong Variant type urgency
        let mut hints: HashMap<&str, Variant<'_>> = HashMap::new();
        hints.insert("urgency", Variant::Str(Str::from_static("critical")));
        let notify_reply = conn
            .call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "Notify",
                &(
                    "e2e-test",
                    0u32,
                    "dialog-information-symbolic",
                    "<b>Broken <& Markup 夜序测试",
                    "<span bad='1'>Unclosed body &amp; CJK",
                    vec!["default", "打开"],
                    hints,
                    2000i32,
                ),
            )
            .await
            .unwrap();
        let assigned_id: u32 = notify_reply.body().deserialize().unwrap();
        assert!(assigned_id >= 1);

        let _ = conn
            .call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "CloseNotification",
                &(assigned_id,),
            )
            .await
            .unwrap();
    }

    // 4. Exercise MonkeyProbe ClipboardInject (corrupt PNG + secret + valid UTF-8), OSD non-focus-steal, and all 12 theme hot-swaps
    for (mime, bytes) in [
        ("image/png", b"\x89PNG\r\n\x1a\ncorrupt".to_vec()),
        ("x-kde-passwordManagerHint", b"secret".to_vec()),
        ("text/plain;charset=utf-8", b"#39C5BB".to_vec()),
    ] {
        let rep = bincode_client
            .call(DaemonRequest::MonkeyProbe(MonkeyAction::ClipboardInject {
                mime_type: mime.to_string(),
                payload: bytes,
            }))
            .await
            .unwrap();
        assert!(matches!(rep, DaemonResponse::MonkeyReport(r) if r.ok && r.warnings.is_empty()));
    }

    let _ = bincode_client
        .call(DaemonRequest::Osd(OsdPayload::Custom {
            icon: "color-swatch:#39C5BB".to_string(),
            label: "#39C5BB".to_string(),
            progress: Some(0.75),
        }))
        .await
        .unwrap();

    for preset in all_presets() {
        for dark in [true, false] {
            let rep = json_client
                .call(DaemonRequest::MonkeyProbe(MonkeyAction::ThemeCycleStep {
                    preset_id: preset.id.to_string(),
                    dark,
                }))
                .await
                .unwrap();
            match rep {
                DaemonResponse::MonkeyReport(r) => {
                    assert!(
                        r.ok && r.warnings.is_empty(),
                        "CSS warning on {} dark={dark}: {:?}",
                        preset.id,
                        r.warnings
                    );
                }
                other => panic!("unexpected ThemeCycleStep response: {other:?}"),
            }
        }
    }

    // Close all interactive surfaces and verify convergence
    for s in [
        ShellSurface::Launcher,
        ShellSurface::Clipboard,
        ShellSurface::QuickDeck,
        ShellSurface::Studio(None),
        ShellSurface::Notifications,
        ShellSurface::PowerMenu,
    ] {
        let _ = bincode_client
            .call(DaemonRequest::Surface {
                surface: s,
                action: SurfaceAction::Close,
            })
            .await
            .unwrap();
    }
    let snap = match bincode_client
        .call(DaemonRequest::GetStateSnapshot)
        .await
        .unwrap()
    {
        DaemonResponse::StateSnapshot(s) => *s,
        other => panic!("expected StateSnapshot, got {other:?}"),
    };
    assert!(snap.open_surfaces.is_empty(), "open={:?}", snap.open_surfaces);

    drop(bincode_client);
    drop(json_client);
    drop(ev_stream);

    // 5. Verify graceful `SIGTERM` exits with status `0` and cleans up socket!
    let mut shell_proc = fixture.shell_child.take().unwrap();
    unsafe {
        libc::kill(shell_proc.id() as i32, libc::SIGTERM);
    }
    let status = tokio::task::spawn_blocking(move || shell_proc.wait().unwrap())
        .await
        .unwrap();
    assert!(
        status.success(),
        "expected exit code 0 on SIGTERM, got {status}"
    );
    assert!(
        !fixture.socket_path.exists(),
        "socket path should be unlinked on clean shutdown"
    );
}
