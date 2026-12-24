//! Image surface codec, atomic PNG persistence (`~/Pictures/Screenshots/Screenshot_<ts>.png`),
//! Wayland clipboard integration (`wl-copy`), and offline Tesseract OCR (`chi_sim+eng` -> `eng`).

use std::env;
use std::ffi::CStr;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{Cursor, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cairo::{Format, ImageSurface};
use niridesk_wayland::CapturedFrame;
use serde::{Deserialize, Serialize};

use crate::cli::SaveTarget;
use crate::error::CaptureError;

static ATOMIC_SEQ: AtomicU64 = AtomicU64::new(0);

const WL_COPY_TIMEOUT: Duration = Duration::from_secs(5);
const TESSERACT_LIST_TIMEOUT: Duration = Duration::from_secs(5);
const TESSERACT_OCR_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_TESSERACT_OUTPUT_BYTES: usize = 8 * 1024 * 1024;

/// Result of offline Tesseract OCR execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrResult {
    pub text: String,
    pub language_used: String,
    pub copied_to_clipboard: bool,
}

/// Resolve the absolute path of an executable in `$PATH`, returning `None` if missing.
pub fn find_command_in_path(bin: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    env::split_paths(&path_var).find_map(|dir| {
        let p = dir.join(bin);
        fs::metadata(&p)
            .ok()
            .filter(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
            .map(|_| p)
    })
}

/// Check if an executable exists in `$PATH`.
pub fn command_in_path(bin: &str) -> bool {
    find_command_in_path(bin).is_some()
}

pub(crate) fn current_unix_home_dir() -> Option<PathBuf> {
    // SAFETY: `getuid()` is thread-safe and infallible.
    let uid = unsafe { libc::getuid() };
    let mut pwd = unsafe { std::mem::zeroed::<libc::passwd>() };
    let mut result: *mut libc::passwd = ptr::null_mut();
    let mut cap = 4096_usize;
    const MAX_CAP: usize = 1024 * 1024;
    loop {
        let mut buf = vec![0_u8; cap];
        // SAFETY: `pwd`, `buf`, and `result` are valid allocations for `getpwuid_r`.
        let rc = unsafe {
            libc::getpwuid_r(
                uid,
                &raw mut pwd,
                buf.as_mut_ptr().cast::<libc::c_char>(),
                buf.len(),
                &raw mut result,
            )
        };
        if rc == libc::ERANGE {
            cap = cap.checked_mul(2)?;
            if cap > MAX_CAP {
                return None;
            }
            continue;
        }
        if rc != 0 || result.is_null() || pwd.pw_dir.is_null() {
            return None;
        }
        // SAFETY: `pwd.pw_dir` points to a NUL-terminated C string inside `buf`.
        let dir = unsafe { CStr::from_ptr(pwd.pw_dir) }
            .to_string_lossy()
            .into_owned();
        return (!dir.is_empty()).then(|| PathBuf::from(dir));
    }
}

/// Resolve the default screenshots directory (`$XDG_PICTURES_DIR/Screenshots`, `$HOME/Pictures/Screenshots`,
/// or `getpwuid_r` home). Never falls back to world-writable `/tmp/Screenshots`.
pub fn default_screenshots_dir() -> PathBuf {
    if let Some(pic) = env::var_os("XDG_PICTURES_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(pic).join("Screenshots");
    }
    if let Some(home) = env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(current_unix_home_dir)
    {
        return home.join("Pictures/Screenshots");
    }
    // Fail closed with empty path rather than exposing user screenshots in shared `/tmp`.
    PathBuf::new()
}

/// Format local wall-clock timestamp `YYYYMMDD_HHMMSS` using thread-safe `libc::localtime_r`.
pub fn format_local_timestamp(unix_secs: i64) -> String {
    let t = unix_secs as libc::time_t;
    // SAFETY: `libc::tm` is a C plain-old-data struct where all-zero bits are valid before `localtime_r`.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: `localtime_r` writes into our stack-allocated `tm` without using static buffers.
    let res = unsafe { libc::localtime_r(&t, &raw mut tm) };
    if res.is_null() {
        return format!("{unix_secs}");
    }
    format!(
        "{:04}{:02}{:02}_{:02}{:02}{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

/// Generate a collision-free screenshot file path `Screenshot_<YYYYMMDD_HHMMSS>.png` inside `dir`.
pub fn unique_screenshot_path(dir: &Path) -> PathBuf {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let stamp = format_local_timestamp(secs);
    let primary = dir.join(format!("Screenshot_{stamp}.png"));
    if !primary.exists() {
        return primary;
    }
    loop {
        let seq = ATOMIC_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
        let candidate = dir.join(format!("Screenshot_{stamp}_{seq}.png"));
        if !candidate.exists() {
            return candidate;
        }
    }
}

/// Resolve a concrete output PNG path from a [`SaveTarget`].
pub fn resolve_save_path(target: &SaveTarget) -> Option<PathBuf> {
    match target {
        SaveTarget::None => None,
        SaveTarget::DefaultDir => {
            let dir = default_screenshots_dir();
            if dir.as_os_str().is_empty() {
                None
            } else {
                Some(unique_screenshot_path(&dir))
            }
        }
        SaveTarget::Path(path) => {
            if path.is_dir() || path.to_string_lossy().ends_with('/') {
                Some(unique_screenshot_path(path))
            } else {
                Some(path.clone())
            }
        }
    }
}

fn ensure_owned_private_dir(dir: &Path) -> std::io::Result<()> {
    // SAFETY: `libc::geteuid()` is infallible and thread-safe.
    let euid = unsafe { libc::geteuid() };
    match fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("refusing non-directory or symlink at {}", dir.display()),
                ));
            }
            if meta.uid() != euid {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!(
                        "directory {} is owned by uid {} (expected {})",
                        dir.display(),
                        meta.uid(),
                        euid
                    ),
                ));
            }
            if (meta.permissions().mode() & 0o077) != 0 {
                fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
            }
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = dir.parent()
                && !parent.as_os_str().is_empty()
                && !parent.exists()
            {
                DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(parent)?;
            }
            match DirBuilder::new().mode(0o700).create(dir) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    ensure_owned_private_dir(dir)
                }
                Err(e) => Err(e),
            }
        }
        Err(err) => Err(err),
    }
}

