//! Shell integration on a per-test Broadway display and an activation-free
//! session bus. Both use Unix sockets under one exclusive workspace. Do not
//! connect to the parent compositor, the system bus or the user's clipboard.
//! Kill-on-drop covers startup failures and panics as well as normal teardown.

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient};
use niridesk_sys::fs_safe::sockets::SocketWorkspace;
use niridesk_sys::polkit::{read_async_stream_bounded, run_command_output_bounded_sync};
use tokio::process::{Child, Command};
use tokio::time::timeout;
use zbus::address::transport::{Unix, UnixSocket};

const SHELL: &str = env!("CARGO_BIN_EXE_niridesk-shell");

pub(super) fn cli(arg: &str) -> std::process::Output {
    let mut command = std::process::Command::new(SHELL);
    command.arg(arg);
    run_command_output_bounded_sync(command, Duration::from_secs(20), 65536, "shell CLI")
        .expect("bounded shell CLI")
}

pub(super) struct IsolatedDaemonFixture {
    pub socket_path: PathBuf,
    pub dbus_addr: String,
    shell_child: Child,
    dbus_child: Child,
    display_child: Child,
    _workspace: SocketWorkspace,
}

impl IsolatedDaemonFixture {
    pub async fn spawn() -> Self {
        let work = SocketWorkspace::new().expect("private socket workspace");
        let private = work.join(format!("niridesk-probe.{:08x}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&private).unwrap();
        let dbus_sock = private.join("bus");
        // Broadway's HTTP server uses a Unix socket, never a TCP listener.
        // Each private XDG_RUNTIME_DIR has its own display-number namespace.
        let web = work.join("http");
        let mut display_child = Command::new("gtk4-broadwayd")
            .arg("--unixsocket")
            .arg(&web)
            .arg(":7")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", work.path())
            .env("XDG_RUNTIME_DIR", work.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("start private Broadway");
        timeout(Duration::from_secs(3), async {
            while !web.exists() || !work.join("broadway8.socket").exists() {
                assert!(
                    display_child.try_wait().unwrap().is_none(),
                    "private display exited"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("private display sockets");
        let dbus_addr = Unix::new(UnixSocket::File(dbus_sock.clone())).to_string();
        let dbus_config = work.join("session.conf");
        // No servicedir, includes, normal session bus, or host activation.
        fs::write(
            &dbus_config,
            format!(
                r#"<busconfig><type>session</type>
            <listen>{dbus_addr}</listen>
            <auth>EXTERNAL</auth><policy context="default">
            <allow send_destination="*" eavesdrop="true"/>
            <allow eavesdrop="true"/><allow own="*"/>
            </policy></busconfig>"#
            ),
        )
        .unwrap();
        let mut dbus_child = Command::new("dbus-daemon")
            .args(["--nofork", "--nopidfile", "--nosyslog", "--config-file"])
            .arg(&dbus_config)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn isolated dbus-daemon");
        timeout(Duration::from_secs(3), async {
            while !dbus_sock.exists() {
                assert!(
                    dbus_child.try_wait().unwrap().is_none(),
                    "private bus exited"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("private session bus socket");

        let socket_path = work.join("niridesk-shell.sock");
        let mut cmd = Command::new(SHELL);
        for (var, name) in [
            ("HOME", "home"),
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_DATA_HOME", "data"),
            ("XDG_CACHE_HOME", "cache"),
            ("XDG_STATE_HOME", "state"),
        ] {
            let path = work.join(name);
            fs::create_dir(&path).unwrap();
            cmd.env(var, path);
        }
        cmd.args(["--ephemeral", "--socket"])
            .arg(&socket_path)
            .env_remove("NIRI_SOCKET")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("WAYLAND_SOCKET")
            .env_remove("DISPLAY")
            .env("BROADWAY_DISPLAY", ":7")
            .env("GDK_BACKEND", "broadway")
            .env("XDG_RUNTIME_DIR", work.path())
            .env("NIRIDESK_PRIVATE_PROBE", "1")
            .env("GSETTINGS_BACKEND", "memory")
            .env("GTK_A11Y", "none")
            .env("DBUS_SESSION_BUS_ADDRESS", &dbus_addr)
            .env(
                "DBUS_SYSTEM_BUS_ADDRESS",
                Unix::new(UnixSocket::File(work.join("no-system"))).to_string(),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut shell_child = cmd.spawn().expect("spawn ephemeral shell");
        let errors = tokio::spawn(read_async_stream_bounded(
            shell_child.stderr.take().unwrap(),
            16384,
        ));
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            if let Some(status) = shell_child.try_wait().unwrap() {
                let stderr = timeout(Duration::from_millis(300), errors).await;
                panic!("shell exited before Ping ({status}), stderr = {stderr:?}");
            }
            if socket_path.exists()
                && matches!(
                    IpcClient::send_oneshot(&socket_path, DaemonRequest::Ping).await,
                    Ok(DaemonResponse::Pong { .. })
                )
            {
                break;
            }
            assert!(Instant::now() < deadline, "shell did not respond to Ping");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Self {
            display_child,
            socket_path,
            dbus_addr,
            dbus_child,
            shell_child,
            _workspace: work,
        }
    }

    pub async fn terminate(&mut self) {
        let pid = self.shell_child.id().expect("running child");
        // SAFETY: this is our unreaped subprocess. The PID cannot be reused
        // before wait(), even if the child exits in the meantime.
        let sent = unsafe { libc::kill(pid as i32, libc::SIGTERM) };
        assert_eq!(sent, 0);
        let status = timeout(Duration::from_secs(6), self.shell_child.wait())
            .await
            .expect("SIGTERM deadline")
            .unwrap();
        assert!(status.success(), "shell exited unsuccessfully: {status}");
        assert!(
            !self.socket_path.exists(),
            "socket must be removed on clean shutdown"
        );
        let _ = timeout(Duration::from_secs(2), self.dbus_child.kill()).await;
        let _ = timeout(Duration::from_secs(2), self.display_child.kill()).await;
    }
}
