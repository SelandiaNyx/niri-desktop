//! In-process real Unix-domain socket mock `greetd` server for automated tests & `--self-test`.
//!
//! ## Safety Boundary
//! - Refuses symlink socket paths via `symlink_metadata` so test cleanup can never unlink arbitrary
//!   files.
//! - Binds socket files with restrictive `0o600` owner-only permissions.

use std::fs;
use std::io;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use niridesk_lock::security::volatile_zeroize;

use super::wire::{
    AuthMessageType, ErrorType, GreetdRequest, GreetdResponse, read_wire_message,
    write_wire_message,
};

/// Configuration for the in-process real Unix socket mock `greetd` server used by unit tests
/// and `--self-test`.
#[derive(Debug, Clone)]
pub struct MockGreetdConfig {
    pub expected_username: String,
    pub expected_password: String,
    /// Optional PAM `Info` banner emitted before the password prompt.
    pub info_banner: Option<String>,
    /// Optional second-factor `Visible` prompt emitted after password verification.
    pub expected_otp: Option<String>,
}

/// Recorded transcript of requests handled by [`MockGreetdServer`].
#[derive(Debug, Default, Clone)]
pub struct MockGreetdTranscript {
    pub requests: Vec<GreetdRequest>,
    pub started_cmd: Option<Vec<String>>,
    pub started_env: Option<Vec<String>>,
    pub cancelled_count: usize,
    pub auth_errors_returned: usize,
}

/// Real Unix domain socket `greetd` server speaking exact 4-byte native-endian `u32` + JSON
/// wire framing for end-to-end integration tests and `--self-test`.
pub struct MockGreetdServer {
    sock_path: PathBuf,
    stop: Arc<AtomicBool>,
    transcript: Arc<Mutex<MockGreetdTranscript>>,
    handle: Option<JoinHandle<()>>,
}