/// Return a UID-private `0o700` directory for temporary staging/selftest artifacts:
/// prefers valid owned `$XDG_RUNTIME_DIR/niridesk`, otherwise `temp_dir()/niridesk-uid-<euid>`.
/// Rejects symlinks, foreign-owned directories, `..`, and NUL bytes.
pub(crate) fn private_runtime_or_temp_dir(subdir: &str) -> std::io::Result<PathBuf> {
    // SAFETY: `libc::geteuid()` is infallible and thread-safe.
    let euid = unsafe { libc::geteuid() };
    let root = if let Some(rt) = env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        let rt_path = PathBuf::from(rt);
        if rt_path.is_absolute()
            && fs::symlink_metadata(&rt_path)
                .is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir() && m.uid() == euid)
        {
            rt_path.join("niridesk")
        } else {
            env::temp_dir().join(format!("niridesk-uid-{euid}"))
        }
    } else {
        env::temp_dir().join(format!("niridesk-uid-{euid}"))
    };

    ensure_owned_private_dir(&root)?;
    if subdir.is_empty() {
        return Ok(root);
    }
    let clean_sub = subdir.trim_matches('/');
    if clean_sub.contains("..") || clean_sub.contains('\0') {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid private temp subdir",
        ));
    }
    let target = root.join(clean_sub);
    ensure_owned_private_dir(&target)?;
    Ok(target)
}

