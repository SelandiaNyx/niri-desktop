//! Bind ScreenCast requests, responses and revocation to one broker owner
//! on a private client connection. No chooser is started by the probe. All
//! operations are enclosed in a deadline by the public entry points.

use super::{PORTAL_BUS_NAME, PORTAL_OBJECT_PATH, PORTAL_SCREENCAST_IFACE};
use crate::error::CaptureError;
use std::{future::poll_fn, num::NonZeroUsize, time::Duration};
use zbus::export::futures_core::Stream;
use zbus::message::Type as Kind;
use zbus::{
    Connection, MatchRule, MessageStream, Proxy,
    fdo::DBusProxy,
    names::{BusName, OwnedUniqueName},
};

pub(super) fn error(_: impl std::fmt::Display) -> CaptureError {
    // Never forward server-controlled diagnostic bytes to the terminal.
    CaptureError::CommandFailed("screen sharing service unavailable".into())
}

pub(super) struct Owner {
    pub connection: Connection,
    pub name: OwnedUniqueName,
    pub sources: u32,
    pub version: u32,
    pub cursor_modes: u32,
}

impl Owner {
    pub async fn open() -> Result<Self, CaptureError> {
        let connection = Connection::session().await.map_err(error)?;
        // Read-only activation can start the broker. Never send the chosen
        // session handle or the remote request to a replaceable well-known
        // name. Query capabilities again on the pinned unique owner.
        let activate = Proxy::new(
            &connection,
            PORTAL_BUS_NAME,
            PORTAL_OBJECT_PATH,
            PORTAL_SCREENCAST_IFACE,
        )
        .await
        .map_err(error)?;
        let _ = activate
            .get_property::<u32>("AvailableSourceTypes")
            .await
            .map_err(error)?;
        drop(activate);
        let bus = DBusProxy::new(&connection).await.map_err(error)?;
        let key = BusName::try_from(PORTAL_BUS_NAME).map_err(error)?;
        let name = bus.get_name_owner(key).await.map_err(error)?;
        if bus
            .get_connection_unix_user((&name).into())
            .await
            .map_err(error)?
            != niridesk_fs::effective_uid()
        {
            return Err(error("unexpected portal owner"));
        }
        drop(bus);
        let proxy = Proxy::new(
            &connection,
            name.as_str(),
            PORTAL_OBJECT_PATH,
            PORTAL_SCREENCAST_IFACE,
        )
        .await
        .map_err(error)?;
        let sources = proxy
            .get_property::<u32>("AvailableSourceTypes")
            .await
            .map_err(error)?
            & 3;
        let version = proxy.get_property::<u32>("version").await.map_err(error)?;
        let cursor_modes = if version >= 2 {
            proxy
                .get_property::<u32>("AvailableCursorModes")
                .await
                .map_err(error)?
        } else {
            1
        };
        drop(proxy);
        Ok(Self {
            connection,
            name,
            sources,
            version,
            cursor_modes,
        })
    }

    pub async fn current(&self) -> bool {
        let Ok(bus) = DBusProxy::new(&self.connection).await else {
            return false;
        };
        let Ok(key) = BusName::try_from(PORTAL_BUS_NAME) else {
            return false;
        };
        bus.get_name_owner(key)
            .await
            .is_ok_and(|owner| owner == self.name)
    }

    /// Install the watches before asking the user for a source. Losing a
    /// bus or either subscription ends capture just like Session.Closed.
    pub async fn revocation(&self, path: &str) -> Result<Revocation, CaptureError> {
        let closed = MatchRule::builder()
            .msg_type(Kind::Signal)
            .sender(self.name.as_str())
            .path(path)
            .interface("org.freedesktop.portal.Session")
            .member("Closed")
            .build()
            .map_err(error)?;
        let replaced = MatchRule::builder()
            .msg_type(Kind::Signal)
            .sender("org.freedesktop.DBus")
            .path("/org/freedesktop/DBus")
            .interface("org.freedesktop.DBus")
            .member("NameOwnerChanged")
            .arg(0, PORTAL_BUS_NAME)
            .build()
            .map_err(error)?;
        let closed = MessageStream::for_match_rule(closed, &self.connection, NonZeroUsize::new(2))
            .await
            .map_err(error)?;
        let replaced =
            MessageStream::for_match_rule(replaced, &self.connection, NonZeroUsize::new(2))
                .await
                .map_err(error)?;
        if !self.current().await {
            return Err(error("portal changed"));
        }
        Ok(Revocation { closed, replaced })
    }

    pub async fn close(&self, path: &str) {
        let _ = tokio::time::timeout(Duration::from_millis(450), async {
            if let Ok(proxy) = Proxy::new(
                &self.connection,
                self.name.as_str(),
                path,
                "org.freedesktop.portal.Session",
            )
            .await
            {
                let _ = proxy.call_noreply("Close", &()).await;
            }
        })
        .await;
    }
}

pub(super) struct Revocation {
    closed: MessageStream,
    replaced: MessageStream,
}

impl Revocation {
    pub async fn wait(mut self) {
        tokio::select! {
            _ = poll_fn(|cx| std::pin::Pin::new(&mut self.closed).poll_next(cx)) => (),
            _ = poll_fn(|cx| std::pin::Pin::new(&mut self.replaced).poll_next(cx)) => (),
        }
    }
}
