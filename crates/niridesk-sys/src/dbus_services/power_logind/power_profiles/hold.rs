//! One automatic game hold owns one dedicated bus connection. Never restore
//! a guessed previous profile by writing ActiveProfile on focus loss. A
//! manual override, service change or connection loss invalidates the hold.

use super::{
    APP, DEADLINE, Observation, PowerProfile, PowerProfilesClient, REASON, Result, changed,
    unavailable, with_dbus_timeout,
};
use crate::dbus_services::next_stream_item;
use zbus::{
    fdo::DBusProxy,
    proxy::{MethodFlags, SignalStream},
};

pub(in super::super) struct PowerHold {
    client: PowerProfilesClient,
    owner: Observation,
    cookie: u32,
    released: SignalStream<'static>,
    properties: SignalStream<'static>,
    prior: Observation,
    owner_changed: SignalStream<'static>,
}

impl PowerProfilesClient {
    async fn dedicated(&self) -> Result<Self> {
        #[cfg(test)]
        if let Some(uid) = self.private_uid {
            return Ok(Self {
                conn: zbus::Connection::session().await?,
                private_uid: Some(uid),
            });
        }
        Self::connect_system().await
    }

    pub(in super::super) async fn hold(&self, before: &Observation) -> Result<PowerHold> {
        if !before.status.performance || before.status.held_elsewhere {
            return Err(unavailable());
        }
        with_dbus_timeout(DEADLINE, "PPD hold", async {
            let client = self.dedicated().await?;
            let ep = before.endpoint;
            let service = client.verified(ep).await?;
            let proxy = service.proxy(ep.path, ep.name).await?;
            if proxy.destination().as_str() != before.owner {
                return Err(changed());
            }
            // Subscribe before HoldProfile. In particular a user may change
            // their preference while we are waiting for the method reply.
            let released = proxy.receive_signal("ProfileReleased").await?;
            let owner_changed = DBusProxy::new(&client.conn)
                .await?
                .inner()
                .receive_signal_with_args("NameOwnerChanged", &[(0, ep.name)])
                .await?;
            if client.sample().await? != *before {
                return Err(changed());
            }
            let cookie: u32 = proxy
                .call_with_flags(
                    "HoldProfile",
                    MethodFlags::NO_AUTO_START,
                    &(PowerProfile::Performance.name(), REASON, APP),
                )
                .await?
                .ok_or_else(unavailable)?;
            // Subscribe before the final read. A competing request can
            // arrive after our successful hold without revoking its cookie.
            let properties = service
                .proxy(ep.path, "org.freedesktop.DBus.Properties")
                .await?
                .receive_signal_with_args("PropertiesChanged", &[(0, ep.name)])
                .await?;
            drop(proxy);
            drop(service);
            let owner = client.sample().await?;
            if !owner.same_owner(before)
                || !owner.ours
                || owner.status.active != PowerProfile::Performance
            {
                // Closing the isolated connection releases only its own
                // request, including an unacknowledged or conflicting hold.
                return Err(changed());
            }
            Ok(PowerHold {
                client,
                owner,
                cookie,
                released,
                owner_changed,
                properties,
                prior: before.clone(),
            })
        })
        .await
    }
}

impl PowerHold {
    pub(in super::super) fn verified(&self, sample: &Observation) -> bool {
        self.owner.same_owner(sample)
            && sample.ours
            && sample.status.active == PowerProfile::Performance
    }

    pub(in super::super) fn prior(&self) -> &Observation {
        &self.prior
    }

    pub(in super::super) async fn lost(&mut self) -> bool {
        // This private connection has one request. Any release or stream
        // termination invalidates our ownership. No periodic polling.
        tokio::select! {
            biased;
            _ = self.client.conn.closed() => true,
            _ = next_stream_item(&mut self.owner_changed) => true,
            _ = next_stream_item(&mut self.released) => true,
            property = next_stream_item(&mut self.properties) => property.is_none(),
        }
    }

    pub(in super::super) async fn release(self) {
        let ep = self.owner.endpoint;
        let _ = with_dbus_timeout(DEADLINE, "PPD release", async {
            let current = self.client.sample().await?;
            if !self.verified(&current) {
                return Err(changed());
            }
            let service = self.client.verified(ep).await?;
            let proxy = service.proxy(ep.path, ep.name).await?;
            if proxy.destination().as_str() != self.owner.owner {
                return Err(changed());
            }
            let _: () = proxy
                .call_with_flags(
                    "ReleaseProfile",
                    MethodFlags::NO_AUTO_START,
                    &(self.cookie,),
                )
                .await?
                .ok_or_else(unavailable)?;
            Ok(())
        })
        .await;
        // The daemon releases holds when the caller leaves. Explicit close
        // also covers a timed out request without a second ambiguous RPC.
        self.disconnect().await;
    }

    pub(in super::super) async fn disconnect(self) {
        let _ = tokio::time::timeout(DEADLINE, self.client.conn.close()).await;
    }
}
