//! Pure-Rust XDG Desktop Portal ScreenCast (`org.freedesktop.portal.ScreenCast`) client over `zbus`.
//!
//! - **What this file owns**:
//!   - Portal request object-path construction ([`build_portal_request_path`]).
//!   - Typed parser for `Start` response `streams` variants ([`parse_screencast_start_streams`]).
//!   - Async bounded-timeout ScreenCast session acquisition ([`request_screencast_session`]:
//!     `CreateSession` -> `SelectSources` -> `Start` -> `OpenPipeWireRemote`).
//! - **Explicitly does NOT own**: Encoder selection (`encoder.rs`) or Wayland screencopy (`mod.rs`).
//! - **Safety & fault-isolation boundaries**: Every D-Bus call and `Response` signal wait runs
//!   under an explicit timeout so a dismissed or missing portal never hangs the recorder process.

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use zbus::{Connection, ObjectPath, OwnedFd, OwnedObjectPath, OwnedVariant, Proxy, Variant};

use crate::error::CaptureError;

pub const PORTAL_BUS_NAME: &str = "org.freedesktop.portal.Desktop";
pub const PORTAL_OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
pub const PORTAL_SCREENCAST_IFACE: &str = "org.freedesktop.portal.ScreenCast";
pub const PORTAL_REQUEST_IFACE: &str = "org.freedesktop.portal.Request";

const PORTAL_CALL_TIMEOUT: Duration = Duration::from_secs(10);
const PORTAL_START_TIMEOUT: Duration = Duration::from_secs(60);

/// Metadata for a single authorized PipeWire video stream returned by ScreenCast `Start`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalStreamInfo {
    pub node_id: u32,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// Authorized ScreenCast session holding the PipeWire remote FD and negotiated streams.
pub struct PortalScreenCastSession {
    pub session_handle: OwnedObjectPath,
    pub streams: Vec<PortalStreamInfo>,
    pub pipewire_fd: OwnedFd,
}

/// Build the canonical XDG Desktop Portal `Request` object path matching sender unique name & token.
pub fn build_portal_request_path(sender_unique_name: &str, token: &str) -> String {
    let clean_sender = sender_unique_name
        .trim()
        .trim_start_matches(':')
        .replace(['.', '-'], "_");
    let clean_token: String = token
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    format!("/org/freedesktop/portal/desktop/request/{clean_sender}/{clean_token}")
}

/// Parse the `streams` (`a(ua{sv})`) entry returned in ScreenCast `Start` `Response.results`.
pub fn parse_screencast_start_streams(
    results: &HashMap<String, OwnedVariant>,
) -> Vec<PortalStreamInfo> {
    let Some(streams_val) = results.get("streams") else {
        return Vec::new();
    };
    let Ok(raw_streams) = Vec::<(u32, HashMap<String, OwnedVariant>)>::try_from(streams_val.clone())
    else {
        return Vec::new();
    };
    raw_streams
        .into_iter()
        .map(|(node_id, props)| {
            let dims = props
                .get("size")
                .and_then(|v| <(i32, i32)>::try_from(v.clone()).ok())
                .map(|(w, h)| (w.max(0) as u32, h.max(0) as u32));
            PortalStreamInfo {
                node_id,
                width: dims.map(|(w, _)| w).filter(|&w| w > 0),
                height: dims.map(|(_, h)| h).filter(|&h| h > 0),
            }
        })
        .collect()
}

fn next_token(prefix: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("{prefix}_{}_{nanos}", std::process::id())
}

