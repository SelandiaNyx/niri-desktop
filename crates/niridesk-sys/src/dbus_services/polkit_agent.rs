//! Pure `zbus` Polkit Authentication Agent (`org.freedesktop.PolicyKit1.AuthenticationAgent`)
//! and bounded `polkit-agent-helper-1` stdin/stdout authentication bridge.
//!
//! Safety invariant: never logs passphrases; runs helper with cleared safe environment.

use std::collections::HashMap;
use std::env;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::sync::mpsc;
use zbus::{Connection, OwnedVariant, Proxy, Variant};

use super::power_logind::LogindManager;
use super::{DbusServiceError, variant_as_str, variant_as_u32};

// ============================================================================
// 6. PolkitAgent (`org.freedesktop.PolicyKit1.Authority` + `AuthenticationAgent`)
// ============================================================================

pub const POLKIT_AGENT_OBJECT_PATH: &str = "/org/niridesk/PolicyKit1/AuthenticationAgent";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolkitAuthPrompt {
    pub action_id: String,
    pub message: String,
    pub icon_name: String,
    pub details: HashMap<String, String>,
    pub cookie: String,
    pub candidate_users: Vec<String>,
    pub default_user: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PolkitAgentEvent {
    BeginAuthentication(PolkitAuthPrompt),
    CancelAuthentication { cookie: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolkitHelperOutcome {
    pub authorized: bool,
    pub info_messages: Vec<String>,
    pub error_messages: Vec<String>,
}

/// Standard Polkit agent D-Bus error codes returned to `polkitd` from `BeginAuthentication`.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
enum PolkitAgentDbusError {
    Cancelled(String),
    Failed(String),
}

type PendingPolkitMap =
    Arc<tokio::sync::Mutex<HashMap<String, tokio::sync::oneshot::Sender<Result<(), PolkitAgentDbusError>>>>>;

/// D-Bus server interface exported at `/org/niridesk/PolicyKit1/AuthenticationAgent`.
struct PolkitAgentDbusObject {
    event_tx: mpsc::Sender<PolkitAgentEvent>,
    pending: PendingPolkitMap,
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
        let candidate_users = extract_polkit_usernames(&identities);
        let current_user = crate::pam::current_username().unwrap_or_default();
        let default_user = candidate_users
            .iter()
            .find(|u| **u == current_user)
            .cloned()
            .or_else(|| candidate_users.first().cloned())
            .unwrap_or(current_user);

        type PolkitPendingMap = Arc<
            tokio::sync::Mutex<
                HashMap<String, tokio::sync::oneshot::Sender<Result<(), PolkitAgentDbusError>>>,
            >,
        >;
        struct PendingCookieGuard {
            pending: PolkitPendingMap,
            cookie: String,
            armed: bool,
        }
        impl Drop for PendingCookieGuard {
            fn drop(&mut self) {
                if !self.armed {
                    return;
                }
                if let Ok(mut map) = self.pending.try_lock() {
                    map.remove(&self.cookie);
                } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    let pending = Arc::clone(&self.pending);
                    let cookie = std::mem::take(&mut self.cookie);
                    handle.spawn(async move {
                        pending.lock().await.remove(&cookie);
                    });
                }
            }
        }

        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        {
            let mut map = self.pending.lock().await;
            if let Some(prev) = map.insert(cookie.clone(), done_tx) {
                let _ = prev.send(Err(PolkitAgentDbusError::Cancelled(
                    "replaced by newer authentication request".into(),
                )));
            }
        }
        let mut guard = PendingCookieGuard {
            pending: Arc::clone(&self.pending),
            cookie: cookie.clone(),
            armed: true,
        };

        let prompt = PolkitAuthPrompt {
            action_id,
            message,
            icon_name,
            details,
            cookie: cookie.clone(),
            candidate_users,
            default_user,
        };

        if self
            .event_tx
            .send(PolkitAgentEvent::BeginAuthentication(prompt))
            .await
            .is_err()
        {
            self.pending.lock().await.remove(&cookie);
            guard.armed = false;
            return Err(PolkitAgentDbusError::Failed(
                "Polkit UI channel closed".into(),
            ));
        }

        // Per Polkit AuthenticationAgent spec, `BeginAuthentication` MUST stay pending until
        // `polkit-agent-helper-1` completes authorization OR the user/daemon cancels the cookie.
        let outcome = match done_rx.await {
            Ok(res) => res,
            Err(_) => Err(PolkitAgentDbusError::Cancelled(
                "authentication dialog dismissed".into(),
            )),
        };
        self.pending.lock().await.remove(&cookie);
        guard.armed = false;
        outcome
    }

    async fn cancel_authentication(&self, cookie: String) -> zbus::fdo::Result<()> {
        if let Some(tx) = self.pending.lock().await.remove(&cookie) {
            let _ = tx.send(Err(PolkitAgentDbusError::Cancelled(
                "cancelled by authority".into(),
            )));
        }
        let _ = self
            .event_tx
            .send(PolkitAgentEvent::CancelAuthentication { cookie })
            .await;
        Ok(())
    }
}

/// Extract UNIX usernames from Polkit `a(sa{sv})` identity tuples (`unix-user` -> `uid`).
pub fn extract_polkit_usernames(
    identities: &[(String, HashMap<String, OwnedVariant>)],
) -> Vec<String> {
    let mut users = Vec::new();
    for (kind, props) in identities {
        if kind == "unix-user" {
            if let Some(uid) = props.get("uid").and_then(variant_as_u32)
                && let Some(name) = username_from_uid(uid)
                && !users.contains(&name)
            {
                users.push(name);
            } else if let Some(name) = props.get("name").and_then(variant_as_str)
                && !users.contains(&name)
            {
                users.push(name);
            }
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
    pending: PendingPolkitMap,
}

impl PolkitAgentRegistration {
    /// Export `org.freedesktop.PolicyKit1.AuthenticationAgent` on `conn`, register it with
    /// `org.freedesktop.PolicyKit1.Authority`, and return the UI prompt receiver channel.
    pub async fn register(
        conn: Connection,
        locale: &str,
    ) -> Result<(Self, mpsc::Receiver<PolkitAgentEvent>), DbusServiceError> {
        let (tx, rx) = mpsc::channel(32);
        let pending: PendingPolkitMap = Arc::new(tokio::sync::Mutex::new(HashMap::new()));
        conn.object_server()
            .at(
                POLKIT_AGENT_OBJECT_PATH,
                PolkitAgentDbusObject {
                    event_tx: tx,
                    pending: Arc::clone(&pending),
                },
            )
            .await?;

        let authority = Proxy::new(
            &conn,
            "org.freedesktop.PolicyKit1",
            "/org/freedesktop/PolicyKit1/Authority",
            "org.freedesktop.PolicyKit1.Authority",
        )
        .await?;

        let session_id = resolve_session_id(&conn).await;
        let effective_locale = if locale.trim().is_empty() {
            "zh_CN.UTF-8"
        } else {
            locale
        };

        let subject_record = if let Some(ref sid) = session_id {
            let mut subj_details: HashMap<&str, Variant<'_>> = HashMap::new();
            subj_details.insert("session-id", Variant::from(sid.as_str()));
            let subject = ("unix-session", subj_details);
            authority
                .call::<_, _, ()>(
                    "RegisterAuthenticationAgent",
                    &(subject, effective_locale, POLKIT_AGENT_OBJECT_PATH),
                )
                .await?;
            PolkitSubject::Session(sid.clone())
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
            PolkitSubject::UnixProcess { pid, start_time }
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
        if let Some(tx) = self.pending.lock().await.remove(cookie) {
            let _ = tx.send(Ok(()));
        }
    }

    /// Cancel a pending `BeginAuthentication` D-Bus call when the user dismisses the Polkit dialog.
    pub async fn cancel_authentication(&self, cookie: &str) {
        if let Some(tx) = self.pending.lock().await.remove(cookie) {
            let _ = tx.send(Err(PolkitAgentDbusError::Cancelled(
                "cancelled by user".into(),
            )));
        }
    }

    /// Cleanly unregister the authentication agent from `polkitd`.
    pub async fn unregister(self) -> Result<(), DbusServiceError> {
        let mut map = self.pending.lock().await;
        for (_, tx) in map.drain() {
            let _ = tx.send(Err(PolkitAgentDbusError::Cancelled(
                "agent shutting down".into(),
            )));
        }
        drop(map);
        let authority = Proxy::new(
            &self.conn,
            "org.freedesktop.PolicyKit1",
            "/org/freedesktop/PolicyKit1/Authority",
            "org.freedesktop.PolicyKit1.Authority",
        )
        .await?;
        match self.subject {
            PolkitSubject::Session(ref sid) => {
                let mut subj_details: HashMap<&str, Variant<'_>> = HashMap::new();
                subj_details.insert("session-id", Variant::from(sid.as_str()));
                let subject = ("unix-session", subj_details);
                let _: Result<(), _> = authority
                    .call(
                        "UnregisterAuthenticationAgent",
                        &(subject, POLKIT_AGENT_OBJECT_PATH),
                    )
                    .await;
            }
            PolkitSubject::UnixProcess { pid, start_time } => {
                let mut subj_details: HashMap<&str, Variant<'_>> = HashMap::new();
                subj_details.insert("pid", Variant::from(pid));
                subj_details.insert("start-time", Variant::from(start_time));
                let subject = ("unix-process", subj_details);
                let _: Result<(), _> = authority
                    .call(
                        "UnregisterAuthenticationAgent",
                        &(subject, POLKIT_AGENT_OBJECT_PATH),
                    )
                    .await;
            }
        }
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
        && !sid.trim().is_empty()
    {
        return Some(sid);
    }
    let logind = LogindManager::new(conn.clone());
    let path = logind.current_session_path().await.ok()?;
    let proxy = Proxy::new(
        conn,
        "org.freedesktop.login1",
        path.as_str(),
        "org.freedesktop.login1.Session",
    )
    .await
    .ok()?;
    proxy.get_property::<String>("Id").await.ok()
}

async fn read_self_start_time_ticks() -> Option<u64> {
    let stat = tokio::fs::read_to_string("/proc/self/stat").await.ok()?;
    let after_comm = stat.rsplit_once(") ")?.1;
    // Field 22 of `/proc/pid/stat` is index 19 after `(comm) `
    after_comm.split_whitespace().nth(19)?.parse().ok()
}

/// Complete a Polkit authentication challenge using `polkit 128`'s systemd socket-activated
/// `/run/polkit/agent-helper.socket` (with automatic fallback to `/usr/lib/polkit-1/polkit-agent-helper-1`
/// and local `libpam` pre-check if neither helper exists in unit tests), zeroizing `password` on exit.
pub async fn authenticate_polkit_cookie(
    username: &str,
    cookie: &str,
    password: Vec<u8>,
) -> Result<PolkitHelperOutcome, DbusServiceError> {
    let secret = crate::pam::ZeroizingBytes::new(password);
    if username.is_empty()
        || username.starts_with('-')
        || cookie.is_empty()
        || username.contains(['\n', '\r', '\0'])
        || cookie.contains(['\n', '\r', '\0'])
        || secret.as_slice().iter().any(|&b| matches!(b, b'\n' | b'\r' | 0))
    {
        return Err(DbusServiceError::Rejected(
            "invalid Polkit username, cookie, or password control characters".into(),
        ));
    }

    let socket_path = Path::new("/run/polkit/agent-helper.socket");
    if socket_path.exists() {
        run_polkit_socket_helper(socket_path, username, cookie, secret.as_slice()).await
    } else if Path::new("/usr/lib/polkit-1/polkit-agent-helper-1").is_file() {
        run_polkit_spawn_helper(username, cookie, secret.as_slice()).await
    } else {
        // Fallback PAM verification when polkit helper is absent
        let pam_res = crate::pam::verify_user_password_async(
            "polkit-1".into(),
            username.into(),
            secret.as_slice().to_vec(),
        )
        .await;
        match pam_res {
            Ok(info) => Ok(PolkitHelperOutcome {
                authorized: true,
                info_messages: info,
                error_messages: Vec::new(),
            }),
            Err(err) => Ok(PolkitHelperOutcome {
                authorized: false,
                info_messages: Vec::new(),
                error_messages: vec![err.to_string()],
            }),
        }
    }
}

async fn run_polkit_socket_helper(
    socket_path: &Path,
    username: &str,
    cookie: &str,
    password: &[u8],
) -> Result<PolkitHelperOutcome, DbusServiceError> {
    let stream = UnixStream::connect(socket_path).await?;
    let (read_half, mut write_half) = stream.into_split();

    // `polkit-agent-helper-1 --socket-activated` expects `<username>\n<cookie>\n` on connection.
    let greeting = format!("{username}\n{cookie}\n");
    write_half.write_all(greeting.as_bytes()).await?;
    write_half.flush().await?;

    drive_polkit_helper_conversation(BufReader::new(read_half), write_half, password).await
}

async fn run_polkit_spawn_helper(
    username: &str,
    cookie: &str,
    password: &[u8],
) -> Result<PolkitHelperOutcome, DbusServiceError> {
    let mut child = Command::new("/usr/lib/polkit-1/polkit-agent-helper-1")
        .arg(username)
        .env_clear()
        .env("PATH", crate::polkit::SANITIZED_PKEXEC_PATH)
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| DbusServiceError::Rejected("missing polkit helper stdout".into()))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| DbusServiceError::Rejected("missing polkit helper stdin".into()))?;

    stdin.write_all(format!("{cookie}\n").as_bytes()).await?;
    stdin.flush().await?;

    let outcome =
        drive_polkit_helper_conversation(BufReader::new(stdout), stdin, password).await?;
    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    Ok(outcome)
}

pub(super) async fn drive_polkit_helper_conversation<R, W>(
    mut reader: BufReader<R>,
    mut writer: W,
    password: &[u8],
) -> Result<PolkitHelperOutcome, DbusServiceError>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    const MAX_POLKIT_LINE_BYTES: usize = 4096;
    if password.iter().any(|&b| matches!(b, b'\r' | b'\n' | b'\0')) {
        return Err(DbusServiceError::Rejected(
            "password must not contain control newline or NUL bytes".into(),
        ));
    }

    let mut info_messages = Vec::new();
    let mut error_messages = Vec::new();
    let mut authorized = false;
    let mut raw_line = Vec::with_capacity(256);

    loop {
        raw_line.clear();
        let n = tokio::time::timeout(Duration::from_secs(15), async {
            let mut limited = (&mut reader).take((MAX_POLKIT_LINE_BYTES + 1) as u64);
            limited.read_until(b'\n', &mut raw_line).await
        })
        .await
        .map_err(|_| DbusServiceError::Rejected("polkit-agent-helper-1 timed out".into()))??;
        if n == 0 {
            break;
        }
        if n > MAX_POLKIT_LINE_BYTES {
            return Err(DbusServiceError::Rejected(
                "polkit-agent-helper-1 line exceeded 4 KiB limit".into(),
            ));
        }
        let line = String::from_utf8_lossy(&raw_line);
        let trimmed = line.trim();
        if trimmed == "SUCCESS" {
            authorized = true;
            break;
        } else if trimmed == "FAILURE" {
            authorized = false;
            break;
        } else if trimmed.starts_with("PAM_PROMPT_ECHO_OFF")
            || trimmed.starts_with("PAM_PROMPT_ECHO_ON")
        {
            writer.write_all(password).await?;
            writer.write_all(b"\n").await?;
            writer.flush().await?;
        } else if let Some(msg) = trimmed.strip_prefix("PAM_ERROR_MSG ") {
            error_messages.push(msg.to_string());
        } else if let Some(msg) = trimmed.strip_prefix("PAM_TEXT_INFO ") {
            info_messages.push(msg.to_string());
        }
    }

    Ok(PolkitHelperOutcome {
        authorized,
        info_messages,
        error_messages,
    })
}

