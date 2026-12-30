//! Private ScreenCast broker for tools/check-portal-recording.sh. Only a
//! synthetic stream in a fresh mount/network namespace is eligible. The
//! actual D-Bus client, FD transport, encoder and final movie are exercised.

use super::*;
use crate::recorder::{
    RecordArgs, RecordCodecArg, RecordTargetArg, execute_record, run_record_check,
};
use std::{
    env,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};
use zbus::{Connection, connection::Builder, message::Header};

type Options = HashMap<String, OwnedVariant>;

#[derive(Copy, Clone, Default, Debug, PartialEq, Eq)]
enum Mode {
    #[default]
    Window,
    Monitor,
    Wrong,
    Many,
    Cancel,
    NoType,
    InvalidSerial,
    MissingTarget,
    Replaced,
}

#[derive(Default)]
struct State {
    mode: Mode,
    session: String,
    types: u32,
    cursor: u32,
    creates: u32,
    remote: u32,
    closes: u32,
}

#[derive(Default, Clone)]
struct Broker(Arc<Mutex<State>>);

struct Session(Broker, String);
#[zbus::interface(name = "org.freedesktop.portal.Session")]
impl Session {
    fn close(&self) {
        let mut state = self.0.0.lock().unwrap();
        if state.session == self.1 {
            state.closes += 1;
        }
    }
}

fn token(opts: &Options, name: &str) -> String {
    String::try_from(opts.get(name).unwrap().clone()).unwrap()
}

async fn respond(
    c: &Connection,
    h: &Header<'_>,
    opts: &Options,
    status: u32,
    values: Options,
) -> OwnedObjectPath {
    let sender = h.sender().unwrap().as_str();
    let path = build_portal_request_path(sender, &token(opts, "handle_token"));
    // Deliberately signal before the method reply. Late subscriptions fail.
    c.emit_signal(
        Some(sender),
        path.as_str(),
        PORTAL_REQUEST_IFACE,
        "Response",
        &(status, values),
    )
    .await
    .unwrap();
    path.try_into().unwrap()
}

#[zbus::interface(name = "org.freedesktop.portal.ScreenCast")]
impl Broker {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        if self.0.lock().unwrap().mode == Mode::Monitor {
            4
        } else {
            6
        }
    }
    #[zbus(property)]
    fn available_source_types(&self) -> u32 {
        7
    }
    #[zbus(property)]
    fn available_cursor_modes(&self) -> u32 {
        3
    }

    async fn create_session(
        &self,
        opts: Options,
        #[zbus(header)] h: Header<'_>,
        #[zbus(connection)] c: &Connection,
    ) -> OwnedObjectPath {
        let path = build_portal_request_path(
            h.sender().unwrap().as_str(),
            &token(&opts, "session_handle_token"),
        )
        .replacen("/request/", "/session/", 1);
        {
            let mut s = self.0.lock().unwrap();
            s.creates += 1;
            s.session = path.clone();
        }
        c.object_server()
            .at(path.as_str(), Session(self.clone(), path.clone()))
            .await
            .unwrap();
        let out = Options::from([(
            "session_handle".into(),
            Variant::from(path).try_to_owned().unwrap(),
        )]);
        respond(c, &h, &opts, 0, out).await
    }

    async fn select_sources(
        &self,
        session: OwnedObjectPath,
        opts: Options,
        #[zbus(header)] h: Header<'_>,
        #[zbus(connection)] c: &Connection,
    ) -> OwnedObjectPath {
        {
            let mut s = self.0.lock().unwrap();
            assert_eq!(s.session, session.as_str());
            assert!(!bool::try_from(opts["multiple"].clone()).unwrap());
            assert!(!opts.contains_key("restore_token") && !opts.contains_key("persist_mode"));
            s.types = u32::try_from(opts["types"].clone()).unwrap();
            s.cursor = u32::try_from(opts["cursor_mode"].clone()).unwrap();
        }
        respond(c, &h, &opts, 0, Options::new()).await
    }

    async fn start(
        &self,
        session: OwnedObjectPath,
        parent: &str,
        opts: Options,
        #[zbus(header)] h: Header<'_>,
        #[zbus(connection)] c: &Connection,
    ) -> OwnedObjectPath {
        let mode = self.0.lock().unwrap().mode;
        assert_eq!(session.as_str(), self.0.lock().unwrap().session);
        assert!(parent.is_empty());
        let id = env::var("TEST_NODE").unwrap().parse::<u32>().unwrap();
        let serial = env::var("TEST_SERIAL").unwrap().parse::<u64>().unwrap();
        let mut props = Options::new();
        if mode != Mode::NoType {
            let kind = if matches!(mode, Mode::Wrong | Mode::Monitor) {
                1u32
            } else {
                2
            };
            props.insert("source_type".into(), kind.into());
        }
        if mode != Mode::Monitor {
            props.insert(
                "pipewire-serial".into(),
                if mode == Mode::InvalidSerial {
                    0u64
                } else if mode == Mode::MissingTarget {
                    serial + 100_000
                } else {
                    serial
                }
                .into(),
            );
        }
        // Omit size on one path. The actual size is negotiated, never
        // assumed to be the portal's logical dimensions.
        if mode == Mode::Window {
            props.insert(
                "size".into(),
                Variant::from((160_i32, 120_i32)).try_to_owned().unwrap(),
            );
        }
        let streams = vec![(id, props); if mode == Mode::Many { 2 } else { 1 }];
        let out = Options::from([(
            "streams".into(),
            Variant::from(streams).try_to_owned().unwrap(),
        )]);
        respond(c, &h, &opts, u32::from(mode == Mode::Cancel), out).await
    }

    #[zbus(name = "OpenPipeWireRemote")]
    async fn open_pipewire_remote(
        &self,
        session: OwnedObjectPath,
        opts: Options,
        #[zbus(connection)] c: &Connection,
    ) -> OwnedFd {
        assert!(opts.is_empty());
        let mode = {
            let mut s = self.0.lock().unwrap();
            assert_eq!(session.as_str(), s.session);
            s.remote += 1;
            s.mode
        };
        let c = c.clone();
        let _end = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(940)).await;
            if mode == Mode::Replaced {
                assert!(c.release_name(PORTAL_BUS_NAME).await.unwrap());
            } else {
                c.emit_signal(
                    None::<()>,
                    session.as_str(),
                    "org.freedesktop.portal.Session",
                    "Closed",
                    &(Options::new(),),
                )
                .await
                .unwrap();
            }
        });
        let fd = UnixStream::connect(
            PathBuf::from(env::var_os("XDG_RUNTIME_DIR").unwrap()).join("pipewire-0"),
        )
        .unwrap();
        OwnedFd::from(std::os::fd::OwnedFd::from(fd))
    }
}

