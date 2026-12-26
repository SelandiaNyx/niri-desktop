//! `org.freedesktop.PolicyKit1.AuthenticationAgent` D-Bus object export, registration lifecycle,
//! and bounded `unix-user` identity resolution for `dbus_services::polkit_agent`.
//!
//! - **What this file owns**: `PolkitAgentDbusObject`, `extract_polkit_usernames`,
//!   `username_from_uid` (`getpwuid_r`), `PolkitAgentRegistration`, and subject resolution.
//! - **Explicitly does NOT own**: Password verification (`helper.rs`) or sanitization rules
//!   (`sanitize.rs`).
//! - **Timeout & isolation invariant**: Every pending `BeginAuthentication` call is bounded by
//!   `POLKIT_SESSION_TIMEOUT`; UI channel sends use `POLKIT_EVENT_SEND_TIMEOUT` so a stalled UI
//!   cannot block `polkitd`; dropping `PolkitAgentRegistration` cancels lingering waiters.

use std::collections::HashMap;
use std::env;
use std::path::Path;
use std::time::Duration;

use tokio::sync::mpsc;
use zbus::{Connection, OwnedVariant, Proxy, Variant};

use super::super::power_logind::LogindManager;
use super::super::{
    DBUS_CALL_TIMEOUT, DbusServiceError, variant_as_str, variant_as_u32, with_dbus_timeout,
};
use super::pending::{PendingRegistry, PolkitAgentDbusError};
use super::sanitize::{
    MAX_POLKIT_CANDIDATE_USERS, MAX_POLKIT_IDENTITIES, build_sanitized_prompt, is_valid_cookie,
    is_valid_session_id, is_valid_username, sanitize_locale,
};
use super::{POLKIT_AGENT_OBJECT_PATH, PolkitAgentEvent};

const POLKIT_EVENT_CHANNEL_CAP: usize = 32;
const POLKIT_EVENT_SEND_TIMEOUT: Duration = Duration::from_secs(5);
const POLKIT_SESSION_TIMEOUT: Duration = Duration::from_secs(300);

/// D-Bus server interface exported at `/org/niridesk/PolicyKit1/AuthenticationAgent`.
struct PolkitAgentDbusObject {
    event_tx: mpsc::Sender<PolkitAgentEvent>,
    pending: PendingRegistry,
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl PolkitAgentDbusObject {
    async fn begin_authentication(
        &self,
        action_id: String,
        message: String,
        icon_name: String,
        details: HashMap<String, String>,
        cookie: String,
        identities: Vec<(String, HashMap<String, OwnedVariant>)>,
    ) -> Result<(), PolkitAgentDbusError> {
        if !is_valid_cookie(&cookie) {
            return Err(PolkitAgentDbusError::Failed("invalid Polkit cookie".into()));
        }

        let candidate_users = extract_polkit_usernames(&identities);
        let current_user = crate::pam::current_username().unwrap_or_default();
        let default_user = candidate_users
            .iter()
            .find(|u| **u == current_user)
            .cloned()
            .or_else(|| candidate_users.first().cloned())
            .unwrap_or(current_user);

        let (guard, done_rx) = self.pending.insert_or_replace(cookie.clone()).await?;
        let prompt = build_sanitized_prompt(
            action_id,
            message,
            icon_name,
            details,
            cookie,
            candidate_users,
            default_user,
        );

        let send_res = tokio::time::timeout(
            POLKIT_EVENT_SEND_TIMEOUT,
            self.event_tx
                .send(PolkitAgentEvent::BeginAuthentication(prompt)),
        )
        .await;
        if !matches!(send_res, Ok(Ok(()))) {
            guard.disarm_and_remove().await;
            let msg = if send_res.is_err() {
                "Polkit UI channel timed out"
            } else {
                "Polkit UI channel closed"
            };
            return Err(PolkitAgentDbusError::Failed(msg.into()));
        }

        // Per Polkit AuthenticationAgent spec, `BeginAuthentication` MUST stay pending until
        // `polkit-agent-helper-1` completes authorization OR the user/daemon cancels the cookie.
        let outcome = match tokio::time::timeout(POLKIT_SESSION_TIMEOUT, done_rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(PolkitAgentDbusError::Cancelled(
                "authentication dialog dismissed".into(),
            )),
            Err(_) => Err(PolkitAgentDbusError::Cancelled(
                "authentication timed out".into(),
            )),
        };
        guard.disarm_and_remove().await;
        outcome
    }

    async fn cancel_authentication(&self, cookie: String) -> zbus::fdo::Result<()> {
        if !is_valid_cookie(&cookie) {
            return Ok(());
        }
        self.pending.cancel(&cookie, "cancelled by authority").await;
        let _ = tokio::time::timeout(
            POLKIT_EVENT_SEND_TIMEOUT,
            self.event_tx
                .send(PolkitAgentEvent::CancelAuthentication { cookie }),
        )
        .await;
        Ok(())
    }
}

/// Extract UNIX usernames from Polkit `a(sa{sv})` identity tuples (`unix-user` -> `uid`).
///
/// Caps scanned tuples and returned usernames to avoid unbounded work on malformed payloads while
/// keeping valid raw usernames verbatim for PAM/helper submission.
pub fn extract_polkit_usernames(
    identities: &[(String, HashMap<String, OwnedVariant>)],
) -> Vec<String> {
    let mut users = Vec::new();
    for (kind, props) in identities.iter().take(MAX_POLKIT_IDENTITIES) {
        if users.len() >= MAX_POLKIT_CANDIDATE_USERS {
            break;
        }
        if kind != "unix-user" {
            continue;
        }
        if let Some(uid) = props.get("uid").and_then(variant_as_u32)
            && let Some(name) = username_from_uid(uid)
            && is_valid_username(&name)
            && !users.contains(&name)
        {
            users.push(name);
        } else if let Some(name) = props.get("name").and_then(variant_as_str)
            && is_valid_username(&name)
            && !users.contains(&name)
        {
            users.push(name);
        }
    }
    users
}

fn username_from_uid(uid: u32) -> Option<String> {
    let mut pwd = libc::passwd {
        pw_name: std::ptr::null_mut(),
        pw_passwd: std::ptr::null_mut(),
        pw_uid: 0,
        pw_gid: 0,
        pw_gecos: std::ptr::null_mut(),
        pw_dir: std::ptr::null_mut(),
        pw_shell: std::ptr::null_mut(),
    };
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    let mut buf = vec![0_u8; 4096];
    // SAFETY: `pwd`, `buf`, and `result` are valid writable buffers owned by this frame.
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            &raw mut pwd,
            buf.as_mut_ptr().cast::<std::ffi::c_char>(),
            buf.len(),
            &raw mut result,
        )
    };
    if rc == 0 && !result.is_null() && !pwd.pw_name.is_null() {
        // SAFETY: `pwd.pw_name` points to a NUL-terminated string inside `buf`.
        let name = unsafe { std::ffi::CStr::from_ptr(pwd.pw_name) }
            .to_string_lossy()
            .into_owned();
        if !name.is_empty() {
            return Some(name);
        }
    }
    None
}