async fn call_portal_request(
    conn: &Connection,
    sc_proxy: &Proxy<'_>,
    method: &str,
    expected_path: &str,
    body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
    timeout: Duration,
) -> Result<(u32, HashMap<String, OwnedVariant>), CaptureError> {
    use zbus::MatchRule;
    use zbus::message::Type as MsgType;

    let req_obj = ObjectPath::try_from(expected_path)
        .map_err(|e| CaptureError::CommandFailed(format!("invalid portal request path: {e}")))?;
    let rule = MatchRule::builder()
        .msg_type(MsgType::Signal)
        .interface(PORTAL_REQUEST_IFACE)
        .member("Response")
        .path(req_obj.clone())
        .build()
        .map_err(|e| CaptureError::CommandFailed(format!("portal match rule error: {e}")))?;
    let mut stream =
        zbus::MessageStream::for_match_rule(rule, conn, std::num::NonZeroUsize::new(4))
            .await
            .map_err(|e| {
                CaptureError::CommandFailed(format!("portal signal subscribe failed: {e}"))
            })?;

    let _returned_path: OwnedObjectPath = tokio::time::timeout(
        PORTAL_CALL_TIMEOUT,
        sc_proxy.call(method, body),
    )
    .await
    .map_err(|_| CaptureError::CommandFailed(format!("portal {method} timed out")))?
    .map_err(|e| CaptureError::CommandFailed(format!("portal {method} failed: {e}")))?;

    let fut = async {
        use std::future::poll_fn;
        use std::task::Poll;
        if let Some(msg_res) = poll_fn(|cx| {
            let pinned = std::pin::Pin::new(&mut stream);
            match zbus::export::futures_core::Stream::poll_next(pinned, cx) {
                Poll::Ready(item) => Poll::Ready(item),
                Poll::Pending => Poll::Pending,
            }
        })
        .await
        {
            let msg = msg_res
                .map_err(|e| CaptureError::CommandFailed(format!("portal signal error: {e}")))?;
            let (code, results): (u32, HashMap<String, OwnedVariant>) = msg
                .body()
                .deserialize()
                .map_err(|e| CaptureError::CommandFailed(format!("portal payload error: {e}")))?;
            return Ok((code, results));
        }
        Err(CaptureError::CommandFailed(
            "portal response stream closed unexpectedly".into(),
        ))
    };

    tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| CaptureError::CommandFailed(format!("portal {method} response timed out")))?
}

/// Probe whether `org.freedesktop.portal.Desktop` exposes `ScreenCast` on the session D-Bus.
pub async fn probe_screencast_portal_available() -> bool {
    let Ok(conn) = tokio::time::timeout(Duration::from_secs(2), Connection::session()).await else {
        return false;
    };
    let Ok(conn) = conn else {
        return false;
    };
    let Ok(proxy) = Proxy::new(
        &conn,
        PORTAL_BUS_NAME,
        PORTAL_OBJECT_PATH,
        PORTAL_SCREENCAST_IFACE,
    )
    .await
    else {
        return false;
    };
    tokio::time::timeout(
        Duration::from_secs(2),
        proxy.get_property::<u32>("AvailableSourceTypes"),
    )
    .await
    .is_ok_and(|r| r.is_ok())
}

