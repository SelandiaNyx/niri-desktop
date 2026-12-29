//! Read without activation. Waydroid's CLI "app list" may call Unfreeze even
//! during discovery. Instead pin an existing root-owned container manager and
//! call only GetSession (a{ss}), with NO_AUTO_START and no property cache.
//! Unknown users, displays, runtime paths and transitional states fail closed.

use super::{WaydroidMode as Mode, WaydroidSessionStatus};
use crate::{cmd_env, fs_safe};
use std::{
    collections::HashMap,
    env, fs,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Component, Path, PathBuf},
    time::Duration,
};
use zbus::{
    Address, Connection, Proxy,
    address::{Transport, transport::UnixSocket},
    fdo::DBusProxy,
    names::BusName,
    proxy::{Builder, CacheProperties, MethodFlags},
};

const SERVICE: &str = "id.waydro.Container";
const INTERFACE: &str = "id.waydro.ContainerManager";
const OBJECT: &str = "/ContainerManager";
const DEADLINE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Caller {
    pub uid: u32,
    pub runtime: PathBuf,
    pub data: PathBuf,
    pub display: PathBuf,
    pub home: PathBuf,
    pub bus: Address,
    pub pulse: Option<PathBuf>,
}

fn clean_path(path: &Path) -> bool {
    path.is_absolute()
        && !path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        && path
            .to_str()
            .is_some_and(|s| !s.chars().any(char::is_control))
}

fn display_path(runtime: &Path, name: &str) -> Option<PathBuf> {
    if name.is_empty() || name == "None" {
        return None;
    }
    let display = runtime.join(name);
    clean_path(&display).then_some(display)
}

/// Explicitly parse the address before connecting. D-Bus also supports
/// launching a program or autolaunching a new bus, neither of which may
/// happen as a side effect of rendering an application list.
pub(super) fn local_socket(address: &Address) -> Result<&Path, Mode> {
    if let Transport::Unix(unix) = address.transport()
        && let UnixSocket::File(path) = unix.path()
        && clean_path(path)
    {
        return Ok(path);
    }
    Err(Mode::Unavailable)
}

impl Caller {
    fn current() -> Result<Self, Mode> {
        let uid = fs_safe::effective_uid();
        if uid == 0 || uid != fs_safe::real_uid() {
            return Err(Mode::Unavailable);
        }
        let runtime = env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .ok_or(Mode::Unavailable)?;
        let data = fs_safe::resolve_xdg_dir_strict("XDG_DATA_HOME", ".local/share")
            .map_err(|_| Mode::Unavailable)?;
        let display = env::var("WAYLAND_DISPLAY")
            .ok()
            .and_then(|name| display_path(&runtime, &name))
            .ok_or(Mode::Unavailable)?;
        if !clean_path(&runtime) || !clean_path(&data) {
            return Err(Mode::Unavailable);
        }
        let meta = fs::symlink_metadata(&runtime).map_err(|_| Mode::Unavailable)?;
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
            return Err(Mode::Unavailable);
        }
        let home = fs_safe::resolve_home_dir_trusted().map_err(|_| Mode::Unavailable)?;
        let bus = Address::session().map_err(|_| Mode::Unavailable)?;
        for path in [display.as_path(), local_socket(&bus)?] {
            let socket = fs::symlink_metadata(path).map_err(|_| Mode::Unavailable)?;
            if !socket.file_type().is_socket() || socket.uid() != uid {
                return Err(Mode::Unavailable);
            }
        }
        if !clean_path(&home) {
            return Err(Mode::Unavailable);
        }
        let pulse = env::var_os("PULSE_RUNTIME_PATH")
            .map(PathBuf::from)
            .filter(|path| clean_path(path) && path.starts_with(&runtime));
        Ok(Self {
            uid,
            runtime,
            data,
            display,
            home,
            bus,
            pulse,
        })
    }
}

/// Waydroid is normally a script, sometimes reached via a distributor-owned
/// symlink. Check the original and resolved system directories and image.
/// Dispatch pins this absolute image, independent of the caller’s PATH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Image {
    pub path: PathBuf,
    pub resolved: PathBuf,
    pub dev: u64,
    pub ino: u64,
    pub modified: (i64, i64),
}