enum PolkitSubject {
    Session(String),
    UnixProcess { pid: u32, start_time: u64 },
}

/// Active Polkit authentication agent registration handle on the system D-Bus.
pub struct PolkitAgentRegistration {
    conn: Connection,
    subject: PolkitSubject,
    pending: PendingRegistry,
}

impl Drop for PolkitAgentRegistration {
    fn drop(&mut self) {
        self.pending.try_drain_all("agent dropped");
    }
}

impl PolkitAgentRegistration {
    /// Export `org.freedesktop.PolicyKit1.AuthenticationAgent` on `conn`, register it with
    /// `org.freedesktop.PolicyKit1.Authority`, and return the UI prompt receiver channel.
    pub async fn register(
        conn: Connection,
        locale: &str,
    ) -> Result<(Self, mpsc::Receiver<PolkitAgentEvent>), DbusServiceError> {
        let (tx, rx) = mpsc::channel(POLKIT_EVENT_CHANNEL_CAP);
        let pending = PendingRegistry::new();
        conn.object_server()
            .at(
                POLKIT_AGENT_OBJECT_PATH,
                PolkitAgentDbusObject {
                    event_tx: tx,
                    pending: pending.clone(),
                },
            )
            .await?;

        let session_id = resolve_session_id(&conn).await;
        let effective_locale = sanitize_locale(locale);

        let subject_record = with_dbus_timeout(
            DBUS_CALL_TIMEOUT,
            "Polkit RegisterAuthenticationAgent",
            async {
                let authority = Proxy::new(
                    &conn,
                    "org.freedesktop.PolicyKit1",
                    "/org/freedesktop/PolicyKit1/Authority",
                    "org.freedesktop.PolicyKit1.Authority",
                )
                .await?;
                if let Some(ref sid) = session_id {
                    let mut subj_details: HashMap<&str, Variant<'_>> = HashMap::new();
                    subj_details.insert("session-id", Variant::from(sid.as_str()));
                    let subject = ("unix-session", subj_details);
                    authority
                        .call::<_, _, ()>(
                            "RegisterAuthenticationAgent",
                            &(subject, effective_locale, POLKIT_AGENT_OBJECT_PATH),
                        )
                        .await?;
                    Ok(PolkitSubject::Session(sid.clone()))
                } else {
                    let pid = std::process::id();
                    let start_time = read_self_start_time_ticks().await.unwrap_or(1);
                    let mut subj_details: HashMap<&str, Variant<'_>> = HashMap::new();
                    subj_details.insert("pid", Variant::from(pid));
                    subj_details.insert("start-time", Variant::from(start_time));
                    let subject = ("unix-process", subj_details);
                    authority
                        .call::<_, _, ()>(
                            "RegisterAuthenticationAgent",
                            &(subject, effective_locale, POLKIT_AGENT_OBJECT_PATH),
                        )
                        .await?;
                    Ok(PolkitSubject::UnixProcess { pid, start_time })
                }
            },
        )
        .await;
        let subject_record = match subject_record {
            Ok(subj) => subj,
            Err(err) => {
                let _ = conn
                    .object_server()
                    .remove::<PolkitAgentDbusObject, _>(POLKIT_AGENT_OBJECT_PATH)
                    .await;
                return Err(err);
            }
        };

        Ok((
            Self {
                conn,
                subject: subject_record,
                pending,
            },
            rx,
        ))
    }

