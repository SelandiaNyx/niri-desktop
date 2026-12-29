//! Single-use configuration transfer to an installed, verified helper.
//! Polkit may wait on the user. Never fill the pipe until the new process
//! reports ready, so a late authorization cannot consume a cancelled request.
//! No bytes from stderr or config are ever echoed to the UI or logged.

use std::io::{self, ErrorKind};
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::time::Duration;

use niridesk_config::{
    memory::live::{Image, LiveRequest},
    proof::{self, Operation, Request},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdin, ChildStdout, Command};

use super::{
    PkexecError, build_pkexec_tokio_command, pkexec_path, trusted_executable, try_read_async_stream,
};

pub(crate) async fn apply_config(
    request: &Request,
    body: Option<&str>,
) -> Result<String, PkexecError> {
    if request.target == niridesk_config::SystemTarget::BluezExperimental {
        return Err(invalid().into());
    }
    file_request(request, body, None).await
}

/// A lazy, read-only predicate for a typed operation whose external state
/// might have changed while the interactive authentication was pending.
/// Pass an async block, never an eagerly spawned or blocking task.
pub(crate) async fn apply_config_checked(
    request: &Request,
    body: Option<&str>,
    check: impl Future<Output = bool> + Send,
) -> Result<String, PkexecError> {
    file_request(request, body, Some(Box::pin(check))).await
}

pub(super) type ReadyCheck<'a> = Pin<Box<dyn Future<Output = bool> + Send + 'a>>;

async fn file_request(
    request: &Request,
    body: Option<&str>,
    check: Option<ReadyCheck<'_>>,
) -> Result<String, PkexecError> {
    let valid = match (request.operation, body) {
        (Operation::Undo, None) => true,
        (Operation::Save, Some(text)) => {
            text.len() <= request.target.limit()
                && proof::content(request.target.id(), Some(text)) == request.desired
        }
        _ => false,
    };
    if !valid {
        return Err(io::Error::from(ErrorKind::InvalidData).into());
    }
    submit_checked(
        request.arguments(),
        body.unwrap_or_default().as_bytes(),
        check,
    )
    .await
}

pub(crate) async fn apply_live_config(
    request: &LiveRequest,
    body: Option<&str>,
) -> Result<String, PkexecError> {
    if LiveRequest::parse(&request.arguments()).as_ref() != Some(request) {
        return Err(invalid().into());
    }
    match (request.operation, body) {
        (Operation::Undo, None) => {}
        (Operation::Save, Some(raw))
            if Image::decode(request.group, raw)?.version()? == request.desired => {}
        _ => return Err(invalid().into()),
    }
    submit(request.arguments(), body.unwrap_or_default().as_bytes()).await
}

/// A fixed boot protocol. The actual entry ID is derived again by the
/// installed helper. Nothing selected by the user crosses the pipe.
pub(crate) async fn apply_boot(
    request: &niridesk_config::boot::Request,
) -> Result<String, PkexecError> {
    if niridesk_config::boot::Request::parse(&request.arguments()).as_ref() != Some(request) {
        return Err(invalid().into());
    }
    submit(request.arguments(), &[]).await
}

pub(crate) async fn remove_dump(version: &str) -> Result<String, PkexecError> {
    if !proof::is_token(version) {
        return Err(invalid().into());
    }
    submit(["coredump-v1".into(), "remove".into(), version.into()], &[]).await
}

/// A user decision may take most of the transfer timeout.
/// A service may therefore require an additional domain-specific guard
/// after readiness, before releasing even the empty COMMIT frame.
pub(crate) async fn submit_firewall<E>(
    request: &niridesk_config::firewall::Request,
    gate: impl Future<Output = Result<(), E>>,
) -> Result<Result<String, E>, PkexecError> {
    let args = request.arguments();
    if niridesk_config::firewall::Request::parse(&args).as_ref() != Some(request) {
        return Err(invalid().into());
    }
    run_guarded(prepare_command(args)?, &[], Duration::from_secs(90), gate).await
}

pub(crate) async fn submit_service<E>(
    request: &niridesk_config::services::Request,
    gate: impl Future<Output = Result<(), E>>,
) -> Result<Result<String, E>, PkexecError> {
    let args = request.arguments();
    if niridesk_config::services::Request::parse(&args).as_ref() != Some(request) {
        return Err(invalid().into());
    }
    let command = prepare_command(args)?;
    run_guarded(command, &[], Duration::from_secs(90), gate).await
}

fn helper_path() -> Result<&'static str, PkexecError> {
    ["/usr/local/bin/niridesk-admin", "/usr/bin/niridesk-admin"]
        .into_iter()
        .find(|path| trusted_executable(Path::new(path)))
        .ok_or(PkexecError::NotFound)
}