/// Atomically persist raw bytes to `path` via same-directory temp file created with `O_CREAT |
/// O_EXCL | O_NOFOLLOW | 0o600` (zero TOCTOU window where screenshot bytes exist world-readable),
/// `sync_all`, atomic `rename`, and best-effort parent directory fsync.
pub fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<PathBuf, CaptureError> {
    if path.as_os_str().is_empty() {
        return Err(CaptureError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "cannot save screenshot: no private destination directory resolved",
        )));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if !parent.exists() {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
    }

    let seq = ATOMIC_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Screenshot.png");
    let tmp = parent.join(format!(
        ".{file_name}.tmp-{}-{seq}-{nanos:x}",
        std::process::id()
    ));

    let write_res = (|| -> Result<(), CaptureError> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(CaptureError::Io(err));
    }

    if let Ok(dir_fd) = fs::File::open(parent) {
        let _ = dir_fd.sync_all();
    }

    Ok(path.to_path_buf())
}

/// Read up to `cap` bytes from a pipe while draining the remainder into a 4 KiB scratch buffer
/// so verbose producers never abort with premature `SIGPIPE` and memory stays strictly bounded.
fn read_pipe_capped_and_drain<R: Read>(mut reader: R, cap: usize) -> std::io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    let mut scratch = [0_u8; 4096];
    loop {
        let n = reader.read(&mut scratch)?;
        if n == 0 {
            break;
        }
        let rem = cap.saturating_sub(kept.len());
        if rem > 0 {
            kept.extend_from_slice(&scratch[..n.min(rem)]);
        }
    }
    Ok(kept)
}

fn run_command_with_timeout(
    program: &str,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
    max_stdout: usize,
) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), CaptureError> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(if stdin_bytes.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let writer_handle = if let Some(data) = stdin_bytes {
        let owned = data.to_vec();
        child.stdin.take().and_then(|mut stdin| {
            thread::Builder::new()
                .name("niridesk-capture-stdin".to_string())
                .spawn(move || {
                    let _ = stdin.write_all(&owned);
                })
                .ok()
        })
    } else {
        None
    };

    let stdout_handle = child.stdout.take().and_then(|stdout| {
        thread::Builder::new()
            .name("niridesk-capture-stdout".to_string())
            .spawn(move || read_pipe_capped_and_drain(stdout, max_stdout))
            .ok()
    });
    let stderr_handle = child.stderr.take().and_then(|stderr| {
        thread::Builder::new()
            .name("niridesk-capture-stderr".to_string())
            .spawn(move || read_pipe_capped_and_drain(stderr, 64 * 1024))
            .ok()
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = writer_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    return Err(CaptureError::CommandFailed(format!(
                        "{program} timed out after {}ms",
                        timeout.as_millis()
                    )));
                }
                thread::sleep(Duration::from_millis(15));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = writer_handle {
                    let _ = h.join();
                }
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return Err(CaptureError::Io(err));
            }
        }
    };

    if let Some(h) = writer_handle {
        let _ = h.join();
    }
    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .and_then(Result::ok)
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .and_then(Result::ok)
        .unwrap_or_default();
    Ok((status, stdout, stderr))
}

// ============================================================================
// Cairo ImageSurface <-> CapturedFrame & PNG Codec
// ============================================================================

/// Convert a [`CapturedFrame`] into a Cairo `Format::ARgb32` [`ImageSurface`].
pub fn captured_frame_to_surface(frame: &CapturedFrame) -> Result<ImageSurface, CaptureError> {
    let w = i32::try_from(frame.width)
        .map_err(|_| CaptureError::Image("frame width exceeds i32".into()))?;
    let h = i32::try_from(frame.height)
        .map_err(|_| CaptureError::Image("frame height exceeds i32".into()))?;
    let stride = Format::ARgb32.stride_for_width(frame.width)?;
    let argb32 = frame.to_cairo_argb32();

    let packed = if stride as usize == (frame.width as usize) * 4 {
        argb32
    } else {
        let row_bytes = (frame.width as usize) * 4;
        let mut padded = vec![0_u8; (stride as usize) * (frame.height as usize)];
        for row in 0..frame.height as usize {
            let src = &argb32[row * row_bytes..(row + 1) * row_bytes];
            let dst = &mut padded[row * (stride as usize)..row * (stride as usize) + row_bytes];
            dst.copy_from_slice(src);
        }
        padded
    };

    Ok(ImageSurface::create_for_data(packed, Format::ARgb32, w, h, stride)?)
}