    /// Complete a pending `BeginAuthentication` D-Bus call after `polkit-agent-helper-1` succeeds.
    pub async fn complete_authentication(&self, cookie: &str) {
        self.pending.complete(cookie).await;
    }

    /// Cancel a pending `BeginAuthentication` D-Bus call when the user dismisses the Polkit dialog.
    pub async fn cancel_authentication(&self, cookie: &str) {
        self.pending.cancel(cookie, "cancelled by user").await;
    }

    /// Cleanly unregister the authentication agent from `polkitd`.
    pub async fn unregister(self) -> Result<(), DbusServiceError> {
        self.pending.drain_all("agent shutting down").await;
        let conn = self.conn.clone();
        let subject = &self.subject;
        let _ = with_dbus_timeout(
            DBUS_CALL_TIMEOUT,
            "Polkit UnregisterAuthenticationAgent",
            async {
                let authority = Proxy::new(
                    &conn,
                    "org.freedesktop.PolicyKit1",
                    "/org/freedesktop/PolicyKit1/Authority",
                    "org.freedesktop.PolicyKit1.Authority",
                )
                .await?;
                match subject {
                    PolkitSubject::Session(sid) => {
                        let mut subj_details: HashMap<&str, Variant<'_>> = HashMap::new();
                        subj_details.insert("session-id", Variant::from(sid.as_str()));
                        let subject_arg = ("unix-session", subj_details);
                        let _: Result<(), _> = authority
                            .call(
                                "UnregisterAuthenticationAgent",
                                &(subject_arg, POLKIT_AGENT_OBJECT_PATH),
                            )
                            .await;
                    }
                    PolkitSubject::UnixProcess { pid, start_time } => {
                        let mut subj_details: HashMap<&str, Variant<'_>> = HashMap::new();
                        subj_details.insert("pid", Variant::from(*pid));
                        subj_details.insert("start-time", Variant::from(*start_time));
                        let subject_arg = ("unix-process", subj_details);
                        let _: Result<(), _> = authority
                            .call(
                                "UnregisterAuthenticationAgent",
                                &(subject_arg, POLKIT_AGENT_OBJECT_PATH),
                            )
                            .await;
                    }
                }
                Ok(())
            },
        )
        .await;
        let _ = self
            .conn
            .object_server()
            .remove::<PolkitAgentDbusObject, _>(POLKIT_AGENT_OBJECT_PATH)
            .await;
        Ok(())
    }
}

async fn resolve_session_id(conn: &Connection) -> Option<String> {
    if let Ok(sid) = env::var("XDG_SESSION_ID")
        && is_valid_session_id(sid.trim())
    {
        return Some(sid.trim().to_string());
    }
    let logind = LogindManager::new(conn.clone());
    let path = logind.current_session_path().await.ok()?;
    let sid = with_dbus_timeout(DBUS_CALL_TIMEOUT, "logind Session.Id", async {
        let proxy = Proxy::new(
            conn,
            "org.freedesktop.login1",
            path.as_str(),
            "org.freedesktop.login1.Session",
        )
        .await?;
        Ok(proxy.get_property::<String>("Id").await?)
    })
    .await
    .ok()?;
    is_valid_session_id(&sid).then_some(sid)
}

const MAX_PROC_SELF_STAT_BYTES: usize = 16 * 1024;

async fn read_self_start_time_ticks() -> Option<u64> {
    // Do not set `O_NOFOLLOW` on `/proc/*`: procfs paths may traverse symlinks.
    let stat = tokio::task::spawn_blocking(|| {
        crate::fs_safe::read_string_bounded_strict(
            Path::new("/proc/self/stat"),
            MAX_PROC_SELF_STAT_BYTES,
            false,
        )
    })
    .await
    .ok()?
    .ok()?;
    let after_comm = stat.rsplit_once(") ")?.1;
    // Field 22 of `/proc/pid/stat` is index 19 after `(comm) `
    after_comm.split_whitespace().nth(19)?.parse().ok()
}