/// Worker-side availability hint only. Do not execute anything, retain the
/// path or treat this as authorization. Every submission resolves both again.
pub(crate) fn config_helper_available() -> bool {
    pkexec_path().is_ok() && helper_path().is_ok()
}

// Keep the generic argument transport internal. Only typed requests can be
// constructed by callers outside Polkit. All requests use the same bounded pipe.
pub(super) async fn submit<const N: usize>(
    arguments: [String; N],
    body: &[u8],
) -> Result<String, PkexecError> {
    submit_checked(arguments, body, None).await
}

pub(super) async fn submit_checked<const N: usize>(
    arguments: [String; N],
    body: &[u8],
    check: Option<ReadyCheck<'_>>,
) -> Result<String, PkexecError> {
    run_checked(
        prepare_command(arguments)?,
        body,
        Duration::from_secs(90),
        check,
    )
    .await
}

fn prepare_command<const N: usize>(arguments: [String; N]) -> Result<Command, PkexecError> {
    let helper = helper_path()?;
    let mut args = vec!["--disable-internal-agent".to_owned(), helper.to_owned()];
    args.extend(arguments);
    Ok(build_pkexec_tokio_command(&pkexec_path()?, &args))
}

fn invalid() -> io::Error {
    io::Error::from(ErrorKind::InvalidData)
}

async fn transfer<E>(
    mut output: ChildStdout,
    mut input: ChildStdin,
    body: &[u8],
    gate: impl Future<Output = Result<(), E>>,
) -> io::Result<Result<String, E>> {
    let mut ready = [0u8; proof::READY.len()];
    output.read_exact(&mut ready).await?;
    if ready != proof::READY {
        return Err(invalid());
    }
    // Delivering no bytes on a refusal closes stdin. The helper needs
    // the complete explicit prefix even for payload-free operations.
    if let Err(reason) = gate.await {
        return Ok(Err(reason));
    }
    input.write_all(proof::COMMIT_PREFIX).await?;
    input.write_all(body).await?;
    input.shutdown().await?;
    drop(input);
    // The receipt is far shorter than this ceiling. A truncated response
    // cannot be accepted merely because the first line looks legitimate.
    let data = try_read_async_stream(output, 256).await?;
    let response = std::str::from_utf8(&data).map_err(|_| invalid())?;
    let installed = response
        .split_ascii_whitespace()
        .next_back()
        .ok_or_else(invalid)?;
    if !proof::is_token(installed) || proof::receipt(installed) != response {
        return Err(invalid());
    }
    Ok(Ok(installed.to_owned()))
}

#[cfg(test)]
async fn run(cmd: Command, body: &[u8], timeout: Duration) -> Result<String, PkexecError> {
    run_checked(cmd, body, timeout, None).await
}

async fn run_checked(
    cmd: Command,
    body: &[u8],
    timeout: Duration,
    check: Option<ReadyCheck<'_>>,
) -> Result<String, PkexecError> {
    // Preserve the existing three-second allowance for file transfers.
    // A veto means a revision conflict, including an empty undo payload.
    let gate = async {
        if let Some(check) = check
            && !matches!(
                tokio::time::timeout(Duration::from_secs(3), check).await,
                Ok(true)
            )
        {
            return Err(PkexecError::from_exit(4, ""));
        }
        Ok(())
    };
    run_guarded(cmd, body, timeout, gate).await?
}

async fn run_guarded<E>(
    mut cmd: Command,
    body: &[u8],
    timeout: Duration,
    gate: impl Future<Output = Result<(), E>>,
) -> Result<Result<String, E>, PkexecError> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let output = child.stdout.take().ok_or_else(invalid)?;
    let input = child.stdin.take().ok_or_else(invalid)?;
    let stderr = child.stderr.take().ok_or_else(invalid)?;
    let result = tokio::time::timeout(timeout, async {
        tokio::join!(
            transfer(output, input, body, gate),
            try_read_async_stream(stderr, 4096),
            child.wait()
        )
    })
    .await;
    let Ok((response, errors, status)) = result else {
        let _ = child.start_kill();
        // The setuid broker may not be killable by the client. The transfer
        // future has already dropped its pipes. Do not wait indefinitely.
        if tokio::time::timeout(Duration::from_millis(200), child.wait())
            .await
            .is_err()
        {
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
        }
        return Err(PkexecError::TimedOut {
            timeout_secs: timeout.as_secs().max(1),
            label: "niridesk-admin".into(),
        });
    };
    // An expected EOF before readiness is common on dismissal. Preserve
    // the broker status instead of reporting an opaque broken pipe.
    // A closed, uncommitted request is expected to fail in the helper.
    // Keep the original reason instead of reporting its consequent EOF.
    if let Ok(Err(reason)) = response {
        return Ok(Err(reason));
    }
    let status = status?;
    if !status.success() {
        return Err(PkexecError::from_exit(status.code().unwrap_or(-1), ""));
    }
    errors?;
    Ok(response?)
}

