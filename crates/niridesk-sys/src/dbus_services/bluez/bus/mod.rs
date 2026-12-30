//! Dual identity for BlueZ: bus instance plus the existing root-owned
//! unique connection. Every operation uses this destination without
//! activation or property caching. Never log a daemon or agent reply.

use super::super::passive::{Service, connect_local};
use super::{
    graph::{ADAPTER, DEVICE, Objects, parse},
    *,
};
use tokio::time::timeout;
use zbus::{ObjectPath, Variant, fdo::DBusProxy, proxy::MethodFlags};

#[cfg(test)]
mod tests;

const NAME: &str = "org.bluez";
const MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const FLAGS: MethodFlags = MethodFlags::NO_AUTO_START;

pub(super) struct Broker<'a> {
    service: Service<'a>,
    authority: Authority,
    #[cfg(test)]
    fixture: Option<Result<(), Issue>>,
}

fn failure(error: zbus::Error) -> Issue {
    // zbus 6 promotes standard D-Bus errors to FDO while preserving
    // BlueZ-specific names as MethodError. Match both without inspecting
    // details, which can include data from a pairing agent.
    use zbus::DBusError;
    match error {
        zbus::Error::MethodError(name, _, _) => failure_name(name.as_str()),
        zbus::Error::FDO(e) => failure_name(e.name().as_str()),
        _ => Issue::Unverified,
    }
}

fn failure_name(name: &str) -> Issue {
    match name.rsplit('.').next() {
        Some("AccessDenied" | "NotAuthorized" | "PermissionDenied" | "AuthFailed") => {
            Issue::Permission
        }
        Some("UnknownMethod" | "NotSupported" | "UnknownProperty") => Issue::Unsupported,
        Some("AuthenticationCanceled" | "Canceled" | "Cancelled") => Issue::Cancelled,
        Some(
            "AuthenticationRejected"
            | "AuthenticationFailed"
            | "AuthenticationTimeout"
            | "Rejected",
        ) => Issue::Authentication,
        Some("InProgress" | "Busy") => Issue::Busy,
        Some(
            "UnknownObject" | "DoesNotExist" | "NotReady" | "AlreadyConnected" | "NotConnected"
            | "AlreadyExists",
        ) => Issue::Changed,
        Some(
            "NoReply" | "Timeout" | "TimedOut" | "Disconnected" | "NameHasNoOwner"
            | "ServiceUnknown",
        ) => Issue::Unverified,
        _ => Issue::Failed,
    }
}

pub(super) async fn local() -> Result<Connection, Issue> {
    connect_local().await.map_err(|_| Issue::Unavailable)
}

pub(super) async fn read(connection: &Connection) -> Result<Catalog, Issue> {
    Broker::open(connection).await?.catalog().await
}

impl<'a> Broker<'a> {
    async fn resolve(connection: &'a Connection) -> Result<(Self, u32), Issue> {
        let service = Service::existing(connection, NAME)
            .await
            .map_err(|_| Issue::Unavailable)?;
        let bus = DBusProxy::new(connection)
            .await
            .map_err(|_| Issue::Unavailable)?;
        let id = bus
            .get_id()
            .await
            .map_err(|_| Issue::Unavailable)?
            .to_string();
        let (owner, uid) = {
            let manager = service
                .proxy("/", MANAGER)
                .await
                .map_err(|_| Issue::Unavailable)?;
            let uid = bus
                .get_connection_unix_user(manager.destination().clone())
                .await
                .map_err(|_| Issue::Permission)?;
            (manager.destination().to_string(), uid)
        };
        Ok((
            Self {
                service,
                authority: Authority { bus: id, owner },
                #[cfg(test)]
                fixture: None,
            },
            uid,
        ))
    }

    pub(super) async fn open(connection: &'a Connection) -> Result<Self, Issue> {
        let (server, uid) = Self::resolve(connection).await?;
        if uid != 0 {
            return Err(Issue::Permission);
        }
        server.verify().await?;
        Ok(server)
    }

    pub(super) async fn guard(&self) -> Result<(), Issue> {
        #[cfg(test)]
        if let Some(result) = self.fixture {
            return result;
        }
        crate::net_control::can_manage_peripherals()
            .await
            .map_err(|_| Issue::Session)
    }

    pub(super) async fn verify(&self) -> Result<(), Issue> {
        self.service.verify().await.map_err(|_| Issue::Changed)
    }

    pub(super) async fn catalog(&self) -> Result<Catalog, Issue> {
        let proxy = self
            .service
            .proxy("/", MANAGER)
            .await
            .map_err(|_| Issue::Unavailable)?;
        let objects: Objects = proxy
            .call_with_flags("GetManagedObjects", FLAGS, &())
            .await
            .map_err(failure)?
            .ok_or(Issue::Incomplete)?;
        self.verify().await?;
        parse(objects, self.authority.clone())
    }

    async fn control<B: serde::Serialize + zbus::DynamicType>(
        &self,
        path: &str,
        interface: &'static str,
        method: &'static str,
        args: &B,
    ) -> Result<(), Issue> {
        let proxy = self
            .service
            .proxy(path, interface)
            .await
            .map_err(|_| Issue::Changed)?;
        self.verify().await?;
        proxy
            .call_with_flags::<_, _, ()>(method, FLAGS, args)
            .await
            .map_err(failure)?
            .ok_or(Issue::Unverified)?;
        self.verify().await.map_err(|_| Issue::Unverified)
    }

    pub(super) async fn send(&self, request: &Request) -> Result<(), Issue> {
        let action = request.action();
        let budget = if action == Action::Pair {
            Duration::from_secs(65)
        } else {
            Duration::from_secs(15)
        };
        timeout(budget, async {
            let radio = request.adapter().object_path.as_str();
            if let Action::Power(on) = action {
                return self
                    .control(
                        radio,
                        PROPERTIES,
                        "Set",
                        &(ADAPTER, "Powered", Variant::from(on)),
                    )
                    .await;
            }
            let peer = request
                .device()
                .ok_or(Issue::Changed)?
                .info()
                .object_path
                .as_str();
            match action {
                Action::Pair => self.control(peer, DEVICE, "Pair", &()).await,
                Action::Connect => self.control(peer, DEVICE, "Connect", &()).await,
                Action::Disconnect => self.control(peer, DEVICE, "Disconnect", &()).await,
                Action::Trust(on) => {
                    self.control(
                        peer,
                        PROPERTIES,
                        "Set",
                        &(DEVICE, "Trusted", Variant::from(on)),
                    )
                    .await
                }
                Action::Forget => {
                    let object = ObjectPath::try_from(peer).map_err(|_| Issue::Changed)?;
                    self.control(radio, ADAPTER, "RemoveDevice", &(object,))
                        .await
                }
                _ => Err(Issue::Unsupported),
            }
        })
        .await
        .map_err(|_| Issue::Unverified)?
    }

    pub(super) async fn discovery(&self, path: &str, start: bool) -> Result<(), Issue> {
        let verb = if start {
            "StartDiscovery"
        } else {
            "StopDiscovery"
        };
        timeout(READ, self.control(path, ADAPTER, verb, &()))
            .await
            .map_err(|_| Issue::Unverified)?
    }
}