/// Encode a Cairo [`ImageSurface`] into in-memory PNG bytes.
pub fn surface_to_png_bytes(surface: &ImageSurface) -> Result<Vec<u8>, CaptureError> {
    surface.flush();
    let mut bytes = Vec::with_capacity((surface.width().max(1) * surface.height().max(1)) as usize);
    surface.write_to_png(&mut bytes)?;
    Ok(bytes)
}

/// Decode in-memory PNG bytes into a Cairo `ImageSurface` (100% headless).
pub fn png_bytes_to_surface(bytes: &[u8]) -> Result<ImageSurface, CaptureError> {
    let mut cursor = Cursor::new(bytes);
    Ok(ImageSurface::create_from_png(&mut cursor)?)
}

/// Zero-TOCTOU non-blocking bounded regular-file reader shared within `niridesk-capture`.
pub(crate) fn read_bytes_bounded(
    path: &Path,
    max_bytes: usize,
    reject_symlink: bool,
) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    let flags = libc::O_NONBLOCK | if reject_symlink { libc::O_NOFOLLOW } else { 0 };
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)
        .map_err(|err| {
            if reject_symlink && err.raw_os_error() == Some(libc::ELOOP) {
                std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("refusing symlink at {}", path.display()),
                )
            } else {
                err
            }
        })?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("refusing non-regular file at {}", path.display()),
        ));
    }
    if meta.len() > max_bytes as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "file exceeds {max_bytes} byte safety limit: {}",
                path.display()
            ),
        ));
    }
    let cap = usize::try_from(meta.len())
        .unwrap_or(max_bytes)
        .min(64 * 1024);
    let mut buf = Vec::with_capacity(cap);
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "file exceeded {max_bytes} byte safety limit: {}",
                path.display()
            ),
        ));
    }
    Ok(buf)
}

/// Load an image file from disk into a Cairo `ImageSurface`.
/// Uses Cairo's native PNG decoder first (zero GTK init required) and falls back to
/// `gtk4::gdk_pixbuf::Pixbuf` for JPEG/WebP/BMP/GIF files.
pub fn load_image_file_to_surface(path: &Path) -> Result<ImageSurface, CaptureError> {
    let bytes = read_bytes_bounded(path, 128 * 1024 * 1024, false)?;
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return png_bytes_to_surface(&bytes);
    }

    let pb = gtk4::gdk_pixbuf::Pixbuf::from_file(path)
        .map_err(|e| CaptureError::Image(format!("failed to decode '{}': {e}", path.display())))?;
    pixbuf_to_argb32_surface(&pb)
}

fn pixbuf_to_argb32_surface(pb: &gtk4::gdk_pixbuf::Pixbuf) -> Result<ImageSurface, CaptureError> {
    let w = pb.width();
    let h = pb.height();
    let dst_stride = Format::ARgb32.stride_for_width(w as u32)?;
    let mut dst_data = vec![0_u8; (dst_stride as usize) * (h as usize)];

    let src_stride = pb.rowstride() as usize;
    let n_chan = pb.n_channels() as usize;
    let pixel_bytes = pb.read_pixel_bytes();
    let src = pixel_bytes.as_ref();

    for y in 0..h as usize {
        let srow = &src[y * src_stride..];
        let drow = &mut dst_data[y * (dst_stride as usize)..];
        for x in 0..w as usize {
            let sp = x * n_chan;
            let dp = x * 4;
            let r = srow[sp];
            let g = srow[sp + 1];
            let b = srow[sp + 2];
            let a = if n_chan >= 4 { srow[sp + 3] } else { 0xFF };
            let (rp, gp, bp) = if a == 255 {
                (r, g, b)
            } else {
                let a16 = u16::from(a);
                (
                    ((u16::from(r) * a16 + 127) / 255) as u8,
                    ((u16::from(g) * a16 + 127) / 255) as u8,
                    ((u16::from(b) * a16 + 127) / 255) as u8,
                )
            };
            let px = (u32::from(a) << 24)
                | (u32::from(rp) << 16)
                | (u32::from(gp) << 8)
                | u32::from(bp);
            drow[dp..dp + 4].copy_from_slice(&px.to_ne_bytes());
        }
    }

    Ok(ImageSurface::create_for_data(
        dst_data,
        Format::ARgb32,
        w,
        h,
        dst_stride,
    )?)
}

