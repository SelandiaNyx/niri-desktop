//! One-shot jobs can be collected before the first post-action read. Listen for
//! PropertiesChanged on just the selected unit between authorization and the
//! receipt. A loader's default Result=success does not prove a program ran.
//! RefUnit would itself require manage-units authority on the system manager.
//! No extra authorization, privileged D-Bus client or long-lived listener.

mod evidence;
use super::{ServiceError, ServicePlan};
use crate::{dbus_services::passive, fs_safe, system_ops::SystemdUnitAction};
use evidence::Evidence;
use futures_util::{FutureExt, StreamExt};
use std::num::NonZeroUsize;
use std::{
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Component, Path},
    time::Duration,
};
use zbus::{
    Address, Connection, MatchRule, MessageStream, OwnedObjectPath,
    address::{Transport, transport::UnixSocket},
    fdo::DBusProxy,
    names::{BusName, OwnedUniqueName},
};

const MANAGER: &str = "org.freedesktop.systemd1";
const PATH: &str = "/org/freedesktop/systemd1";
const INTERFACE: &str = "org.freedesktop.systemd1.Manager";
const LIMIT: Duration = Duration::from_millis(1100);
const MAX_EVENTS: usize = 48;

fn socket(address: &Address) -> Option<&Path> {
    // In particular, do not let a custom session address spawn a program.
    if let Transport::Unix(unix) = address.transport()
        && let UnixSocket::File(path) = unix.path()
        && path.is_absolute()
        && !path
            .components()
            .any(|component| component == Component::ParentDir)
    {
        return Some(path);
    }
    None
}

async fn connect(user: bool) -> Result<(Connection, u32), ServiceError> {
    use ServiceError::Unavailable;
    if !user {
        let bus = passive::connect_local().await.map_err(|_| Unavailable)?;
        return Ok((bus, 0));
    }
    let uid = fs_safe::effective_uid();
    let address = Address::session().map_err(|_| Unavailable)?;
    let metadata =
        fs::symlink_metadata(socket(&address).ok_or(Unavailable)?).map_err(|_| Unavailable)?;
    if uid != fs_safe::real_uid() || !metadata.file_type().is_socket() || metadata.uid() != uid {
        return Err(ServiceError::Identity);
    }
    zbus::connection::Builder::address(address)
        .build()
        .await
        .map(|bus| (bus, uid))
        .map_err(|_| Unavailable)
}

pub(super) enum Completion {
    Readback,
    Ran(u64),
}

struct Watch {
    bus: Connection,
    owner: OwnedUniqueName,
    messages: MessageStream,
}

impl Watch {
    async fn start(unit: &str, user: bool) -> Result<Self, ServiceError> {
        use ServiceError::Unavailable;
        let (bus, uid) = connect(user).await?;
        let broker = DBusProxy::new(&bus).await.map_err(|_| Unavailable)?;
        let name = BusName::try_from(MANAGER).map_err(|_| Unavailable)?;
        let owner = broker.get_name_owner(name).await.map_err(|_| Unavailable)?;
        if broker
            .get_connection_unix_user((&owner).into())
            .await
            .map_err(|_| Unavailable)?
            != uid
        {
            return Err(ServiceError::Identity);
        }
        // LoadUnit resolves the exact object. It neither starts the service nor
        // exposes the system manager to arguments outside the reviewed plan.
        let message = bus
            .call_method(
                Some(owner.as_str()),
                PATH,
                Some(INTERFACE),
                "LoadUnit",
                &(unit,),
            )
            .await
            .map_err(|_| Unavailable)?;
        let target: OwnedObjectPath = message.body().deserialize().map_err(|_| Unavailable)?;
        let rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender(owner.as_str())
            .path(target.as_str())
            .interface("org.freedesktop.DBus.Properties")
            .member("PropertiesChanged")
            .build()
            .map_err(|_| Unavailable)?;
        let messages = MessageStream::for_match_rule(rule, &bus, NonZeroUsize::new(MAX_EVENTS))
            .await
            .map_err(|_| Unavailable)?;
        bus.call_method(
            Some(owner.as_str()),
            PATH,
            Some(INTERFACE),
            "Subscribe",
            &(),
        )
        .await
        .map_err(|_| Unavailable)?;
        Ok(Self {
            bus,
            owner,
            messages,
        })
    }

