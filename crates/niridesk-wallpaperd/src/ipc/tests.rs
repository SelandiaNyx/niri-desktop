//! Unit tests for `niridesk-wallpaperd` NDJSON IPC protocol, bounded framing, private socket
//! binding, async server loop, and `WallpaperdClient` / `WallpaperdSubscriber`.

use std::collections::HashSet;
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::fd::RawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader, ReadBuf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, mpsc, watch};

use crate::crossfade::{DEFAULT_CROSSFADE_MS, MAX_CROSSFADE_MS};
use crate::fit::{WallpaperFitMode, WallpaperLayer};
use crate::image_decode::MediaKind;

use super::paths_and_types::MAX_IPC_LINE_BYTES;
use super::server::{read_bounded_line, write_ndjson};
use super::{
    BIND_STAGE_SEQ, DEFAULT_SOCKET_FILENAME, DaemonStatus, IpcError, IpcRequest, IpcResponse,
    LoadRequest, OutputStatus, SetFitModeRequest, WallpaperEvent, WallpaperdClient,
    WallpaperdSubscriber, bind_private_socket, default_socket_path, normalize_output_target,
    resolve_default_socket_path, run_ipc_server,
};

type IpcTestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type EventStream = WallpaperdSubscriber;

// Compile-time invariants covering protocol caps, defaults, and socket naming.
const _: () = {
    let name = DEFAULT_SOCKET_FILENAME.as_bytes();
    assert!(name.len() > 5);
    assert!(name[name.len() - 5] == b'.' && name[name.len() - 4] == b's');
    assert!(name[name.len() - 3] == b'o' && name[name.len() - 2] == b'c');
    assert!(name[name.len() - 1] == b'k');
    let mut i = 0;
    while i < name.len() {
        let b = name[i];
        assert!(b != b'/' && b != 0 && b > 0x20 && b < 0x7f);
        i += 1;
    }
    assert!(MAX_IPC_LINE_BYTES == 64 * 1024 && MAX_IPC_LINE_BYTES > name.len());
    assert!(DEFAULT_CROSSFADE_MS > 0 && DEFAULT_CROSSFADE_MS <= MAX_CROSSFADE_MS);
};

/// RAII temporary directory scoped under `std::env::temp_dir()`.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let seq = BIND_STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-wp-ipc-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create RAII temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// RAII non-blocking Unix pipe used to verify `wakeup_fd` notifications.
struct PipePair {
    read_fd: RawFd,
    write_fd: RawFd,
}

impl PipePair {
    fn new() -> io::Result<Self> {
        let mut fds = [0 as RawFd; 2];
        // SAFETY: `fds` is a valid 2-element writable array for `pipe2`.
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { read_fd: fds[0], write_fd: fds[1] })
    }

    fn try_read_byte(&self) -> Option<u8> {
        let mut b = [0_u8; 1];
        // SAFETY: `read_fd` is owned by `self`, and `b` is a valid 1-byte buffer.
        let n = unsafe { libc::read(self.read_fd, b.as_mut_ptr().cast::<libc::c_void>(), 1) };
        (n == 1).then_some(b[0])
    }
}

impl Drop for PipePair {
    fn drop(&mut self) {
        // SAFETY: Both descriptors are uniquely owned by `PipePair` and closed once on drop.
        unsafe {
            let _ = libc::close(self.read_fd);
            let _ = libc::close(self.write_fd);
        }
    }
}

/// `AsyncRead` yielding caller-chosen chunks accurately even when `buf.remaining() < chunk.len()`.
struct ChunkedReader<'a> {
    chunks: &'a [&'a [u8]],
    idx: usize,
    offset: usize,
}

impl AsyncRead for ChunkedReader<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if let Some(chunk) = self.chunks.get(self.idx) {
            let rest = &chunk[self.offset..];
            let n = rest.len().min(buf.remaining());
            buf.put_slice(&rest[..n]);
            self.offset += n;
            if self.offset == chunk.len() {
                self.idx += 1;
                self.offset = 0;
            }
        }
        Poll::Ready(Ok(()))
    }
}