#[test]
#[ignore = "requires the dedicated private portal and media session"]
fn authorized_video() {
    let root = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").unwrap());
    assert_eq!(
        env::var("ND_PRIVATE_RECORD_TEST").as_deref(),
        Ok("synthetic")
    );
    assert_ne!(
        env::var_os("OUTER_NET").unwrap(),
        std::fs::read_link("/proc/self/ns/net").unwrap()
    );
    assert!(!Path::new("/dev/dri").exists() && !Path::new("/dev/video0").exists());
    assert_eq!(
        env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(),
        format!("unix:path={}/bus", root.display())
    );
    assert!(env::var_os("WAYLAND_DISPLAY").is_none() && env::var_os("DISPLAY").is_none());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let broker = Broker::default();
    let _service = runtime.block_on(async {
        Builder::session()
            .name(PORTAL_BUS_NAME)
            .serve_at(PORTAL_OBJECT_PATH, broker.clone())
            .build()
            .await
            .unwrap()
    });
    crate::recorder::preflight::tests::real_blank_frame();
    let caps = run_record_check(RecordCodecArg::H264);
    assert!(
        caps.portal_window_available
            && caps.portal_recording_available
            && caps.available_source_types == 3
    );
    assert_eq!(broker.0.lock().unwrap().creates, 0);
    for mode in [
        Mode::Wrong,
        Mode::Many,
        Mode::Cancel,
        Mode::NoType,
        Mode::InvalidSerial,
        Mode::MissingTarget,
        Mode::Window,
        Mode::Monitor,
        Mode::Replaced,
    ] {
        *broker.0.lock().unwrap() = State {
            mode,
            ..Default::default()
        };
        let movie = root.join(format!("{mode:?}.mp4"));
        let window = mode != Mode::Monitor;
        let args = RecordArgs {
            target: if window {
                RecordTargetArg::FocusedWindow
            } else {
                RecordTargetArg::Portal
            },
            fps: 25,
            codec: RecordCodecArg::H264,
            include_desktop_audio: false,
            show_cursor: window,
            output: Some(movie.clone()),
            ..Default::default()
        };
        let start = Instant::now();
        let result = execute_record(&args);
        let deadline = Instant::now() + Duration::from_secs(1);
        while broker.0.lock().unwrap().closes == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let s = broker.0.lock().unwrap();
        eprintln!("case {mode:?}, remote {} result {result:?}", s.remote);
        assert_eq!(s.creates, 1);
        assert_eq!(s.closes, 1);
        assert_eq!(s.types, if window { 2 } else { 3 });
        assert_eq!(s.cursor, if window { 2 } else { 1 });
        if matches!(mode, Mode::Window | Mode::Monitor | Mode::Replaced) {
            let report = result.unwrap();
            assert_eq!(s.remote, 1);
            assert!(report.frames_written > 2 && report.file_size_bytes > 0 && movie.is_file());
            assert!(start.elapsed() < Duration::from_secs(5));
        } else {
            assert!(result.is_err() && !movie.exists());
            assert_eq!(s.remote, u32::from(mode == Mode::MissingTarget));
            if mode == Mode::Cancel {
                assert!(matches!(result, Err(CaptureError::Cancelled)));
            }
        }
    }
}
