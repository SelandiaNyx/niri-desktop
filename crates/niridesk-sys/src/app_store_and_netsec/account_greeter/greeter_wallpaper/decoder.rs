//! One local image per isolated Studio subprocess. Empty HOME and session,
//! private PID + network namespaces, read-only runtime, private anonymous
//! pipes and cumulative memory / CPU / output / wall-clock bounds. No
//! codec runs in the parent or in the one-shot administrator.

use super::{
    Bitmap, Frame, Issue,
    source::{INPUT_LIMIT, read_source},
};
use niridesk_config::greeter::LIMIT;
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::process::{Resource, Rlimit, geteuid, getrlimit, getuid, setrlimit};
use std::{
    fs::File,
    io::{self, Read},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
};

pub const ARG: &str = "--private-greeter-decode";
pub(super) const BWRAP: &str = "/usr/bin/bwrap";

/// This must be the first call in the private child, before the first
/// decoder, display, application or runtime initialization.
pub fn input() -> Option<(Frame, Vec<u8>)> {
    use rustix::fs::{FileType, fstat};
    // Refuse ordinary invocation of this private switch. The isolated
    // runtime supplies a fixed executable mount and anonymous pipes only.
    if getuid().is_root()
        || getuid() != geteuid()
        || std::env::current_exe().ok()? != Path::new("/studio")
        || FileType::from_raw_mode(fstat(io::stdin()).ok()?.st_mode) != FileType::Fifo
        || FileType::from_raw_mode(fstat(io::stdout()).ok()?.st_mode) != FileType::Fifo
    {
        return None;
    }
    rustix::thread::set_no_new_privs(true).ok()?;
    for (resource, ceiling) in [
        (Resource::Core, 0),
        (Resource::Cpu, 6),
        (Resource::As, 1024 * 1024 * 1024),
        (Resource::Nofile, 128),
    ] {
        let old = getrlimit(resource);
        let limit = Some(old.current.unwrap_or(ceiling).min(ceiling));
        setrlimit(
            resource,
            Rlimit {
                current: limit,
                maximum: limit,
            },
        )
        .ok()?;
    }
    let mut data = Vec::new();
    io::stdin()
        .lock()
        .take(INPUT_LIMIT + 1)
        .read_to_end(&mut data)
        .ok()?;
    if data.len() as u64 > INPUT_LIMIT {
        return None;
    }
    Some((Frame::parse(&data)?, data))
}

fn sandbox(binary: &Path) -> Result<Command, Issue> {
    let executable = File::open(binary).map_err(|_| Issue::Decoder)?;
    if executable.as_raw_fd() < 3 {
        return Err(Issue::Decoder);
    }
    let number = executable.as_raw_fd().to_string();
    let mut command = Command::new(BWRAP);
    command
        .env_clear()
        .current_dir("/")
        .args([
            "--unshare-all",
            "--die-with-parent",
            "--new-session",
            "--cap-drop",
            "ALL",
            "--clearenv",
            "--setenv",
            "PATH",
            "/usr/bin",
            "--setenv",
            "LC_ALL",
            "C",
            "--setenv",
            "HOME",
            "/tmp",
            "--setenv",
            "XDG_RUNTIME_DIR",
            "/tmp",
            "--setenv",
            "GIO_USE_VFS",
            "local",
            "--setenv",
            "GSETTINGS_BACKEND",
            "memory",
            "--ro-bind",
            "/usr/lib",
            "/usr/lib",
            "--ro-bind",
            BWRAP,
            BWRAP,
            "--ro-bind-try",
            "/usr/share/glycin-loaders",
            "/usr/share/glycin-loaders",
            "--ro-bind-try",
            "/usr/share/mime",
            "/usr/share/mime",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib",
            "/lib64",
            "--symlink",
            "usr/bin",
            "/bin",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--size",
            "16777216",
            "--tmpfs",
            "/tmp",
            "--ro-bind-fd",
        ])
        .arg(number)
        .args(["/studio", "--chdir", "/", "--", "/studio", ARG])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // SAFETY: the child retains the open file until exec. F_SETFD is a
    // single async-signal-safe operation, with no allocation, lock, file
    // lookup or change to the parent's flags. A new user namespace cannot
    // safely read the parent's /proc/<pid>/exe by pathname.
    unsafe {
        command
            .pre_exec(move || fcntl_setfd(&executable, FdFlags::empty()).map_err(io::Error::from));
    }
    Ok(command)
}

async fn run(mut command: Command, bytes: &[u8]) -> Result<Bitmap, Issue> {
    let mut child = command.spawn().map_err(|_| Issue::Decoder)?;
    let mut input = child.stdin.take().ok_or(Issue::Decoder)?;
    let output = child.stdout.take().ok_or(Issue::Decoder)?;
    let work = async {
        input.write_all(bytes).await.map_err(|_| Issue::Decoder)?;
        drop(input);
        let mut bitmap = Vec::new();
        output
            .take(LIMIT as u64 + 1)
            .read_to_end(&mut bitmap)
            .await
            .map_err(|_| Issue::Decoder)?;
        if bitmap.len() > LIMIT {
            return Err(Issue::Decoder);
        }
        let status = child.wait().await.map_err(|_| Issue::Decoder)?;
        if status.code() == Some(2) {
            return Err(Issue::Unsupported);
        }
        if !status.success() {
            return Err(Issue::Decoder);
        }
        Bitmap::parse(bitmap).map_err(|_| Issue::Decoder)
    };
    let result = tokio::time::timeout(Duration::from_secs(12), work)
        .await
        .unwrap_or(Err(Issue::Decoder));
    if result.is_err() && child.try_wait().ok().flatten().is_none() {
        let _ = child.kill().await;
    }
    result
}

pub(super) async fn from_path(path: PathBuf) -> Result<Bitmap, Issue> {
    let reader = tokio::task::spawn_blocking(move || {
        let bytes = read_source(&path).map_err(|_| Issue::Source)?;
        Frame::parse(&bytes).ok_or(Issue::Unsupported)?;
        if !crate::polkit::trusted_executable(Path::new(BWRAP)) {
            return Err(Issue::Decoder);
        }
        Ok(bytes)
    });
    let bytes = tokio::time::timeout(Duration::from_secs(5), reader)
        .await
        .map_err(|_| Issue::Source)?
        .map_err(|_| Issue::Source)??;
    // Pin the currently running Studio image. No caller-supplied path, PATH
    // lookup, relative name or shell enters the child command.
    run(sandbox(Path::new("/proc/self/exe"))?, &bytes).await
}

#[cfg(test)]
mod tests;