fn sample_daemon_status(socket_path: &str) -> DaemonStatus {
    DaemonStatus {
        pid: 4242,
        version: "0.1.0".to_string(),
        socket_path: socket_path.to_string(),
        headless: true,
        default_hwdec: "auto-safe".to_string(),
        default_layer: WallpaperLayer::Background,
        crossfade_ms: DEFAULT_CROSSFADE_MS,
        outputs: vec![OutputStatus {
            name: "DP-1".to_string(),
            logical_width: 2560,
            logical_height: 1440,
            physical_width: 3840,
            physical_height: 2160,
            scale_120: 180,
            layer: WallpaperLayer::Bottom,
            active_path: Some("/wallpapers/scene.mp4".to_string()),
            media_kind: Some(MediaKind::Video),
            media_width: Some(3840),
            media_height: Some(2160),
            requested_fit_mode: WallpaperFitMode::Auto,
            effective_fit_mode: WallpaperFitMode::Cover,
            paused: false,
            muted: true,
            volume: 35,
            speed: 1.0,
            finite_playback: true,
            requested_hwdec: "auto-safe".to_string(),
            active_hwdec: Some("vaapi".to_string()),
            crossfade_active: false,
            frame_callbacks_active: true,
        }],
    }
}

#[test]
fn ndjson_protocol_round_trips_all_requests_and_video_eof_event() {
    let def = LoadRequest::new("/wallpapers/default.png");
    assert_eq!((def.crossfade_ms, def.output, def.finite_playback), (Some(DEFAULT_CROSSFADE_MS), None, None));

    let requests = [
        IpcRequest::Ping,
        IpcRequest::Status,
        IpcRequest::Subscribe,
        IpcRequest::Shutdown,
        IpcRequest::Load(LoadRequest {
            output: Some("HDMI-A-1".to_string()),
            fit_mode: Some(WallpaperFitMode::Cover),
            finite_playback: Some(true),
            crossfade_ms: Some(300),
            ..LoadRequest::new("/wallpapers/miku.mp4")
        }),
        IpcRequest::SetPaused { paused: true, output: None },
        IpcRequest::SetAudio { muted: Some(true), volume: Some(60), output: Some("HDMI-A-1".to_string()) },
        IpcRequest::SetSpeed { speed: 1.25, output: None },
        IpcRequest::SetFitMode(SetFitModeRequest {
            fit_mode: WallpaperFitMode::Contain,
            align_x: Some(0.0),
            align_y: Some(-0.2),
            zoom: Some(1.1),
            bg_color: Some("#0b0f14".to_string()),
            blur_backdrop: Some(true),
            finite_playback: Some(true),
            output: None,
        }),
        IpcRequest::SetLayer { layer: WallpaperLayer::Bottom, output: None },
    ];
    for req in &requests {
        let line = serde_json::to_string(req).expect("serialize request");
        assert!(!line.contains('\n'));
        assert_eq!(&serde_json::from_str::<IpcRequest>(&line).expect("decode request"), req);
    }

    let eof = WallpaperEvent::VideoEof { output: "HDMI-A-1".into(), path: "/wallpapers/miku.mp4".into() };
    let eof_json = serde_json::to_string(&eof).expect("serialize eof");
    assert_eq!(eof_json, r#"{"event":"video_eof","output":"HDMI-A-1","path":"/wallpapers/miku.mp4"}"#);
    assert_eq!(serde_json::from_str::<WallpaperEvent>(&eof_json).expect("decode eof"), eof);
}

#[test]
fn all_responses_and_events_round_trip_single_line() {
    let responses = [
        IpcResponse::Ok { message: "loaded".into() },
        IpcResponse::Pong { pid: 99, version: "0.1.0".into() },
        IpcResponse::Status(sample_daemon_status("/run/user/1000/niridesk-wallpaperd.sock")),
        IpcResponse::Subscribed,
        IpcResponse::Error { message: "bad input".into() },
    ];
    for resp in &responses {
        let line = serde_json::to_string(resp).expect("serialize response");
        assert!(!line.contains(['\n', '\r']));
        assert_eq!(&serde_json::from_str::<IpcResponse>(&line).expect("decode response"), resp);
    }

    let events = [
        WallpaperEvent::VideoEof { output: "DP-1".into(), path: "/a.mp4".into() },
        WallpaperEvent::MediaLoaded { output: "DP-1".into(), path: "/a.png".into(), kind: MediaKind::Image, width: 1920, height: 1080 },
        WallpaperEvent::MediaError { output: "DP-1".into(), path: "/bad.mp4".into(), error: "decode failed".into() },
        WallpaperEvent::PausedChanged { output: "DP-1".into(), paused: true },
        WallpaperEvent::OutputAdded { output: "eDP-1".into(), logical_width: 1920, logical_height: 1200, physical_width: 2880, physical_height: 1800, scale_120: 180 },
        WallpaperEvent::OutputRemoved { output: "eDP-1".into() },
        WallpaperEvent::ColorFieldUpdated {
            output: "DP-1".into(),
            path: "/a.png".into(),
            seeds_hex: vec!["#112233".into(), "#aabbcc".into()],
            edge_luma_p95_permille: [100, 200, 300, 400],
            mean_luma_permille: 250,
            scene_cut: true,
        },
        WallpaperEvent::ShuttingDown,
    ];
    let mut tags = HashSet::new();
    for event in &events {
        let line = serde_json::to_string(event).expect("serialize event");
        assert!(!line.contains('\n'));
        let val: serde_json::Value = serde_json::from_str(&line).expect("parse value");
        assert!(tags.insert(val["event"].as_str().expect("event tag").to_string()));
        assert_eq!(&serde_json::from_str::<WallpaperEvent>(&line).expect("decode event"), event);
    }
    assert_eq!(tags.len(), events.len());
}

#[test]
fn malformed_ndjson_and_non_finite_floats_behave_safely() {
    for raw in [
        "", "   \t\r  ", "\u{feff}{\"cmd\":\"ping\"}", "{", "[]", "null", "\"ping\"",
        r#"{"cmd":"unknown_command"}"#, r#"{"cmd":"load"}"#,
        r#"{"cmd":"set_paused","paused":"yes"}"#, r#"{"cmd":"set_audio","volume":999}"#,
        r#"{"cmd":"set_audio","volume":-1}"#, r#"{"cmd":"set_speed","speed":"fast"}"#,
        r#"{"cmd":"set_layer","layer":"overlay_invalid"}"#,
        r#"{"cmd":"ping"}{"cmd":"ping"}"#, r#"{"cmd":"ping"} trailing"#,
        r#"{"cmd":"load","path":"/a","crossfade_ms":-5}"#,
    ] {
        assert!(serde_json::from_str::<IpcRequest>(raw).is_err(), "expected error for {raw:?}");
    }
    let deep = format!("{}{}", "[".repeat(256), "]".repeat(256));
    assert!(serde_json::from_str::<IpcRequest>(&deep).is_err());

    // Serde JSON encodes non-finite floats as `null`, decoding back to `None`.
    let non_finite = IpcRequest::Load(LoadRequest {
        align_x: Some(f64::NAN),
        align_y: Some(f64::INFINITY),
        zoom: Some(f64::NEG_INFINITY),
        speed: Some(f64::NAN),
        ..LoadRequest::new("/wallpapers/nan.png")
    });
    let json = serde_json::to_string(&non_finite).expect("serialize non-finite");
    match serde_json::from_str::<IpcRequest>(&json).expect("decode non-finite") {
        IpcRequest::Load(r) => assert_eq!((r.align_x, r.align_y, r.zoom, r.speed), (None, None, None, None)),
        other => panic!("expected Load, got {other:?}"),
    }
}

#[test]
fn load_request_escapes_bidi_control_unicode_whitespace_and_shell_metachars() {
    let hostile = "/wp/a'b\"c;rm -rf /;$(id)`w`&\\p%\n\r\t\0\x1b\u{0085}\u{00a0}\u{2003}\u{200b}\u{202e}4pm.txt\u{2066}";
    let req = IpcRequest::Load(LoadRequest {
        path: hostile.into(),
        output: Some("DP-1\u{202e}\u{2069}\t\u{00a0}".into()),
        fallback_image: Some("/fb/'q' & \"d\"\\end.png".into()),
        ..LoadRequest::new(hostile)
    });
    let line = serde_json::to_string(&req).expect("serialize hostile load");
    assert!(!line.contains(['\n', '\r', '\0']));
    assert_eq!(serde_json::from_str::<IpcRequest>(&line).expect("decode hostile load"), req);
}

#[test]
fn normalize_output_target_and_default_socket_path_invariants() {
    for all_case in [
        None, Some(""), Some("   "), Some("\t\r\n"), Some("\u{00a0}\u{2003}\u{3000}"),
        Some("all"), Some("ALL"), Some("All"), Some(" \u{00a0}aLl\t"), Some("*"), Some(" * "),
    ] {
        assert_eq!(normalize_output_target(all_case), None, "case {all_case:?}");
    }
    assert_eq!(normalize_output_target(Some("  HDMI-A-1\t")), Some("HDMI-A-1".into()));
    assert_eq!(normalize_output_target(Some("all\u{200b}")), Some("all\u{200b}".into()));
    assert_eq!(normalize_output_target(Some("DP-1\u{202e}")), Some("DP-1\u{202e}".into()));

    let resolved = resolve_default_socket_path().expect("resolve socket path");
    let fallback = default_socket_path();
    for p in [resolved, fallback] {
        assert!(!p.starts_with("/tmp"));
        assert_eq!(p.file_name().and_then(|n| n.to_str()), Some(DEFAULT_SOCKET_FILENAME));
    }
}

#[tokio::test]
async fn read_bounded_line_enforces_exact_cap_chunk_boundaries_and_utf8() -> IpcTestResult {
    let mut buf = Vec::new();
    let mut empty = BufReader::new(&[][..]);
    assert_eq!(read_bounded_line(&mut empty, &mut buf).await?, None);

    let mut ws = BufReader::new(" \t\u{00a0}\r\n".as_bytes());
    assert_eq!(read_bounded_line(&mut ws, &mut buf).await?, Some(String::new()));

    // Exact cap with trailing LF and without LF at EOF both succeed.
    let mut exact_lf = vec![b'a'; MAX_IPC_LINE_BYTES - 1];
    exact_lf.push(b'\n');
    let mut r1 = BufReader::new(exact_lf.as_slice());
    assert_eq!(read_bounded_line(&mut r1, &mut buf).await?.unwrap().len(), MAX_IPC_LINE_BYTES - 1);

    let exact_eof = vec![b'b'; MAX_IPC_LINE_BYTES];
    let mut r2 = BufReader::new(exact_eof.as_slice());
    assert_eq!(read_bounded_line(&mut r2, &mut buf).await?.unwrap().len(), MAX_IPC_LINE_BYTES);

    // One byte over cap fails with LineTooLong with or without LF.
    let mut over_lf = vec![b'c'; MAX_IPC_LINE_BYTES];
    over_lf.push(b'\n');
    let mut r3 = BufReader::new(over_lf.as_slice());
    assert!(matches!(read_bounded_line(&mut r3, &mut buf).await, Err(IpcError::LineTooLong)));

    let over_eof = vec![b'd'; MAX_IPC_LINE_BYTES + 1];
    let mut r4 = BufReader::new(over_eof.as_slice());
    assert!(matches!(read_bounded_line(&mut r4, &mut buf).await, Err(IpcError::LineTooLong)));

    // Split across two reads: 65535 + "\n" == 65536 succeeds; 65535 + "x\n" == 65537 fails.
    let prefix = vec![b'e'; MAX_IPC_LINE_BYTES - 1];
    let ok_chunks: [&[u8]; 2] = [&prefix, b"\n"];
    let mut r_ok = BufReader::new(ChunkedReader { chunks: &ok_chunks, idx: 0, offset: 0 });
    assert_eq!(read_bounded_line(&mut r_ok, &mut buf).await?.unwrap().len(), MAX_IPC_LINE_BYTES - 1);

    let err_chunks: [&[u8]; 2] = [&prefix, b"x\n"];
    let mut r_err = BufReader::new(ChunkedReader { chunks: &err_chunks, idx: 0, offset: 0 });
    assert!(matches!(read_bounded_line(&mut r_err, &mut buf).await, Err(IpcError::LineTooLong)));

    // Multi-line buffer preserves trailing lines cleanly.
    let mut multi = BufReader::new(&b"{\"cmd\":\"ping\"}\n{\"cmd\":\"status\"}\n"[..]);
    assert_eq!(read_bounded_line(&mut multi, &mut buf).await?, Some(r#"{"cmd":"ping"}"#.into()));
    assert_eq!(read_bounded_line(&mut multi, &mut buf).await?, Some(r#"{"cmd":"status"}"#.into()));
    assert_eq!(read_bounded_line(&mut multi, &mut buf).await?, None);

    // Invalid UTF-8 bytes are lossily converted to U+FFFD (flagged in report).
    let mut bad_utf8 = BufReader::new(&b"{\"cmd\":\"load\",\"path\":\"/a\xffb\"}\n"[..]);
    assert!(read_bounded_line(&mut bad_utf8, &mut buf).await?.unwrap().contains('\u{fffd}'));
    Ok(())
}

#[tokio::test]
async fn bind_private_socket_refuses_invalid_targets_and_stages_shared_dirs() -> IpcTestResult {
    let tmp = TempDir::new("bind");

    let regular = tmp.path().join("not-a-socket");
    fs::write(&regular, b"keep-me")?;
    assert!(bind_private_socket(&regular).await.is_err());
    assert_eq!(fs::read(&regular)?, b"keep-me");

    let subdir = tmp.path().join("dir-at-sock");
    fs::create_dir(&subdir)?;
    assert!(bind_private_socket(&subdir).await.is_err());
    assert!(subdir.is_dir());

    let fifo = tmp.path().join("pipe-at-sock");
    let fifo_c = CString::new(fifo.to_str().expect("utf8 path"))?;
    // SAFETY: `fifo_c` is a valid NUL-terminated path inside our RAII temp dir.
    assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);
    assert!(bind_private_socket(&fifo).await.is_err());
    assert!(fs::symlink_metadata(&fifo)?.file_type().is_fifo());

    let dangling = tmp.path().join("dangling.sock");
    symlink(tmp.path().join("missing"), &dangling)?;
    assert!(matches!(bind_private_socket(&dangling).await, Err(IpcError::RefusedSymlink(_))));

    let link_file = tmp.path().join("link-file.sock");
    symlink(&regular, &link_file)?;
    assert!(matches!(bind_private_socket(&link_file).await, Err(IpcError::RefusedSymlink(_))));

    // Nested missing parents created `0o700`, socket `0o600`, live rejected, stale reclaimed.
    let nested = tmp.path().join("a/b/wp.sock");
    let live = bind_private_socket(&nested).await?;
    assert_eq!(fs::symlink_metadata(nested.parent().unwrap())?.mode() & 0o777, 0o700);
    assert_eq!(fs::symlink_metadata(&nested)?.mode() & 0o777, 0o600);
    assert!(matches!(bind_private_socket(&nested).await, Err(IpcError::AlreadyRunning(_))));

    let link_live = tmp.path().join("link-live.sock");
    symlink(&nested, &link_live)?;
    assert!(matches!(bind_private_socket(&link_live).await, Err(IpcError::RefusedSymlink(_))));
    drop(live);

    let reclaimed = bind_private_socket(&nested).await?;
    assert!(fs::symlink_metadata(&nested)?.file_type().is_socket());
    drop(reclaimed);

    // Shared `0o755` dir stages bind inside `0o700` temp dir with zero leaked stage dirs.
    let shared = tmp.path().join("shared");
    fs::create_dir(&shared)?;
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o755))?;
    let shared_sock = shared.join("wp.sock");
    let listener = bind_private_socket(&shared_sock).await?;
    let meta = fs::symlink_metadata(&shared_sock)?;
    assert!(meta.file_type().is_socket() && (meta.mode() & 0o777) == 0o600);
    let leaked = fs::read_dir(&shared)?
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".niridesk-wp-bind-"))
        .count();
    assert_eq!(leaked, 0);
    drop(listener);
    Ok(())
}