// ============================================================================
// Wayland Clipboard (`wl-copy`) & Offline Tesseract OCR (`chi_sim+eng` -> `eng`)
// ============================================================================

/// Run a stdin-only helper (such as `wl-copy`) with `stdout`/`stderr` strictly redirected to
/// `/dev/null` so a forked clipboard daemon inheriting `fd 2` can never deadlock pipe joins.
fn run_stdin_only_with_timeout(
    program: &str,
    args: &[&str],
    stdin_bytes: &[u8],
    timeout: Duration,
) -> Result<std::process::ExitStatus, CaptureError> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    let writer_handle = {
        let owned = stdin_bytes.to_vec();
        child.stdin.take().and_then(|mut stdin| {
            thread::Builder::new()
                .name("niridesk-capture-wlcopy-stdin".to_string())
                .spawn(move || {
                    let _ = stdin.write_all(&owned);
                })
                .ok()
        })
    };

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = writer_handle {
                        let _ = h.join();
                    }
                    return Err(CaptureError::CommandFailed(format!(
                        "{program} timed out after {}ms",
                        timeout.as_millis()
                    )));
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = writer_handle {
                    let _ = h.join();
                }
                return Err(CaptureError::Io(err));
            }
        }
    };

    if let Some(h) = writer_handle {
        let _ = h.join();
    }
    Ok(status)
}

/// Publish raw bytes with `mime_type` to the Wayland clipboard via `wl-copy` with bounded timeout.
pub fn copy_bytes_to_wl_clipboard(mime_type: &str, bytes: &[u8]) -> Result<(), CaptureError> {
    if !command_in_path("wl-copy") {
        return Err(CaptureError::MissingTool("wl-copy".into()));
    }
    let status = run_stdin_only_with_timeout(
        "wl-copy",
        &["--type", mime_type],
        bytes,
        WL_COPY_TIMEOUT,
    )?;
    if status.success() {
        Ok(())
    } else {
        Err(CaptureError::CommandFailed(format!(
            "wl-copy --type {mime_type} exited with status {status}"
        )))
    }
}

/// Copy a PNG image directly to the Wayland clipboard (`wl-copy --type image/png`).
pub fn copy_png_to_clipboard(png_bytes: &[u8]) -> Result<(), CaptureError> {
    copy_bytes_to_wl_clipboard("image/png", png_bytes)
}

/// Copy UTF-8 text directly to the Wayland clipboard (`wl-copy --type text/plain;charset=utf-8`).
pub fn copy_text_to_clipboard(text: &str) -> Result<(), CaptureError> {
    copy_bytes_to_wl_clipboard("text/plain;charset=utf-8", text.as_bytes())
}

/// Parse `tesseract --list-langs` output into installed language codes (e.g. `["chi_sim", "eng", "osd"]`).
pub fn parse_tesseract_list_langs(stdout: &str) -> Vec<String> {
    let mut langs = Vec::new();
    for raw in stdout.lines() {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with("List of available languages")
            || line.contains(' ')
            || line.contains(':')
        {
            continue;
        }
        if !langs.iter().any(|l| l == line) {
            langs.push(line.to_string());
        }
    }
    langs
}

