//! Verify a Niri reload via its own event socket. Connecting always emits
//! the *previous* ConfigLoaded, even if no file changed. Consume that before
//! publication. The next event alone also cannot identify an include, so
//! callers still verify file identity and effective output settings.

use std::time::Duration;

use tokio::io::BufReader;
use tokio::net::UnixStream;
use tokio::time::timeout;

use super::model::{Checked, DisplayError as Error};
use crate::niri::NiriClient;
use crate::niri::socket_io::{BoundedLineStatus, MAX_NIRI_EVENT_LINE_BYTES, read_line_bounded};

const CONNECT: Duration = Duration::from_millis(1500);
const RELOAD: Duration = Duration::from_secs(3);

pub(in crate::niri) struct Reload(Option<BufReader<UnixStream>>);

impl Reload {
    /// Publishing identical bytes produces no filesystem notification.
    pub fn needed(&self) -> bool {
        self.0.is_some()
    }

    pub async fn before(client: &NiriClient, changed: bool) -> Checked<Self> {
        if !changed {
            return Ok(Self(None));
        }
        let reader = timeout(CONNECT, async {
            let mut reader = client
                .open_raw_event_stream()
                .await
                .map_err(|_| Error::Unavailable)?;
            // The previous attempt could have failed. We still want to
            // observe an explicit successful reload of the validated repair.
            let _previous = next_load(&mut reader).await?;
            Ok::<_, Error>(reader)
        })
        .await
        .map_err(|_| Error::Unavailable)??;
        // Don't accept another already buffered ConfigLoaded as the
        // result of a write we haven't made yet.
        if reader
            .buffer()
            .windows(b"\"ConfigLoaded\"".len())
            .any(|x| x == b"\"ConfigLoaded\"")
        {
            return Err(Error::Changed);
        }
        Ok(Self(Some(reader)))
    }

    pub async fn observed(&mut self) -> Checked<()> {
        let Some(reader) = self.0.as_mut() else {
            return Ok(());
        };
        match timeout(RELOAD, next_load(reader)).await {
            Ok(Ok(true)) => Ok(()),
            _ => Err(Error::Unverified),
        }
    }
}

async fn next_load(reader: &mut BufReader<UnixStream>) -> Checked<bool> {
    let mut line = Vec::new();
    // Ignore the initial window and workspace data without keeping it in
    // memory or logging personal titles. Bound both single frames and bursts.
    let mut remaining = 2 * MAX_NIRI_EVENT_LINE_BYTES;
    for _ in 0..1024 {
        line.clear();
        let status = read_line_bounded(reader, &mut line, remaining.min(MAX_NIRI_EVENT_LINE_BYTES))
            .await
            .map_err(|_| Error::Unverified)?;
        if status != BoundedLineStatus::Complete {
            return Err(Error::Unverified);
        }
        remaining -= line.len();
        if !line
            .windows(b"\"ConfigLoaded\"".len())
            .any(|x| x == b"\"ConfigLoaded\"")
        {
            continue;
        }
        if let Ok(serde_json::Value::Object(map)) = serde_json::from_slice(&line)
            && map.len() == 1
            && let Some(value) = map.get("ConfigLoaded")
        {
            return value
                .get("failed")
                .and_then(serde_json::Value::as_bool)
                .map(|failed| !failed)
                .ok_or(Error::Unverified);
        }
    }
    Err(Error::Unverified)
}
