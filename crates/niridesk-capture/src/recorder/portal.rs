//! Pure-Rust XDG Desktop Portal ScreenCast (`org.freedesktop.portal.ScreenCast`) client over `zbus`.
//!
//! - **What this file owns**:
//!   - Portal request object-path construction ([`build_portal_request_path`]).
//!   - Typed parser for `Start` response `streams` variants ([`parse_screencast_start_streams`]).
//!   - Async bounded-timeout ScreenCast session acquisition ([`request_screencast_session`]:
//!     `CreateSession` -> `SelectSources` -> `Start` -> `OpenPipeWireRemote`).
//! - **Explicitly does NOT own**: Encoder selection (`encoder/`) or Wayland screencopy (`mod.rs`).
//! - **Safety & fault-isolation boundaries**: Every D-Bus call and `Response` signal wait runs
//!   under an explicit timeout so a dismissed or missing portal never hangs the recorder process.

mod owner;
mod request;

use owner::{Owner, error};
use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use zbus::{OwnedFd, OwnedObjectPath, OwnedVariant, Proxy, Variant};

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
    pub source_type: Option<u32>,
    pub serial: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// Authorized ScreenCast session holding the PipeWire remote FD and negotiated streams.
pub struct PortalScreenCastSession {
    pub session_handle: OwnedObjectPath,
    pub streams: Vec<PortalStreamInfo>,
    pub pipewire_fd: OwnedFd,
    // Keep the D-Bus owner and request watches alive for the full stream.
    owner: Owner,
    end: tokio::task::JoinHandle<()>,
}

impl PortalScreenCastSession {
    pub(super) fn ended(&self) -> bool {
        self.end.is_finished() || self.owner.connection.is_closed()
    }

    pub async fn close(&self) {
        self.owner.close(self.session_handle.as_str()).await;
    }
}

impl Drop for PortalScreenCastSession {
    fn drop(&mut self) {
        self.end.abort();
    }
}