/// Query installed Tesseract traineddata packs on the host with bounded timeout.
pub fn list_installed_tesseract_langs() -> Result<Vec<String>, CaptureError> {
    if !command_in_path("tesseract") {
        return Err(CaptureError::MissingTool("tesseract".into()));
    }
    let (_, stdout, stderr) = run_command_with_timeout(
        "tesseract",
        &["--list-langs"],
        None,
        TESSERACT_LIST_TIMEOUT,
        256 * 1024,
    )?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&stdout),
        String::from_utf8_lossy(&stderr)
    );
    Ok(parse_tesseract_list_langs(&combined))
}

/// Resolve the optimal `-l` language spec (`"chi_sim+eng"` when available, automatically falling
/// back to `"eng"` or the first installed non-OSD pack if `chi_sim` is absent).
pub fn resolve_ocr_language_spec(preferred: Option<&str>, installed: &[String]) -> String {
    let has_lang = |code: &str| installed.iter().any(|l| l == code);

    if let Some(pref) = preferred.map(str::trim).filter(|s| !s.is_empty()) {
        let valid_parts: Vec<&str> = pref
            .split('+')
            .map(str::trim)
            .filter(|part| !part.is_empty() && (installed.is_empty() || has_lang(part)))
            .collect();
        if !valid_parts.is_empty() {
            return valid_parts.join("+");
        }
    }

    if has_lang("chi_sim") && has_lang("eng") {
        "chi_sim+eng".to_string()
    } else if has_lang("chi_sim") {
        "chi_sim".to_string()
    } else if has_lang("eng") || installed.is_empty() {
        "eng".to_string()
    } else {
        installed
            .iter()
            .find(|l| l.as_str() != "osd")
            .cloned()
            .unwrap_or_else(|| "eng".to_string())
    }
}

