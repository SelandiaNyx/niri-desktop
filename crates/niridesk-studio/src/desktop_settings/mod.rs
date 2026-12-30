//! GSettings runs in a bounded, unprivileged copy of this binary before
//! GTK starts. Non-persistent backends, unknown profiles and missing session
//! buses cannot produce success. Nothing runs when a page is opened.

mod protocol;
#[cfg(test)]
mod tests;
mod worker;

use niridesk_sys::{fs_safe, polkit::run_command_output_bounded_async};
use protocol::Request;
pub(crate) use protocol::{Issue, Key, State, Value};
use std::{env, io::Write, time::Duration};

pub const ARG: &str = "--private-desktop-setting";
const PAYLOAD: &str = "NIRIDESK_INTERNAL_SETTING";
const LIMIT: usize = 8192;

pub fn run() -> i32 {
    let Some(request) = env::var(PAYLOAD)
        .ok()
        .filter(|v| v.len() <= LIMIT)
        .and_then(|v| serde_json::from_str::<Request>(&v).ok())
    else {
        return 2;
    };
    let result = worker::execute(request);
    if serde_json::to_vec(&result)
        .ok()
        .filter(|v| v.len() <= LIMIT)
        .is_some_and(|v| std::io::stdout().write_all(&v).is_ok())
    {
        0
    } else {
        1
    }
}

// Check both sides of the process boundary before initializing GIO. A
// missing named dconf profile can otherwise emit a fatal warning and select
// an empty backend before we even see the unsupported configuration.
fn check_backend(get: impl Fn(&str) -> Option<std::ffi::OsString>) -> Result<(), Issue> {
    if get("GSETTINGS_BACKEND").is_some_and(|s| s != "dconf")
        || [
            "DCONF_PROFILE",
            "GSETTINGS_SCHEMA_DIR",
            "GIO_EXTRA_MODULES",
            "GIO_MODULE_DIR",
        ]
        .iter()
        .any(|name| get(name).is_some())
    {
        return Err(Issue::Backend);
    }
    Ok(())
}

fn command(request: &Request) -> Result<tokio::process::Command, Issue> {
    check_backend(|name| env::var_os(name))?;
    let home = fs_safe::resolve_home_dir_trusted().map_err(|_| Issue::Backend)?;
    let mut cmd = niridesk_sys::sanitized_tokio_reexec();
    let payload = serde_json::to_string(request).map_err(|_| Issue::Unsupported)?;
    if payload.len() > LIMIT {
        return Err(Issue::Unsupported);
    }
    // Request content is private to the user, never a CLI argument. GIO is
    // not allowed to autolaunch a session bus or spawn a shell helper.
    cmd.arg(ARG)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .env(PAYLOAD, payload)
        .env("GIO_USE_VFS", "local");
    for name in [
        "DBUS_SESSION_BUS_ADDRESS",
        "XDG_RUNTIME_DIR",
        "XDG_CONFIG_HOME",
        "XDG_DATA_DIRS",
        "XDG_DATA_HOME",
        "XDG_CONFIG_DIRS",
        "XDG_CACHE_HOME",
        "GSETTINGS_BACKEND",
    ] {
        if let Some(v) = env::var_os(name) {
            cmd.env(name, v);
        }
    }
    // Start no bus when the session did not advertise one. A pre-existing
    // XDG runtime socket is also conventional for systemd user sessions.
    if env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none()
        && let Some(runtime) = env::var_os("XDG_RUNTIME_DIR")
        && let Some(path) = std::path::Path::new(&runtime).join("bus").to_str()
    {
        cmd.env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={path}"));
    }
    Ok(cmd)
}

async fn request(req: Request) -> Result<State, Issue> {
    let cmd = command(&req)?;
    let out =
        run_command_output_bounded_async(cmd, Duration::from_secs(5), LIMIT + 1, "desktop setting")
            .await
            .map_err(|_| Issue::Unverified)?;
    if !out.status.success() || out.stdout.len() > LIMIT || !out.stderr.is_empty() {
        return Err(Issue::Unverified);
    }
    serde_json::from_slice(&out.stdout).map_err(|_| Issue::Unverified)?
}

pub(crate) async fn inspect(key: Key) -> Result<State, Issue> {
    let state = request(Request::Inspect(key)).await?;
    if state.key != key {
        return Err(Issue::Unverified);
    }
    Ok(state)
}

#[derive(Clone)]
pub(crate) struct Receipt {
    pub before: State,
    pub after: State,
}

impl Receipt {
    pub fn inverse(&self, now: &State) -> Result<Option<Value>, Issue> {
        if &self.after != now {
            return Err(Issue::Changed);
        }
        now.validate(&self.before.user)?;
        Ok(self.before.user.clone())
    }
}

pub(crate) async fn commit(prior: State, next: Option<Value>) -> Result<Receipt, Issue> {
    prior.validate(&next)?;
    if prior.user == next {
        return Err(Issue::Changed);
    }
    let expected = prior.expected(next.clone());
    let actual = request(Request::Change {
        prior: prior.clone(),
        next,
    })
    .await?;
    // Settings::sync() flushes the write queue but has no success result.
    // A fresh process must independently observe BOTH the inherited/effective
    // value and presence of an explicit override. Never retry or overwrite
    // another application's intervening change after an unknown outcome.
    if actual != expected || inspect(prior.key).await.ok().as_ref() != Some(&expected) {
        return Err(Issue::Unverified);
    }
    Ok(Receipt {
        before: prior,
        after: actual,
    })
}
