//! Resolve an SNI service via the bus without activating it. All subsequent properties,
//! methods and menu calls on the returned client target only that unique connection.

use super::{OWNER_PID_QUERY_TIMEOUT, SniError, SniItemClient};

impl SniItemClient {
    /// Resolve even an already unique name when rechecking liveness after an async response.
    /// A PID can host several distinct connections and a well-known name can be transferred.
    pub async fn pin_owner(&self) -> Result<Self, SniError> {
        let name = zbus::names::BusName::try_from(self.bus_name())
            .map_err(|_| SniError::InvalidServiceAddress(self.bus_name.clone()))?;
        let owner = tokio::time::timeout(OWNER_PID_QUERY_TIMEOUT, async {
            let bus = zbus::fdo::DBusProxy::new(&self.conn).await?;
            bus.get_name_owner(name).await
        })
        .await
        .map_err(|_| SniError::Fdo(zbus::fdo::Error::Timeout("GetNameOwner".into())))??;
        // The bus daemon is a special non-colon name. It cannot be a tray application.
        if !owner.as_str().starts_with(':') {
            return Err(SniError::InvalidServiceAddress(self.bus_name.clone()));
        }
        Self::new(
            self.conn.clone(),
            owner.to_string(),
            self.object_path.clone(),
        )
    }
}