/// Run offline Tesseract OCR on in-memory PNG bytes (`tesseract stdin stdout -l <lang>`)
/// with bounded timeout and output cap, optionally copying recognized text to the clipboard.
pub fn run_ocr_on_png_bytes(
    png_bytes: &[u8],
    preferred_lang: Option<&str>,
    copy_text: bool,
) -> Result<OcrResult, CaptureError> {
    let installed = list_installed_tesseract_langs()?;
    let lang_spec = resolve_ocr_language_spec(preferred_lang, &installed);

    let (status, stdout, stderr) = run_command_with_timeout(
        "tesseract",
        &["stdin", "stdout", "-l", &lang_spec],
        Some(png_bytes),
        TESSERACT_OCR_TIMEOUT,
        MAX_TESSERACT_OUTPUT_BYTES,
    )?;
    if !status.success() {
        let stderr_str = String::from_utf8_lossy(&stderr).trim().to_string();
        return Err(CaptureError::CommandFailed(format!(
            "tesseract -l {lang_spec} failed: {stderr_str}"
        )));
    }

    let text = String::from_utf8_lossy(&stdout).trim().to_string();
    let mut copied_to_clipboard = false;
    if copy_text && !text.is_empty() {
        copied_to_clipboard = copy_text_to_clipboard(&text).is_ok();
    }

    Ok(OcrResult {
        text,
        language_used: lang_spec,
        copied_to_clipboard,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_wayland::{OutputTransform, ShmPixelFormat};

    #[test]
    fn ocr_language_resolver_prefers_chi_sim_plus_eng_and_falls_back_to_eng() {
        let both = parse_tesseract_list_langs(
            "List of available languages in \"/usr/share/tessdata/\" (3):\nchi_sim\neng\nosd\n",
        );
        assert_eq!(both, vec!["chi_sim", "eng", "osd"]);
        assert_eq!(resolve_ocr_language_spec(None, &both), "chi_sim+eng");

        let eng_only = vec!["eng".to_string(), "osd".to_string()];
        assert_eq!(resolve_ocr_language_spec(None, &eng_only), "eng");
        assert_eq!(
            resolve_ocr_language_spec(Some("chi_sim+eng"), &eng_only),
            "eng"
        );
    }

    #[test]
    fn png_round_trip_and_atomic_write_preserve_exact_pixels() {
        let frame = CapturedFrame {
            width: 4,
            height: 2,
            rgba: vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255, // row 0
                10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 200, 210, 220, 255, // row 1
            ],
            logical_x: 0,
            logical_y: 0,
            logical_width: 4,
            logical_height: 2,
            scale: 1.0,
            output_name: Some("TEST".into()),
            source_format: ShmPixelFormat::Xrgb8888,
            y_inverted: false,
            transform: OutputTransform::Normal,
        };

        let surf = captured_frame_to_surface(&frame).unwrap();
        let png_bytes = surface_to_png_bytes(&surf).unwrap();
        assert!(png_bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]));

        let mut decoded = png_bytes_to_surface(&png_bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (4, 2));
        let stride = decoded.stride() as usize;
        let data = decoded.data().unwrap();
        // Pixel (0, 0) is red: Cairo ARgb32 little-endian [B=0, G=0, R=255, A=255]
        assert_eq!(&data[0..4], &[0, 0, 255, 255]);
        // Pixel (3, 1) is (200, 210, 220, 255) -> [220, 210, 200, 255]
        let off = stride + 3 * 4;
        assert_eq!(&data[off..off + 4], &[220, 210, 200, 255]);

        let dir = env::temp_dir().join(format!(
            "niridesk-capture-atomic-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        let target = dir.join("shot.png");
        write_bytes_atomic(&target, &png_bytes).unwrap();
        assert_eq!(fs::read(&target).unwrap(), png_bytes);
        assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
        assert_ne!(default_screenshots_dir(), Path::new("/tmp/Screenshots"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_runtime_or_temp_dir_enforces_0700_and_rejects_traversal() {
        let dir = private_runtime_or_temp_dir("capture-unit-check").unwrap();
        let meta = fs::symlink_metadata(&dir).unwrap();
        assert!(meta.is_dir() && !meta.file_type().is_symlink());
        // SAFETY: `libc::geteuid()` is infallible and thread-safe.
        assert_eq!(meta.uid(), unsafe { libc::geteuid() });
        assert_eq!(meta.permissions().mode() & 0o077, 0);
        assert!(private_runtime_or_temp_dir("../escape").is_err());
        assert!(private_runtime_or_temp_dir("bad\0name").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_bytes_bounded_rejects_symlinks_dirs_and_oversized() {
        let dir = env::temp_dir().join(format!(
            "niridesk-capture-bounded-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let regular = dir.join("small.bin");
        fs::write(&regular, b"hello").unwrap();
        let link = dir.join("link.bin");
        std::os::unix::fs::symlink(&regular, &link).unwrap();
        let huge = dir.join("huge.bin");
        fs::write(&huge, vec![0_u8; 128]).unwrap();

        assert_eq!(read_bytes_bounded(&regular, 64, true).unwrap(), b"hello");
        assert!(read_bytes_bounded(&link, 64, true).is_err());
        assert_eq!(read_bytes_bounded(&link, 64, false).unwrap(), b"hello");
        assert!(read_bytes_bounded(&dir, 64, false).is_err());
        assert!(read_bytes_bounded(&huge, 64, true).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_pipe_capped_and_drain_caps_memory_while_consuming_entire_stream() {
        use std::io::Cursor;

        let input = vec![b'Z'; 20_000];
        let mut cursor = Cursor::new(input.as_slice());
        let kept = read_pipe_capped_and_drain(&mut cursor, 1024).unwrap();
        assert_eq!(kept.len(), 1024);
        assert!(kept.iter().all(|&b| b == b'Z'));
        assert_eq!(cursor.position() as usize, input.len());
    }
}