    async fn finish(mut self, since: u64) -> Result<Completion, ServiceError> {
        use ServiceError::Unverified;
        // A reply from the same unique manager fences signals it already sent
        // before systemctl completed. A queue overflow or manager replacement is
        // ambiguous. Dropping this private connection also ends Subscribe.
        self.bus
            .call_method(
                Some(self.owner.as_str()),
                PATH,
                Some("org.freedesktop.DBus.Peer"),
                "Ping",
                &(),
            )
            .await
            .map_err(|_| Unverified)?;
        let broker = DBusProxy::new(&self.bus).await.map_err(|_| Unverified)?;
        let name = BusName::try_from(MANAGER).map_err(|_| Unverified)?;
        if broker.get_name_owner(name).await.map_err(|_| Unverified)? != self.owner {
            return Err(Unverified);
        }
        let mut evidence = Evidence::new(since);
        for _ in 0..MAX_EVENTS {
            let Some(message) = self.messages.next().now_or_never() else {
                return evidence.finish();
            };
            let message = message.ok_or(Unverified)?.map_err(|_| Unverified)?;
            if message.header().sender().map(|s| s.as_str()) != Some(self.owner.as_str())
                || message.body().len() > 128 * 1024
            {
                return Err(Unverified);
            }
            evidence.process(&message)?;
        }
        Err(Unverified)
    }
}

fn required(oneshot: bool, action: SystemdUnitAction) -> bool {
    use SystemdUnitAction::*;
    oneshot && matches!(action, Start | Restart)
}

pub(super) async fn submit(
    plan: &ServicePlan,
    gate: impl Future<Output = Result<(), ServiceError>> + Send,
) -> Result<Completion, ServiceError> {
    if !required(plan.is_oneshot(), plan.action()) {
        super::transport::mutate(plan, gate).await?;
        return Ok(Completion::Readback);
    }
    let mut watch = None;
    let ready = async {
        // Set up the passive subscription first so the caller's last
        // authorization / ownership check remains adjacent to the commit.
        let listener = tokio::time::timeout(LIMIT, Watch::start(plan.unit(), plan.user_scope()))
            .await
            .map_err(|_| ServiceError::Timeout)??;
        gate.await?;
        if listener.bus.is_closed() {
            return Err(ServiceError::Changed);
        }
        // Ignore any notifications queued during the guard. The manager
        // timestamps these events in microseconds on CLOCK_MONOTONIC.
        let stamp = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        let since =
            u64::try_from(i128::from(stamp.tv_sec) * 1_000_000 + i128::from(stamp.tv_nsec) / 1000)
                .map_err(|_| ServiceError::Unavailable)?;
        watch = Some((listener, since));
        Ok(())
    };
    super::transport::mutate(plan, ready).await?;
    let (watch, since) = watch.ok_or(ServiceError::Unverified)?;
    tokio::time::timeout(LIMIT, watch.finish(since))
        .await
        .map_err(|_| ServiceError::Unverified)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_ops::SystemdUnitAction::*;

    #[test]
    fn only_activation_of_a_collectable_service_needs_a_reference() {
        for action in [Start, Restart, Stop, Enable, Disable] {
            assert!(!required(false, action));
            assert_eq!(required(true, action), matches!(action, Start | Restart));
        }
    }

    #[test]
    fn no_remote_abstract_or_relative_bus() {
        for address in [
            "tcp:host=localhost,port=1",
            "unix:abstract=demo",
            "unix:path=relative",
            "unix:path=/no/../bus",
        ] {
            if let Ok(address) = address.parse() {
                assert_eq!(socket(&address), None);
            }
        }
        let address = "unix:path=/private/example".parse().unwrap();
        assert_eq!(socket(&address), Some(Path::new("/private/example")));
    }
}