/// Run the full XDG Desktop Portal ScreenCast handshake and return the PipeWire remote FD & streams.
pub async fn request_screencast_session(
    include_cursor: bool,
) -> Result<PortalScreenCastSession, CaptureError> {
    let conn = tokio::time::timeout(PORTAL_CALL_TIMEOUT, Connection::session())
        .await
        .map_err(|_| CaptureError::CommandFailed("session D-Bus connect timed out".into()))?
        .map_err(|e| CaptureError::CommandFailed(format!("session D-Bus connect failed: {e}")))?;
    let unique = conn
        .unique_name()
        .map(|n| n.as_str().to_string())
        .ok_or_else(|| CaptureError::CommandFailed("missing D-Bus unique name".into()))?;

    let sc_proxy = Proxy::new(
        &conn,
        PORTAL_BUS_NAME,
        PORTAL_OBJECT_PATH,
        PORTAL_SCREENCAST_IFACE,
    )
    .await
    .map_err(|e| CaptureError::CommandFailed(format!("portal proxy init failed: {e}")))?;

    // 1. CreateSession
    let create_tok = next_token("nd_rec_cs");
    let sess_tok = next_token("nd_rec_sess");
    let create_req_path = build_portal_request_path(&unique, &create_tok);
    let mut create_opts: HashMap<&str, Variant<'_>> = HashMap::new();
    create_opts.insert("handle_token", Variant::from(create_tok.as_str()));
    create_opts.insert("session_handle_token", Variant::from(sess_tok.as_str()));

    let (code, results) = call_portal_request(
        &conn,
        &sc_proxy,
        "CreateSession",
        &create_req_path,
        &(create_opts,),
        PORTAL_CALL_TIMEOUT,
    )
    .await?;
    if code == 1 {
        return Err(CaptureError::Cancelled);
    }
    if code != 0 {
        return Err(CaptureError::CommandFailed(format!(
            "portal CreateSession returned code {code}"
        )));
    }
    let session_str = results
        .get("session_handle")
        .and_then(|v| String::try_from(v.clone()).ok())
        .ok_or_else(|| {
            CaptureError::CommandFailed("portal CreateSession omitted session_handle".into())
        })?;
    let session_handle = OwnedObjectPath::try_from(session_str)
        .map_err(|e| CaptureError::CommandFailed(format!("invalid session_handle: {e}")))?;

    // 2. SelectSources (monitor|window = 3; cursor_mode: 2 = embedded, 1 = hidden)
    let select_tok = next_token("nd_rec_ss");
    let select_req_path = build_portal_request_path(&unique, &select_tok);
    let mut select_opts: HashMap<&str, Variant<'_>> = HashMap::new();
    select_opts.insert("handle_token", Variant::from(select_tok.as_str()));
    select_opts.insert("types", Variant::from(3_u32));
    select_opts.insert("multiple", Variant::from(false));
    select_opts.insert(
        "cursor_mode",
        Variant::from(if include_cursor { 2_u32 } else { 1_u32 }),
    );

    let (code, _) = call_portal_request(
        &conn,
        &sc_proxy,
        "SelectSources",
        &select_req_path,
        &(session_handle.as_ref(), select_opts),
        PORTAL_CALL_TIMEOUT,
    )
    .await?;
    if code == 1 {
        return Err(CaptureError::Cancelled);
    }
    if code != 0 {
        return Err(CaptureError::CommandFailed(format!(
            "portal SelectSources returned code {code}"
        )));
    }

    // 3. Start (interactive user picker)
    let start_tok = next_token("nd_rec_start");
    let start_req_path = build_portal_request_path(&unique, &start_tok);
    let mut start_opts: HashMap<&str, Variant<'_>> = HashMap::new();
    start_opts.insert("handle_token", Variant::from(start_tok.as_str()));

    let (code, start_results) = call_portal_request(
        &conn,
        &sc_proxy,
        "Start",
        &start_req_path,
        &(session_handle.as_ref(), "", start_opts),
        PORTAL_START_TIMEOUT,
    )
    .await?;
    if code == 1 {
        return Err(CaptureError::Cancelled);
    }
    if code != 0 {
        return Err(CaptureError::CommandFailed(format!(
            "portal Start returned code {code}"
        )));
    }
    let streams = parse_screencast_start_streams(&start_results);
    if streams.is_empty() {
        return Err(CaptureError::CommandFailed(
            "portal Start returned no PipeWire streams".into(),
        ));
    }

    // 4. OpenPipeWireRemote
    let empty_opts: HashMap<&str, Variant<'_>> = HashMap::new();
    let pipewire_fd: OwnedFd = tokio::time::timeout(
        PORTAL_CALL_TIMEOUT,
        sc_proxy.call("OpenPipeWireRemote", &(session_handle.as_ref(), empty_opts)),
    )
    .await
    .map_err(|_| CaptureError::CommandFailed("portal OpenPipeWireRemote timed out".into()))?
    .map_err(|e| CaptureError::CommandFailed(format!("portal OpenPipeWireRemote failed: {e}")))?;

    Ok(PortalScreenCastSession {
        session_handle,
        streams,
        pipewire_fd,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_canonical_portal_request_path_from_unique_name() {
        assert_eq!(
            build_portal_request_path(":1.42", "nd-rec/01"),
            "/org/freedesktop/portal/desktop/request/1_42/nd_rec_01"
        );
    }

    #[test]
    fn parses_screencast_start_streams_variant_with_dimensions() {
        let mut props: HashMap<String, OwnedVariant> = HashMap::new();
        props.insert("size".to_string(), Variant::from((1920_i32, 1080_i32)).try_to_owned().unwrap());
        let raw_streams: Vec<(u32, HashMap<String, OwnedVariant>)> = vec![(77_u32, props)];
        let mut results: HashMap<String, OwnedVariant> = HashMap::new();
        results.insert(
            "streams".to_string(),
            Variant::from(raw_streams).try_to_owned().unwrap(),
        );

        let parsed = parse_screencast_start_streams(&results);
        assert_eq!(
            parsed,
            vec![PortalStreamInfo {
                node_id: 77,
                width: Some(1920),
                height: Some(1080),
            }]
        );
    }
}