impl MockGreetdServer {
    /// Bind a fresh `0o600` Unix socket at `sock_path` and spawn the mock `greetd` acceptor
    /// thread (refusing symlink or non-socket pre-existing targets).
    pub fn spawn(sock_path: PathBuf, config: MockGreetdConfig) -> io::Result<Self> {
        match fs::symlink_metadata(&sock_path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.file_type().is_socket() {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "refusing to replace symlink or non-socket path",
                    ));
                }
                fs::remove_file(&sock_path)?;
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
        if let Some(parent) = sock_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let listener = UnixListener::bind(&sock_path)?;
        if let Err(err) = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)) {
            drop(listener);
            let _ = fs::remove_file(&sock_path);
            return Err(err);
        }
        listener.set_nonblocking(true)?;

        let stop = Arc::new(AtomicBool::new(false));
        let transcript = Arc::new(Mutex::new(MockGreetdTranscript::default()));

        let stop_bg = Arc::clone(&stop);
        let transcript_bg = Arc::clone(&transcript);
        let handle = thread::Builder::new()
            .name("mock-greetd".to_string())
            .spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            handle_mock_connection(&mut stream, &config, &transcript_bg);
                        }
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            })?;

        Ok(Self {
            sock_path,
            stop,
            transcript,
            handle: Some(handle),
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.sock_path
    }

    pub fn transcript(&self) -> MockGreetdTranscript {
        self.transcript
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

impl Drop for MockGreetdServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Nudge accept loop if needed and join cleanly.
        let _ = UnixStream::connect(&self.sock_path);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        let _ = fs::remove_file(&self.sock_path);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MockPhase {
    Idle,
    AwaitingInfoAck,
    AwaitingPassword,
    AwaitingOtp,
    Authenticated,
    FailedAwaitingCancel,
}

fn handle_mock_connection(
    stream: &mut UnixStream,
    cfg: &MockGreetdConfig,
    transcript: &Arc<Mutex<MockGreetdTranscript>>,
) {
    let mut phase = MockPhase::Idle;
    let mut active_user = String::new();

    while let Ok(req) = read_wire_message::<_, GreetdRequest>(stream) {
        if let Ok(mut guard) = transcript.lock() {
            guard.requests.push(req.clone());
        }

        let resp = match req {
            GreetdRequest::CreateSession { username } => {
                if phase != MockPhase::Idle {
                    GreetdResponse::Error {
                        error_type: ErrorType::Error,
                        description: "session already in progress".to_string(),
                    }
                } else {
                    active_user = username;
                    if let Some(info) = &cfg.info_banner {
                        phase = MockPhase::AwaitingInfoAck;
                        GreetdResponse::AuthMessage {
                            auth_message_type: AuthMessageType::Info,
                            auth_message: info.clone(),
                        }
                    } else {
                        phase = MockPhase::AwaitingPassword;
                        GreetdResponse::AuthMessage {
                            auth_message_type: AuthMessageType::Secret,
                            auth_message: "Password:".to_string(),
                        }
                    }
                }
            }
            GreetdRequest::PostAuthMessageResponse { mut response } => {
                let res = match phase {
                    MockPhase::AwaitingInfoAck => {
                        phase = MockPhase::AwaitingPassword;
                        GreetdResponse::AuthMessage {
                            auth_message_type: AuthMessageType::Secret,
                            auth_message: "Password:".to_string(),
                        }
                    }
                    MockPhase::AwaitingPassword => {
                        let pw_ok = active_user == cfg.expected_username
                            && response.as_deref() == Some(cfg.expected_password.as_str());
                        if pw_ok {
                            if cfg.expected_otp.is_some() {
                                phase = MockPhase::AwaitingOtp;
                                GreetdResponse::AuthMessage {
                                    auth_message_type: AuthMessageType::Visible,
                                    auth_message: "Verification code:".to_string(),
                                }
                            } else {
                                phase = MockPhase::Authenticated;
                                GreetdResponse::Success
                            }
                        } else {
                            phase = MockPhase::FailedAwaitingCancel;
                            if let Ok(mut guard) = transcript.lock() {
                                guard.auth_errors_returned += 1;
                            }
                            GreetdResponse::Error {
                                error_type: ErrorType::AuthError,
                                description: "Authentication failure".to_string(),
                            }
                        }
                    }
                    MockPhase::AwaitingOtp => {
                        if response.as_deref() == cfg.expected_otp.as_deref() {
                            phase = MockPhase::Authenticated;
                            GreetdResponse::Success
                        } else {
                            phase = MockPhase::FailedAwaitingCancel;
                            if let Ok(mut guard) = transcript.lock() {
                                guard.auth_errors_returned += 1;
                            }
                            GreetdResponse::Error {
                                error_type: ErrorType::AuthError,
                                description: "Invalid verification code".to_string(),
                            }
                        }
                    }
                    _ => GreetdResponse::Error {
                        error_type: ErrorType::Error,
                        description: "unexpected post_auth_message_response".to_string(),
                    },
                };
                if let Some(ref mut s) = response {
                    // SAFETY: Overwriting UTF-8 bytes with 0x00 yields valid NUL UTF-8 bytes.
                    unsafe {
                        volatile_zeroize(s.as_bytes_mut());
                    }
                }
                res
            }
            GreetdRequest::StartSession { cmd, env } => {
                if phase != MockPhase::Authenticated {
                    GreetdResponse::Error {
                        error_type: ErrorType::Error,
                        description: "cannot start session before authentication".to_string(),
                    }
                } else if cmd.is_empty() {
                    GreetdResponse::Error {
                        error_type: ErrorType::Error,
                        description: "empty session command".to_string(),
                    }
                } else {
                    if let Ok(mut guard) = transcript.lock() {
                        guard.started_cmd = Some(cmd);
                        guard.started_env = Some(env);
                    }
                    phase = MockPhase::Idle;
                    GreetdResponse::Success
                }
            }
            GreetdRequest::CancelSession => {
                if let Ok(mut guard) = transcript.lock() {
                    guard.cancelled_count += 1;
                }
                phase = MockPhase::Idle;
                active_user.clear();
                GreetdResponse::Success
            }
        };

        if write_wire_message(stream, &resp).is_err() {
            break;
        }
    }
}
