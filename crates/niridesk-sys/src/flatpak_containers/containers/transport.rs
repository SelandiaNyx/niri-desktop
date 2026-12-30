//! Fixed, non-elevating system CLI transport. Verify the executable, explicitly
//! select a local Unix socket for Docker and prohibit Podman remote fallback.
//! The only variable command arguments are full lowercase IDs and bounded counts.
//! Never use session PATH, shell, SSH, a background daemon start or a TCP URL.

use super::super::common::{
    CONTAINER_CTRL_TIMEOUT, LOGS_TIMEOUT, MAX_CONTAINER_LOG_TAIL_LINES, PROBE_TIMEOUT,
};
use super::{
    ContainerAction, ContainerIssue as Issue, ContainerRuntime as Runtime, LocalRuntime,
    MAX_CONTAINER_LIST_BYTES, MAX_CONTAINERS,
};
use crate::{
    cmd_env::{SessionEnvScope, sanitized_system_command},
    polkit::{self, PkexecError},
};
use std::{
    env,
    fs::{self, File},
    future::Future,
    io::Read,
    os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    dev: u64,
    ino: u64,
}

impl From<&fs::Metadata> for Stamp {
    fn from(m: &fs::Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Route {
    Docker {
        path: PathBuf,
        node: Stamp,
        owner: u32,
    },
    Podman {
        storage: PathBuf,
        node: Stamp,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Source {
    binary: Stamp,
    route: Route,
}

impl Source {
    pub fn scope(&self) -> LocalRuntime {
        match &self.route {
            Route::Docker { owner: 0, .. } => LocalRuntime::DockerSystem,
            Route::Docker { .. } => LocalRuntime::DockerUser,
            Route::Podman { .. } => LocalRuntime::PodmanUser,
        }
    }

    pub fn runtime(&self) -> Runtime {
        match self.route {
            Route::Docker { .. } => Runtime::Docker,
            Route::Podman { .. } => Runtime::Podman,
        }
    }

    #[cfg(test)]
    pub fn fixture(runtime: Runtime, sequence: u64) -> Self {
        let node = Stamp {
            dev: 1,
            ino: sequence,
        };
        let route = match runtime {
            Runtime::Docker => Route::Docker {
                path: "/run/docker.sock".into(),
                node,
                owner: 0,
            },
            Runtime::Podman => Route::Podman {
                storage: "/fixture".into(),
                node,
            },
        };
        Self {
            binary: node,
            route,
        }
    }
}

pub(super) struct Output {
    pub stdout: String,
    pub stderr: String,
}

pub(super) enum Call<'a> {
    List,
    Inspect(&'a [String]),
    Change(&'a str, ContainerAction),
    Logs(&'a str, usize),
}

pub(super) trait Engine: Sync {
    fn source(&self) -> &Source;
    fn run(&self, op: Call<'_>) -> impl Future<Output = Result<Output, Issue>> + Send;
}

fn command(runtime: Runtime) -> Result<(Command, Stamp), Issue> {
    let scope = match runtime {
        Runtime::Docker => SessionEnvScope::Minimal,
        Runtime::Podman => SessionEnvScope::UserBus,
    };
    let mut cmd = sanitized_system_command(runtime.binary(), scope).map_err(|_| Issue::Missing)?;
    let path = Path::new(cmd.as_std().get_program());
    for parent in path.ancestors().skip(1) {
        let m = fs::symlink_metadata(parent).map_err(|_| Issue::WrongRuntime)?;
        if !m.is_dir() || m.uid() != 0 || m.mode() & 0o022 != 0 {
            return Err(Issue::WrongRuntime);
        }
    }
    // Reject the podman-docker shell shim, remote-only links and user wrappers.
    let mut file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Issue::WrongRuntime)?;
    let meta = file.metadata().map_err(|_| Issue::WrongRuntime)?;
    let mut magic = [0; 4];
    if !meta.is_file()
        || meta.uid() != 0
        || meta.mode() & 0o6022 != 0
        || file.read_exact(&mut magic).is_err()
        || &magic != b"\x7fELF"
    {
        return Err(Issue::WrongRuntime);
    }
    cmd.env("TZ", "UTC");
    Ok((cmd, Stamp::from(&meta)))
}

fn override_value(key: &str) -> Result<Option<String>, Issue> {
    env::var_os(key)
        .filter(|s| !s.is_empty())
        .map(|s| s.into_string().map_err(|_| Issue::Remote))
        .transpose()
}

fn user_docker_path() -> Option<PathBuf> {
    let uid = crate::fs_safe::effective_uid();
    let runtime = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")));
    if uid == 0
        || !runtime.is_absolute()
        || runtime.starts_with("/tmp")
        || runtime.starts_with("/var/tmp")
        || runtime
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        || runtime
            .to_str()?
            .chars()
            .any(|c| c.is_control() || matches!(c, '?' | '#' | '%'))
    {
        return None;
    }
    // A nested alias must not redirect the verified runtime directory after
    // selection. Reject symlinks anywhere in this explicit rootless endpoint.
    let m = fs::symlink_metadata(&runtime).ok()?;
    if !m.is_dir()
        || m.uid() != uid
        || m.mode() & 0o077 != 0
        || fs::canonicalize(&runtime).ok()? != runtime
    {
        return None;
    }
    Some(runtime.join("docker.sock"))
}

fn docker_path(
    context: Option<&str>,
    host: Option<&str>,
    user: Option<&Path>,
    system_exists: bool,
) -> Result<PathBuf, Issue> {
    let system = PathBuf::from("/run/docker.sock");
    match (context, host) {
        (Some("default"), None)
        | (None, Some("unix:///run/docker.sock" | "unix:///var/run/docker.sock")) => Ok(system),
        (Some("rootless"), None) => user.map(Path::to_owned).ok_or(Issue::Offline),
        (None, Some(uri)) if user.is_some_and(|u| uri == format!("unix://{}", u.display())) => {
            user.map(Path::to_owned).ok_or(Issue::Offline)
        }
        (None, None) if !system_exists && user.is_some() => {
            Ok(user.ok_or(Issue::Offline)?.to_owned())
        }
        (None, None) => Ok(system),
        _ => Err(Issue::Remote),
    }
}

fn socket(path: &Path, owner: u32) -> Result<Stamp, Issue> {
    let m = fs::symlink_metadata(path).map_err(|err| match err.kind() {
        std::io::ErrorKind::PermissionDenied => Issue::PermissionDenied,
        std::io::ErrorKind::NotFound => Issue::Offline,
        _ => Issue::Failed,
    })?;
    if !m.file_type().is_socket() || m.uid() != owner || m.mode() & 0o002 != 0 {
        return Err(Issue::WrongRuntime);
    }
    Ok(Stamp::from(&m))
}

fn select(cmd: &mut Command, path: Option<&Path>) {
    if let Some(path) = path {
        // Explicit --host overrides currentContext in ~/.docker/config.json.
        cmd.arg("--host").arg(format!("unix://{}", path.display()));
    } else {
        // Podman's containers.conf can override even --remote=false. Explicit
        // CONTAINER_HOST wins over saved connections. A forced tunnel, including
        // a remote-only build, can only attempt this non-socket and must fail.
        cmd.arg("--remote=false")
            .env("CONTAINER_HOST", "unix:///dev/null");
        for key in ["XDG_CONFIG_HOME", "XDG_DATA_HOME"] {
            if let Some(path) = env::var_os(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
            {
                cmd.env(key, path);
            }
        }
    }
}

fn failure(bytes: &[u8]) -> Issue {
    let detail = String::from_utf8_lossy(bytes).to_ascii_lowercase();
    if detail.contains("permission denied") || detail.contains("operation not permitted") {
        Issue::PermissionDenied
    } else if detail.contains("/dev/null") || detail.contains("remote connection") {
        Issue::Remote
    } else if detail.contains("no such container") || detail.contains("no container with") {
        Issue::Changed
    } else if detail.contains("cannot connect to the docker daemon") {
        Issue::Offline
    } else {
        Issue::Failed
    }
}

async fn capture(cmd: Command, deadline: Duration, logs: bool) -> Result<Output, Issue> {
    // The shared runner drains the streams but keeps at most the requested
    // bytes. One extra byte distinguishes overflow from a valid prefix.
    let out = polkit::run_command_output_bounded_async(
        cmd,
        deadline,
        MAX_CONTAINER_LIST_BYTES + 1,
        "local container",
    )
    .await
    .map_err(|err| match err {
        PkexecError::TimedOut { .. } => Issue::TimedOut,
        _ => Issue::Failed,
    })?;
    if out.stdout.len() > MAX_CONTAINER_LIST_BYTES || out.stderr.len() > MAX_CONTAINER_LIST_BYTES {
        return Err(Issue::TooLarge);
    }
    if !out.status.success() {
        return Err(failure(&out.stderr));
    }
    let stdout = if logs {
        String::from_utf8_lossy(&out.stdout).into_owned()
    } else {
        String::from_utf8(out.stdout).map_err(|_| Issue::Malformed)?
    };
    let stderr = if logs {
        String::from_utf8_lossy(&out.stderr).into_owned()
    } else {
        String::new()
    };
    Ok(Output { stdout, stderr })
}

pub(super) struct Cli(Source);

impl Cli {
    pub async fn open(runtime: Runtime) -> Result<Self, Issue> {
        let (mut cmd, binary) = command(runtime)?;
        let route = match runtime {
            Runtime::Docker => {
                let user = user_docker_path();
                let path = docker_path(
                    override_value("DOCKER_CONTEXT")?.as_deref(),
                    override_value("DOCKER_HOST")?.as_deref(),
                    user.as_deref(),
                    Path::new("/run/docker.sock").try_exists().unwrap_or(true),
                )?;
                let owner = if path == Path::new("/run/docker.sock") {
                    0
                } else {
                    crate::fs_safe::effective_uid()
                };
                let node = socket(&path, owner)?;
                select(&mut cmd, Some(&path));
                cmd.args(["version", "--format", "{{json .Server.Components}}"]);
                let output = capture(cmd, PROBE_TIMEOUT, false).await?;
                check_docker(&output.stdout)?;
                Route::Docker { path, node, owner }
            }
            Runtime::Podman => {
                if override_value("CONTAINER_CONNECTION")?.is_some()
                    || override_value("CONTAINER_HOST")?.is_some()
                {
                    return Err(Issue::Remote);
                }
                select(&mut cmd, None);
                cmd.args([
                    "info",
                    "--format",
                    "{{.Host.ServiceIsRemote}}\t{{json .Store.GraphRoot}}",
                ]);
                let output = capture(cmd, PROBE_TIMEOUT, false).await?;
                let storage = check_podman(&output.stdout)?;
                let node = storage_stamp(&storage)?;
                Route::Podman { storage, node }
            }
        };
        Ok(Self(Source { binary, route }))
    }
}

fn check_docker(text: &str) -> Result<(), Issue> {
    let components: Vec<serde_json::Value> =
        serde_json::from_str(text).map_err(|_| Issue::WrongRuntime)?;
    if !components.iter().any(|c| c["Name"] == "Engine")
        || components.iter().any(|c| {
            c["Name"]
                .as_str()
                .is_some_and(|s| s.to_ascii_lowercase().contains("podman"))
        })
    {
        return Err(Issue::WrongRuntime);
    }
    Ok(())
}

fn check_podman(text: &str) -> Result<PathBuf, Issue> {
    let (remote, storage) = text
        .trim_end()
        .split_once('\t')
        .ok_or(Issue::WrongRuntime)?;
    if remote != "false" {
        return Err(Issue::Remote);
    }
    let root: PathBuf = serde_json::from_str(storage).map_err(|_| Issue::WrongRuntime)?;
    if !root.is_absolute()
        || root.parent().is_none()
        || root
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(Issue::WrongRuntime);
    }
    Ok(root)
}

fn storage_stamp(storage: &Path) -> Result<Stamp, Issue> {
    let m = fs::symlink_metadata(storage).map_err(|_| Issue::WrongRuntime)?;
    if !m.is_dir() || m.uid() != crate::fs_safe::effective_uid() || m.mode() & 0o002 != 0 {
        return Err(Issue::WrongRuntime);
    }
    Ok(Stamp::from(&m))
}

fn arguments(cmd: &mut Command, runtime: Runtime, call: Call<'_>) -> Result<Duration, Issue> {
    use super::verify::{INSPECT, full_id};
    cmd.arg("container");
    Ok(match call {
        Call::List => {
            cmd.args([
                "ls",
                "--all",
                "--no-trunc",
                "--format",
                match runtime {
                    Runtime::Docker => "{{json .}}",
                    Runtime::Podman => "json",
                },
            ]);
            PROBE_TIMEOUT
        }
        Call::Inspect(ids)
            if (1..=MAX_CONTAINERS).contains(&ids.len()) && ids.iter().all(|id| full_id(id)) =>
        {
            cmd.args(["inspect", "--format", INSPECT, "--"]).args(ids);
            PROBE_TIMEOUT
        }
        Call::Change(id, action) if full_id(id) => {
            cmd.args([action.subcommand(), "--", id]);
            CONTAINER_CTRL_TIMEOUT
        }
        Call::Logs(id, count)
            if full_id(id) && (1..=MAX_CONTAINER_LOG_TAIL_LINES).contains(&count) =>
        {
            cmd.args([
                "logs",
                "--timestamps",
                "--tail",
                &count.to_string(),
                "--",
                id,
            ]);
            LOGS_TIMEOUT
        }
        _ => return Err(Issue::Ambiguous),
    })
}

impl Engine for Cli {
    fn source(&self) -> &Source {
        &self.0
    }

    async fn run(&self, op: Call<'_>) -> Result<Output, Issue> {
        let runtime = self.0.runtime();
        let (mut cmd, binary) = command(runtime)?;
        if self.0.binary != binary {
            return Err(Issue::Changed);
        }
        match &self.0.route {
            Route::Docker { path, node, owner } => {
                if *owner != 0 && user_docker_path().as_deref() != Some(path.as_path()) {
                    return Err(Issue::Changed);
                }
                if socket(path, *owner)? != *node {
                    return Err(Issue::Changed);
                }
                select(&mut cmd, Some(path));
            }
            Route::Podman { storage, node } => {
                if storage_stamp(storage)? != *node {
                    return Err(Issue::Changed);
                }
                select(&mut cmd, None);
            }
        }
        let logs = matches!(op, Call::Logs(..));
        let deadline = arguments(&mut cmd, runtime, op)?;
        capture(cmd, deadline, logs).await
    }
}

mod passive;
#[cfg(test)]
mod tests;