/// Build the canonical XDG Desktop Portal `Request` object path matching sender unique name & token.
pub fn build_portal_request_path(sender_unique_name: &str, token: &str) -> String {
    let clean_sender = sender_unique_name
        .trim()
        .trim_start_matches(':')
        .replace(['.', '-'], "_");
    let clean_token: String = token
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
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
    let Ok(raw_streams) =
        Vec::<(u32, HashMap<String, OwnedVariant>)>::try_from(streams_val.clone())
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
                // Present but ill-typed properties must not turn into
                // permission to fall back to an unqualified stream ID.
                serial: props
                    .get("pipewire-serial")
                    .map(|v| u64::try_from(v.clone()).unwrap_or(0)),
                source_type: props
                    .get("source_type")
                    .map(|v| u32::try_from(v.clone()).unwrap_or(0)),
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

#[derive(Clone, Copy, Default)]
pub(super) struct Capabilities {
    pub sources: u32,
    pub window: bool,
}

/// The probe does not create a session, request a choice or open any
/// PipeWire stream. The picker performs its own fresh owner check.
pub(super) async fn probe() -> Capabilities {
    let Ok(Ok(owner)) = tokio::time::timeout(Duration::from_millis(1650), Owner::open()).await
    else {
        return Capabilities::default();
    };
    Capabilities {
        sources: owner.sources,
        window: owner.sources & 2 != 0 && owner.version >= 3,
    }
}

pub async fn probe_screencast_portal_available() -> bool {
    probe().await.sources != 0
}

pub async fn request_screencast_session(
    include_cursor: bool,
) -> Result<PortalScreenCastSession, CaptureError> {
    request_scoped(include_cursor, false).await
}

pub(super) async fn request_scoped(
    include_cursor: bool,
    window_only: bool,
) -> Result<PortalScreenCastSession, CaptureError> {
    tokio::time::timeout(Duration::from_secs(75), open(include_cursor, window_only))
        .await
        .map_err(|_| CaptureError::Cancelled)?
}

async fn open(
    include_cursor: bool,
    window_only: bool,
) -> Result<PortalScreenCastSession, CaptureError> {
    let owner = Owner::open().await?;
    let requested = if window_only {
        owner.sources & 2
    } else {
        owner.sources
    };
    if requested == 0 || (window_only && owner.version < 3) {
        return Err(error("requested source type unsupported"));
    }
    let conn = &owner.connection;
    let unique = conn
        .unique_name()
        .ok_or_else(|| error("missing sender"))?
        .as_str();
    let proxy = Proxy::new(
        conn,
        owner.name.as_str(),
        PORTAL_OBJECT_PATH,
        PORTAL_SCREENCAST_IFACE,
    )
    .await
    .map_err(error)?;
    let create = next_token("nd_rec_cs");
    let session = next_token("nd_rec_session");
    let opts = HashMap::from([
        ("handle_token", Variant::from(create.as_str())),
        ("session_handle_token", Variant::from(session.as_str())),
    ]);
    let created = request::call(
        &proxy,
        "CreateSession",
        &build_portal_request_path(unique, &create),
        &(opts,),
        PORTAL_CALL_TIMEOUT,
    )
    .await?;
    let path = created
        .get("session_handle")
        .and_then(|v| String::try_from(v.clone()).ok())
        .ok_or_else(|| error("missing session"))?;
    let expected =
        build_portal_request_path(unique, &session).replacen("/request/", "/session/", 1);
    if path != expected {
        return Err(error("session mismatch"));
    }
    let session_handle = OwnedObjectPath::try_from(path).map_err(error)?;
    let revoked = owner.revocation(session_handle.as_str()).await?;
    let mut watch = Box::pin(revoked.wait());
    let granted = tokio::select! {
        biased;
        ()=&mut watch=> Err(CaptureError::Cancelled),
        granted=authorize(&proxy,&owner,&session_handle,requested,include_cursor,window_only)=>granted,
    };
    let (pipewire_fd, streams) = match granted {
        Ok(values) if owner.current().await => values,
        other => {
            owner.close(session_handle.as_str()).await;
            return Err(other.err().unwrap_or(CaptureError::Cancelled));
        }
    };
    drop(proxy);
    let end = tokio::spawn(watch);
    Ok(PortalScreenCastSession {
        session_handle,
        streams,
        pipewire_fd,
        owner,
        end,
    })
}

async fn authorize(
    proxy: &Proxy<'_>,
    owner: &Owner,
    session: &OwnedObjectPath,
    requested: u32,
    cursor: bool,
    window_only: bool,
) -> Result<(OwnedFd, Vec<PortalStreamInfo>), CaptureError> {
    let unique = owner
        .connection
        .unique_name()
        .ok_or_else(|| error("missing sender"))?
        .as_str();
    let select = next_token("nd_rec_sources");
    let mut opts = HashMap::from([
        ("handle_token", Variant::from(select.as_str())),
        ("types", Variant::from(requested)),
        ("multiple", Variant::from(false)),
    ]);
    // No pointer metadata or restoration tokens. Prefer embedded cursor
    // pixels when requested. Otherwise insist on a hidden cursor.
    let mode = if cursor && owner.cursor_modes & 2 != 0 {
        2_u32
    } else {
        1_u32
    };
    if owner.cursor_modes & mode == 0 {
        return Err(error("unsupported cursor mode"));
    }
    if owner.version >= 2 {
        opts.insert("cursor_mode", Variant::from(mode));
    }
    let _ = request::call(
        proxy,
        "SelectSources",
        &build_portal_request_path(unique, &select),
        &(session.as_ref(), opts),
        PORTAL_CALL_TIMEOUT,
    )
    .await?;
    let start = next_token("nd_rec_start");
    let opts = HashMap::from([("handle_token", Variant::from(start.as_str()))]);
    let response = request::call(
        proxy,
        "Start",
        &build_portal_request_path(unique, &start),
        &(session.as_ref(), "", opts),
        PORTAL_START_TIMEOUT,
    )
    .await?;
    let streams = parse_screencast_start_streams(&response);
    if !permitted(&streams, requested, window_only) {
        return Err(CaptureError::CommandFailed(
            "portal did not grant exactly one matching source".into(),
        ));
    }
    let empty: HashMap<&str, Variant<'_>> = HashMap::new();
    let fd = tokio::time::timeout(
        PORTAL_CALL_TIMEOUT,
        proxy.call("OpenPipeWireRemote", &(session.as_ref(), empty)),
    )
    .await
    .map_err(error)?
    .map_err(error)?;
    Ok((fd, streams))
}

fn permitted(streams: &[PortalStreamInfo], requested: u32, window_only: bool) -> bool {
    let [stream] = streams else {
        return false;
    };
    !matches!(stream.node_id, 0 | u32::MAX)
        && !matches!(stream.serial, Some(0 | u64::MAX))
        && match stream.source_type {
            Some(2) => requested & 2 != 0,
            Some(1) => !window_only && requested & 1 != 0,
            None => !window_only,
            _ => false,
        }
}

#[cfg(test)]
mod live_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_requested_single_source_is_permitted() {
        let window = PortalStreamInfo {
            node_id: 31,
            source_type: Some(2),
            serial: Some(52),
            width: None,
            height: None,
        };
        assert!(permitted(std::slice::from_ref(&window), 2, true));
        assert!(!permitted(std::slice::from_ref(&window), 1, false));
        assert!(!permitted(&[], 3, false));
        assert!(!permitted(&[window.clone(), window.clone()], 3, false));
        for id in [0, u32::MAX] {
            assert!(!permitted(
                &[PortalStreamInfo {
                    node_id: id,
                    ..window.clone()
                }],
                2,
                true
            ));
        }
        for serial in [0, u64::MAX] {
            assert!(!permitted(
                &[PortalStreamInfo {
                    serial: Some(serial),
                    ..window.clone()
                }],
                2,
                true
            ));
        }
        for source_type in [None, Some(0), Some(1), Some(3), Some(4)] {
            assert!(!permitted(
                &[PortalStreamInfo {
                    source_type,
                    ..window.clone()
                }],
                2,
                true
            ));
        }
    }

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
        props.insert(
            "size".to_string(),
            Variant::from((1920_i32, 1080_i32)).try_to_owned().unwrap(),
        );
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
                source_type: None,
                serial: None,
                width: Some(1920),
                height: Some(1080),
            }]
        );
    }
}