#[tokio::test]
async fn server_client_round_trips_commands_wakeup_fd_malformed_and_oversize() -> IpcTestResult {
    let tmp = TempDir::new("e2e");
    let sock = tmp.path().join("wp.sock");
    let listener = bind_private_socket(&sock).await?;
    let pipe = PipePair::new()?;
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, _) = broadcast::channel(16);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let server = tokio::spawn(run_ipc_server(listener, sock.clone(), cmd_tx, event_tx, shutdown_rx, Some(pipe.write_fd)));

    let sock_str = sock.to_string_lossy().into_owned();
    let responder = tokio::spawn(async move {
        while let Some(cmd) = cmd_rx.recv().await {
            let reply = match cmd.request {
                IpcRequest::Status => IpcResponse::Status(sample_daemon_status(&sock_str)),
                IpcRequest::Load(r) if r.path == "/fail" => IpcResponse::Error { message: "forced".into() },
                IpcRequest::Load(r) => IpcResponse::Ok { message: format!("loaded {}", r.path) },
                IpcRequest::SetPaused { paused, .. } => IpcResponse::Ok { message: format!("paused={paused}") },
                IpcRequest::SetAudio { muted, volume, .. } => IpcResponse::Ok { message: format!("a={muted:?}/{volume:?}") },
                IpcRequest::SetSpeed { speed, .. } => IpcResponse::Ok { message: format!("speed={speed}") },
                IpcRequest::SetFitMode(r) => IpcResponse::Ok { message: format!("fit={:?}", r.fit_mode) },
                IpcRequest::SetLayer { layer, .. } => IpcResponse::Ok { message: format!("layer={layer:?}") },
                IpcRequest::Shutdown => IpcResponse::Ok { message: "bye".into() },
                other => IpcResponse::Error { message: format!("unexpected {other:?}") },
            };
            let _ = cmd.reply_tx.send(reply);
        }
    });

    let client = WallpaperdClient::new(&sock).with_timeout(Duration::from_secs(2));
    assert_eq!(client.socket_path(), sock.as_path());
    let (pid, ver) = client.ping().await?;
    assert_eq!((pid, ver.as_str()), (std::process::id(), env!("CARGO_PKG_VERSION")));
    assert_eq!(pipe.try_read_byte(), None, "Ping must not trigger wakeup_fd");

    assert_eq!(client.status().await?.outputs.len(), 1);
    assert_eq!(pipe.try_read_byte(), Some(1));
    assert_eq!(client.load(LoadRequest::new("/w.mp4")).await?, "loaded /w.mp4");
    assert_eq!(pipe.try_read_byte(), Some(1));
    assert!(matches!(client.load(LoadRequest::new("/fail")).await, Err(IpcError::DaemonError(m)) if m == "forced"));
    assert_eq!(pipe.try_read_byte(), Some(1));
    assert_eq!(client.set_paused(true, None).await?, "paused=true");
    assert_eq!(pipe.try_read_byte(), Some(1));
    assert_eq!(client.set_audio(Some(false), Some(80), None).await?, "a=Some(false)/Some(80)");
    assert_eq!(pipe.try_read_byte(), Some(1));
    assert_eq!(client.set_speed(1.5, None).await?, "speed=1.5");
    assert_eq!(pipe.try_read_byte(), Some(1));
    assert_eq!(client.set_fit_mode(SetFitModeRequest {
        fit_mode: WallpaperFitMode::Stretch, align_x: None, align_y: None, zoom: None,
        bg_color: None, blur_backdrop: None, finite_playback: None, output: None,
    }).await?, "fit=Stretch");
    assert_eq!(pipe.try_read_byte(), Some(1));
    assert_eq!(client.set_layer(WallpaperLayer::Bottom, None).await?, "layer=Bottom");
    assert_eq!(pipe.try_read_byte(), Some(1));
    assert_eq!(client.shutdown().await?, "bye");
    assert_eq!(pipe.try_read_byte(), Some(1));

    // Empty lines skipped; malformed NDJSON returns Error without closing connection.
    let (rh, mut wh) = UnixStream::connect(&sock).await?.into_split();
    let (mut reader, mut buf) = (BufReader::new(rh), Vec::new());
    wh.write_all(b"\n   \n{bad json}\n{\"cmd\":\"ping\"}\n").await?;
    wh.flush().await?;
    let err_resp: IpcResponse = serde_json::from_str(&read_bounded_line(&mut reader, &mut buf).await?.unwrap())?;
    assert!(matches!(err_resp, IpcResponse::Error { message } if message.contains("invalid NDJSON")));
    let pong_resp: IpcResponse = serde_json::from_str(&read_bounded_line(&mut reader, &mut buf).await?.unwrap())?;
    assert!(matches!(pong_resp, IpcResponse::Pong { .. }));

    // Oversize line (> 64 KiB) returns Error mentioning cap and closes connection.
    let (rh, mut wh) = UnixStream::connect(&sock).await?.into_split();
    let writer = tokio::spawn(async move {
        let mut huge = vec![b'x'; MAX_IPC_LINE_BYTES + 32];
        huge.push(b'\n');
        let _ = wh.write_all(&huge).await;
        let _ = wh.flush().await;
    });
    let (mut reader, mut buf) = (BufReader::new(rh), Vec::new());
    let over_resp: IpcResponse = serde_json::from_str(&read_bounded_line(&mut reader, &mut buf).await?.unwrap())?;
    assert!(matches!(over_resp, IpcResponse::Error { message } if message.contains(&MAX_IPC_LINE_BYTES.to_string())));
    assert_eq!(read_bounded_line(&mut reader, &mut buf).await?, None);
    let _ = writer.await;

    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(2), server).await?;
    responder.abort();
    assert!(!sock.exists());
    Ok(())
}

