//! Verify that the private Niri instance receiving test input serves only
//! virtual outputs. Used by the Shell backend worker and the stress client.
//! No socket discovery or input injection. Never run this bounded handshake
//! on the GTK thread. On success keep both original Unix connections alive.

use niridesk_fs::probe::{DisplayPeers, display_peers};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

pub const MAX_NIRI_OUTPUTS_RESPONSE_BYTES: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_millis(120);

/// Only complete virtual connector names are accepted. The optional numeric
/// suffix covers multiple headless outputs, never prefix lookalikes.
fn virtual_name(name: &str) -> bool {
    let (kind, suffix) = name
        .split_once('-')
        .map_or((name, None), |(left, right)| (left, Some(right)));
    (kind.eq_ignore_ascii_case("winit") || kind.eq_ignore_ascii_case("headless"))
        && suffix.is_none_or(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

pub fn verify_nested_niri_outputs_json(line: &str) -> bool {
    let Ok(serde_json::Value::Object(response)) = serde_json::from_str(line) else {
        return false;
    };
    if response.len() != 1 {
        return false;
    }
    let Some(ok) = response
        .get("Ok")
        .and_then(|v| v.as_object())
        .filter(|v| v.len() == 1)
    else {
        return false;
    };
    let Some(outputs) = ok.get("Outputs").and_then(|v| v.as_object()) else {
        return false;
    };
    !outputs.is_empty()
        && outputs.iter().all(|(name, body)| {
            virtual_name(name)
                && body.as_object().is_some_and(|output| {
                    output
                        .get("name")
                        .is_none_or(|field| field.as_str() == Some(name))
                })
        })
}

/// Impose one absolute deadline across every read. SO_RCVTIMEO alone would
/// grant a fresh timeout to a malicious peer for every byte in a partial line.
pub fn check_outputs(stream: &mut UnixStream) -> bool {
    let deadline = Instant::now() + TIMEOUT;
    if stream.set_write_timeout(Some(TIMEOUT)).is_err()
        || stream.write_all(b"\"Outputs\"\n").is_err()
    {
        return false;
    }
    let mut line = Vec::new();
    let mut buf = [0; 4096];
    loop {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        if stream.set_read_timeout(Some(left)).is_err() {
            return false;
        }
        let Ok(n) = stream.read(&mut buf) else {
            return false;
        };
        if n == 0 || line.len() + n > MAX_NIRI_OUTPUTS_RESPONSE_BYTES {
            return false;
        }
        line.extend_from_slice(&buf[..n]);
        if buf[..n].contains(&b'\n') {
            return line.last() == Some(&b'\n')
                && std::str::from_utf8(&line).is_ok_and(verify_nested_niri_outputs_json);
        }
    }
}

/// This witness belongs to the connected sockets only. Do not resolve either
/// environment pathname again before sending a keyboard or pointer request.
pub fn verified_display() -> Option<DisplayPeers> {
    let mut pair = display_peers()?;
    check_outputs(&mut pair.niri).then_some(pair)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_or_mislabelled_outputs_fail_closed() {
        for invalid in [
            r#"{"Ok":{"Outputs":{"winit":{"name":"DP-test"}}}}"#,
            r#"{"Ok":{"Outputs":{"winit-1":null}}}"#,
            r#"{"Ok":{"Outputs":{"headless-fake":{}}}}"#,
            r#"{"Ok":{"Outputs":{"winitDP":{}}}}"#,
            r#"{"Ok":{"Outputs":{"winit":{}}},"Err":null}"#,
        ] {
            assert!(!verify_nested_niri_outputs_json(invalid))
        }
        assert!(verify_nested_niri_outputs_json(
            r#"{"Ok":{"Outputs":{"winit":{"name":"winit"}}}}"#
        ));
    }
}
