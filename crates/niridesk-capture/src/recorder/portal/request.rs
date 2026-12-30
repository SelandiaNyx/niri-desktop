//! Single-use request handles. Subscribe to the exact path and unique
//! owner before sending the call so an immediate response cannot be lost.
//! Older portals returning an unrelated handle are rejected.

use super::owner::error;
use super::{PORTAL_CALL_TIMEOUT, PORTAL_REQUEST_IFACE};
use crate::error::CaptureError;
use std::{collections::HashMap, future::poll_fn, num::NonZeroUsize, pin::Pin, time::Duration};
use zbus::export::futures_core::Stream;
use zbus::{MatchRule, MessageStream, OwnedObjectPath, OwnedVariant, Proxy, message::Type as Kind};

pub(super) async fn call(
    proxy: &Proxy<'_>,
    method: &str,
    expected: &str,
    body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
    timeout: Duration,
) -> Result<HashMap<String, OwnedVariant>, CaptureError> {
    let sender = proxy.destination().as_str();
    let rule = MatchRule::builder()
        .msg_type(Kind::Signal)
        .sender(sender)
        .interface(PORTAL_REQUEST_IFACE)
        .member("Response")
        .path(expected)
        .build()
        .map_err(error)?;
    let mut stream = MessageStream::for_match_rule(rule, proxy.connection(), NonZeroUsize::new(4))
        .await
        .map_err(error)?;
    let returned: OwnedObjectPath =
        tokio::time::timeout(PORTAL_CALL_TIMEOUT, proxy.call(method, body))
            .await
            .map_err(error)?
            .map_err(error)?;
    if returned.as_str() != expected {
        return Err(error("request path mismatch"));
    }
    let event = tokio::time::timeout(timeout, poll_fn(|cx| Pin::new(&mut stream).poll_next(cx)))
        .await
        .map_err(error)?
        .ok_or_else(|| error("response subscription closed"))?
        .map_err(error)?;
    let header = event.header();
    if header.sender().map(|s| s.as_str()) != Some(sender)
        || header.path().map(|p| p.as_str()) != Some(expected)
    {
        return Err(error("unexpected response"));
    }
    let (code, values): (u32, HashMap<String, OwnedVariant>) =
        event.body().deserialize().map_err(error)?;
    match code {
        0 => Ok(values),
        1 => Err(CaptureError::Cancelled),
        _ => Err(error("not granted")),
    }
}