#[tokio::test]
async fn subscriber_inode_guard_dropped_channels_and_client_errors() -> IpcTestResult {
    // 1. Subscribe streams events and exits with ShuttingDown on shutdown signal.
    let tmp = TempDir::new("sub-misc");
    let sock = tmp.path().join("wp.sock");
    let listener = bind_private_socket(&sock).await?;
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, _) = broadcast::channel(16);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let server = tokio::spawn(run_ipc_server(listener, sock.clone(), cmd_tx, event_tx.clone(), shutdown_rx, None));

    let client = WallpaperdClient::new(&sock).with_timeout(Duration::from_secs(2));
    let mut sub: EventStream = client.subscribe().await?;
    let eof = WallpaperEvent::VideoEof { output: "DP-1".into(), path: "/loop.mp4".into() };
    let color = WallpaperEvent::ColorFieldUpdated {
        output: "DP-1".into(), path: "/loop.mp4".into(), seeds_hex: vec!["#010203".into()],
        edge_luma_p95_permille: [10, 20, 30, 40], mean_luma_permille: 25, scene_cut: false,
    };
    let _ = event_tx.send(eof.clone());
    let _ = event_tx.send(color.clone());
    assert_eq!(sub.next_event().await?, Some(eof));
    assert_eq!(sub.next_event().await?, Some(color));

    // 2. Dropped reply_tx and dropped cmd_rx yield structured daemon errors.
    let dropper = tokio::spawn(async move {
        if let Some(cmd) = cmd_rx.recv().await {
            drop(cmd.reply_tx);
        }
        drop(cmd_rx);
    });
    assert!(matches!(client.status().await, Err(IpcError::DaemonError(m)) if m.contains("dropped reply channel")));
    let _ = dropper.await;
    assert!(matches!(client.status().await, Err(IpcError::DaemonError(m)) if m.contains("unavailable")));

    // 3. Replacing socket inode prevents shutdown from unlinking the new listener's socket.
    let repl_src = tmp.path().join("replacement.sock");
    let repl_listener = UnixListener::bind(&repl_src)?;
    let repl_ino = fs::symlink_metadata(&repl_src)?.ino();
    fs::rename(&repl_src, &sock)?;
    let _ = shutdown_tx.send(true);
    assert_eq!(sub.next_event().await?, Some(WallpaperEvent::ShuttingDown));
    let _ = tokio::time::timeout(Duration::from_secs(2), server).await?;
    assert_eq!(fs::symlink_metadata(&sock)?.ino(), repl_ino);
    drop(repl_listener);

    // 4. Client surfaces ConnectionClosed, Json, and UnexpectedResponse cleanly.
    let mock_sock = tmp.path().join("mock.sock");
    let mock_listener = bind_private_socket(&mock_sock).await?;
    let mock = tokio::spawn(async move {
        // Read request first so dropping the stream produces clean EOF instead of RST.
        let (mut s1, _) = mock_listener.accept().await.unwrap();
        let mut buf = [0_u8; 256];
        let _ = s1.read(&mut buf).await;
        drop(s1);

        let (mut s2, _) = mock_listener.accept().await.unwrap();
        let _ = s2.read(&mut buf).await;
        let _ = s2.write_all(b"not-json\n").await;
        let _ = s2.flush().await;

        let (s3, _) = mock_listener.accept().await.unwrap();
        let (rh, mut wh) = s3.into_split();
        let (mut r, mut lb) = (BufReader::new(rh), Vec::new());
        let _ = read_bounded_line(&mut r, &mut lb).await;
        let _ = write_ndjson(&mut wh, &IpcResponse::Ok { message: "wrong".into() }).await;
    });
    let mc = WallpaperdClient::new(&mock_sock).with_timeout(Duration::from_secs(2));
    assert!(matches!(mc.ping().await, Err(IpcError::ConnectionClosed)));
    assert!(matches!(mc.ping().await, Err(IpcError::Json(_))));
    assert!(matches!(mc.ping().await, Err(IpcError::UnexpectedResponse(_))));
    let _ = tokio::time::timeout(Duration::from_secs(2), mock).await?;
    Ok(())
}