impl Image {
    pub(super) fn trusted(program: &str) -> Result<Self, Mode> {
        let path = cmd_env::resolve_polkit_target(program).ok_or(Mode::Missing)?;
        let real = path.canonicalize().map_err(|_| Mode::Unavailable)?;
        for parent in path.ancestors().skip(1).chain(real.ancestors().skip(1)) {
            let m = fs::symlink_metadata(parent).map_err(|_| Mode::Unavailable)?;
            if !m.is_dir() || m.uid() != 0 || m.mode() & 0o022 != 0 {
                return Err(Mode::Unavailable);
            }
        }
        let m = fs::symlink_metadata(&real).map_err(|_| Mode::Unavailable)?;
        if !m.is_file() || m.uid() != 0 || m.mode() & 0o6022 != 0 || m.mode() & 0o111 == 0 {
            return Err(Mode::Unavailable);
        }
        Ok(Self {
            path,
            resolved: real,
            dev: m.dev(),
            ino: m.ino(),
            modified: (m.mtime(), m.mtime_nsec()),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Observation {
    pub mode: Mode,
    pub manager: String,
    pub session_pid: Option<u32>,
    pub session_owner: Option<String>,
    pub caller: Caller,
    pub image: Image,
}

pub(super) fn classify(
    caller: &Caller,
    map: &HashMap<String, String>,
) -> Result<(Mode, Option<u32>), Mode> {
    // GetSession returns an empty dictionary for an initialized but idle
    // manager, not for permission errors, unknown states or failed calls.
    if map.is_empty() {
        return Ok((Mode::Idle, None));
    }
    if map.len() > 64
        || map
            .iter()
            .any(|(key, value)| key.len() > 128 || value.len() > 4096)
    {
        return Err(Mode::Unavailable);
    }
    let get = |field: &str| map.get(field).map(String::as_str).ok_or(Mode::Unavailable);
    if get("user_id")? != caller.uid.to_string()
        || Path::new(get("xdg_runtime_dir")?) != caller.runtime
        || Path::new(get("xdg_data_home")?) != caller.data
        || display_path(&caller.runtime, get("wayland_display")?).as_ref() != Some(&caller.display)
    {
        return Err(Mode::OtherSession);
    }
    let pid = get("pid")?
        .parse::<u32>()
        .ok()
        .filter(|v| *v > 0)
        .ok_or(Mode::Unavailable)?;
    match get("state")? {
        "RUNNING" => Ok((Mode::Running, Some(pid))),
        "FROZEN" => Ok((Mode::Frozen, Some(pid))),
        _ => Err(Mode::Unavailable),
    }
}

async fn manager() -> Result<(String, HashMap<String, String>), Mode> {
    // Do not direct identity checks at arbitrary remote addresses supplied
    // by a caller. The platform system bus is the only authority here.
    if let Some(address) = env::var_os("DBUS_SYSTEM_BUS_ADDRESS")
        && !matches!(
            address.to_str(),
            Some(
                "unix:path=/run/dbus/system_bus_socket"
                    | "unix:path=/var/run/dbus/system_bus_socket"
            )
        )
    {
        return Err(Mode::Unavailable);
    }
    let conn = Connection::system().await.map_err(|_| Mode::Unavailable)?;
    let bus = DBusProxy::new(&conn).await.map_err(|_| Mode::Unavailable)?;
    let name = BusName::try_from(SERVICE).map_err(|_| Mode::Unavailable)?;
    if !bus
        .name_has_owner(name.clone())
        .await
        .map_err(|_| Mode::Unavailable)?
    {
        return Err(Mode::ServiceStopped);
    }
    let owner = bus
        .get_name_owner(name.clone())
        .await
        .map_err(|_| Mode::Unavailable)?;
    let unique = BusName::try_from(owner.as_str()).map_err(|_| Mode::Unavailable)?;
    if bus
        .get_connection_unix_user(unique.clone())
        .await
        .map_err(|_| Mode::Unavailable)?
        != 0
    {
        return Err(Mode::Unavailable);
    }
    let proxy: Proxy<'_> = Builder::new(&conn)
        .destination(unique)
        .interface(INTERFACE)
        .path(OBJECT)
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(|_| Mode::Unavailable)?;
    let details: HashMap<String, String> = proxy
        .call_with_flags("GetSession", MethodFlags::NO_AUTO_START, &())
        .await
        .map_err(|_| Mode::Unavailable)?
        .ok_or(Mode::Unavailable)?;
    if bus
        .get_name_owner(name)
        .await
        .map_err(|_| Mode::Unavailable)?
        != owner
    {
        return Err(Mode::Unavailable);
    }
    Ok((owner.to_string(), details))
}

/// The CLI checks id.waydro.Session on the user bus before asking the
/// system service to thaw or start the guest. Both authorities must agree
/// on the exact process; a stale user-bus name is not an idle session.
pub(super) fn consistent_session(
    uid: u32,
    expected: Option<u32>,
    actual: Option<(u32, u32)>,
) -> Result<(), Mode> {
    match (expected, actual) {
        (None, None) => Ok(()),
        (Some(pid), Some((owner, seen))) if owner == uid && pid == seen => Ok(()),
        (_, Some((owner, _))) if owner != uid => Err(Mode::OtherSession),
        _ => Err(Mode::Unavailable),
    }
}

async fn session_owner(caller: &Caller, pid: Option<u32>) -> Result<Option<String>, Mode> {
    let conn = zbus::connection::Builder::address(caller.bus.clone())
        .build()
        .await
        .map_err(|_| Mode::Unavailable)?;
    let bus = DBusProxy::new(&conn).await.map_err(|_| Mode::Unavailable)?;
    let name = BusName::try_from("id.waydro.Session").map_err(|_| Mode::Unavailable)?;
    if !bus
        .name_has_owner(name.clone())
        .await
        .map_err(|_| Mode::Unavailable)?
    {
        consistent_session(caller.uid, pid, None)?;
        return Ok(None);
    }
    let owner = bus
        .get_name_owner(name.clone())
        .await
        .map_err(|_| Mode::Unavailable)?;
    let unique = BusName::try_from(owner.as_str()).map_err(|_| Mode::Unavailable)?;
    let uid = bus
        .get_connection_unix_user(unique.clone())
        .await
        .map_err(|_| Mode::Unavailable)?;
    let seen = bus
        .get_connection_unix_process_id(unique)
        .await
        .map_err(|_| Mode::Unavailable)?;
    consistent_session(caller.uid, pid, Some((uid, seen)))?;
    if bus
        .get_name_owner(name)
        .await
        .map_err(|_| Mode::Unavailable)?
        != owner
    {
        return Err(Mode::Unavailable);
    }
    Ok(Some(owner.to_string()))
}

async fn observe() -> Result<Observation, Mode> {
    let (image, caller) = tokio::task::spawn_blocking(|| {
        Ok::<_, Mode>((Image::trusted("waydroid")?, Caller::current()?))
    })
    .await
    .map_err(|_| Mode::Unavailable)??;
    let (manager, details) = manager().await?;
    let (mode, session_pid) = classify(&caller, &details)?;
    let session_owner = session_owner(&caller, session_pid).await?;
    Ok(Observation {
        mode,
        session_owner,
        manager,
        session_pid,
        caller,
        image,
    })
}

pub async fn probe_waydroid_session_status() -> WaydroidSessionStatus {
    let result = tokio::time::timeout(DEADLINE, observe())
        .await
        .unwrap_or(Err(Mode::Unavailable));
    let mode = match &result {
        Ok(observation) => observation.mode,
        Err(mode) => *mode,
    };
    let active = matches!(mode, Mode::Running | Mode::Frozen);
    WaydroidSessionStatus {
        waydroid_installed: mode != Mode::Missing,
        session_running: active,
        container_running: mode == Mode::Running,
        session_state: match mode {
            Mode::Idle | Mode::ServiceStopped => "STOPPED",
            Mode::Running | Mode::Frozen => "RUNNING",
            _ => "",
        }
        .into(),
        container_state: match mode {
            Mode::Running => "RUNNING",
            Mode::Frozen => "FROZEN",
            _ => "",
        }
        .into(),
        mode,
        observation: result.ok(),
        ..WaydroidSessionStatus::default()
    }
}