#[cfg(test)]
mod ready_tests;

#[cfg(test)]
mod tests {
    use super::*;
    fn mock(script: &str) -> Command {
        let mut cmd = Command::new("/usr/bin/sh");
        cmd.env_clear().args(["-c", script]);
        cmd
    }
    #[tokio::test]
    async fn no_payload_or_diagnostics_on_denial() {
        for code in [126, 127, 4] {
            let script = format!("echo secret >&2; exit {code}");
            let e = run(mock(&script), b"private", Duration::from_secs(2))
                .await
                .unwrap_err();
            assert!(!e.to_string().contains("secret"));
            assert!(matches!(
                (code, e),
                (126, PkexecError::Dismissed)
                    | (127, PkexecError::AuthOrExecFailed(_))
                    | (4, PkexecError::CommandFailed { code: 4, .. })
            ));
        }
    }
    #[tokio::test]
    async fn bound_malformed_stalled_and_chatty_transfers() {
        let script = "printf 'niridesk-config-v1 ready\\n'; exec /usr/bin/sleep 5";
        let err = run(
            mock(script),
            &vec![b'q'; 512 * 1024],
            Duration::from_millis(90),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, PkexecError::TimedOut { .. }));
        let token = "a".repeat(64);
        let script = format!(
            "printf 'niridesk-config-v1 ready\\n'; read -r first; test \"$first\" = 'niridesk-config-v1 submit' || exit 10; /usr/bin/head -c 50000 /dev/zero >&2; test \"$(/usr/bin/wc -c)\" -eq 524288 || exit 9; printf 'niridesk-config-v1 installed {token}\\n'"
        );
        let payload = vec![b'd'; 512 * 1024];
        assert_eq!(
            run(mock(&script), &payload, Duration::from_secs(2))
                .await
                .unwrap(),
            token
        );
        for bad in [
            "exit 0".to_owned(),
            format!("{script}; echo surplus"),
            "printf 'another program\\n'".to_owned(),
        ] {
            assert!(
                run(mock(&bad), &payload, Duration::from_secs(2))
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn service_preconditions_run_after_ready_and_rejection_sends_nothing() {
        let timeout = Duration::from_secs(2);
        for script in ["exit 126", "exit 127", "printf 'invalid ready frame\\n'"] {
            let mut called = false;
            let result = run_guarded(mock(script), &[], timeout, async {
                called = true;
                Ok::<_, ()>(())
            })
            .await;
            assert!(result.is_err());
            assert!(!called);
        }
        let ws = niridesk_fs::sockets::SocketWorkspace::new().unwrap();
        let unexpected = ws.path().join("committed");
        let script = "printf 'niridesk-config-v1 ready\\n'; if read -r first; then printf 'unexpected' > \"$1\"; fi; exit 2";
        let mut cmd = mock(script);
        cmd.arg("fixture").arg(&unexpected);
        let outcome = run_guarded(cmd, &[], timeout, async { Err("stale") }).await;
        assert_eq!(outcome.unwrap(), Err("stale"));
        assert!(!unexpected.exists());

        let mut stalled = mock(script);
        stalled.arg("fixture").arg(&unexpected);
        let result = run_guarded(
            stalled,
            &[],
            Duration::from_millis(75),
            std::future::pending::<Result<(), ()>>(),
        )
        .await;
        assert!(matches!(result, Err(PkexecError::TimedOut { .. })));
        assert!(!unexpected.exists());
    }

    #[tokio::test]
    async fn service_preconditions_accept_one_empty_frame_and_a_complete_receipt() {
        let token = "b".repeat(64);
        let script = format!(
            "printf 'niridesk-config-v1 ready\\n'; read -r first; test \"$first\" = 'niridesk-config-v1 submit' || exit 9; if read -r more; then exit 9; fi; printf 'niridesk-config-v1 installed {token}\\n'"
        );
        let mut polls = 0;
        let outcome = run_guarded(mock(&script), &[], Duration::from_secs(2), async {
            polls += 1;
            Ok::<_, ()>(())
        })
        .await;
        assert_eq!(outcome.unwrap(), Ok(token));
        assert_eq!(polls, 1);
    }
}
