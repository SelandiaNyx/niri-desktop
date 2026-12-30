//! One review authorizes one operation. Recheck the session, exact service
//! and selected endpoint immediately before dispatch. A successful reply
//! still requires readback. Never replay an ambiguous command or pretend
//! that undo could restore deleted keys or a previous connection.

use super::{bus::Broker, *};
use tokio::time::timeout;

#[derive(Clone)]
pub struct Request {
    pub(super) before: Adapter,
    // Index only into our immutable owned snapshot, never a fresh list.
    index: Option<usize>,
    action: Action,
}

pub struct Change {
    pub(super) request: Request,
    reviewed: Instant,
}

pub struct Receipt {
    inverse: Option<Request>,
}

impl Receipt {
    pub fn undo(&self) -> Option<&Request> {
        self.inverse.as_ref()
    }
}

impl Adapter {
    pub fn request(&self, device: Option<&Device>, action: Action) -> Result<Request, Issue> {
        let index = device
            .map(|peer| {
                self.devices()
                    .iter()
                    .position(|d| std::ptr::eq(d, peer))
                    .ok_or(Issue::Changed)
            })
            .transpose()?;
        self.permit(device, action)?;
        Ok(Request {
            before: self.clone(),
            index,
            action,
        })
    }
}

impl Request {
    pub fn adapter(&self) -> &BluetoothAdapterInfo {
        self.before.info()
    }
    pub fn device(&self) -> Option<&Device> {
        self.index.and_then(|i| self.before.devices().get(i))
    }
    pub fn action(&self) -> Action {
        self.action
    }

    pub fn validate(&self, data: &Catalog) -> Result<(), Issue> {
        let current = data.matching(&self.before)?;
        if current.info() != self.before.info() || !self.before.same_links(current, self.device()) {
            return Err(Issue::Changed);
        }
        current.permit(self.device(), self.action)
    }

    pub async fn review(self) -> Result<Change, Issue> {
        timeout(READ, async {
            let conn = bus::local().await?;
            self.prepare(&Broker::open(&conn).await?).await
        })
        .await
        .map_err(|_| Issue::Timeout)?
    }

    pub(super) async fn prepare(self, server: &Broker<'_>) -> Result<Change, Issue> {
        server.guard().await?;
        self.validate(&server.catalog().await?)?;
        Ok(Change {
            request: self,
            reviewed: Instant::now(),
        })
    }

    fn readback(&self, data: &Catalog) -> Result<Option<Receipt>, Issue> {
        let now = data.matching(&self.before)?;
        let prior = self.before.info();
        if now.info().discovering || !now.info().powered && self.device().is_some() {
            return Err(Issue::Changed);
        }
        if let Action::Power(want) = self.action {
            if !want && now.devices().iter().any(|v| v.info.connected) {
                return Err(Issue::Changed);
            }
            if now.info().powered != want {
                return Ok(None);
            }
            // Enabling a radio may cause BlueZ to reconnect accessories.
            // In that case the action is verified but powering off is unsafe.
            return Ok(Some(Receipt {
                inverse: now.request(None, Action::Power(!want)).ok(),
            }));
        }
        let peer = self.device().ok_or(Issue::Changed)?;
        if prior.powered != now.info().powered || !self.before.same_links(now, Some(peer)) {
            return Err(Issue::Changed);
        }
        let current = now
            .devices()
            .iter()
            .find(|d| d.info.object_path == peer.info.object_path);
        if self.action == Action::Forget && current.is_none() {
            if now
                .devices()
                .iter()
                .any(|d| d.info.address == peer.info.address)
            {
                return Err(Issue::Changed);
            }
            return Ok(Some(Receipt { inverse: None }));
        }
        let current = current
            .filter(|d| d.same_target(peer))
            .ok_or(Issue::Changed)?;
        if peer.unchanged(current) {
            return Ok(None);
        }
        let i = current.info();
        let old = peer.info();
        let pairing = i.paired == old.paired && current.bonded == peer.bonded;
        let inverse = match self.action {
            Action::Connect | Action::Disconnect
                if pairing && i.trusted == old.trusted && i.connected != old.connected =>
            {
                Some(if i.connected {
                    Action::Disconnect
                } else {
                    Action::Connect
                })
            }
            Action::Trust(want) if pairing && i.connected == old.connected && i.trusted == want => {
                Some(Action::Trust(!want))
            }
            // Pair may establish a connection but must never set Trusted.
            // Even a successful pairing cannot be undone by silently
            // deleting the keys. Forget always has its own confirmation.
            Action::Pair if !i.trusted && i.paired => None,
            Action::Pair if !i.trusted => return Ok(None),
            _ => return Err(Issue::Changed),
        };
        Ok(Some(Receipt {
            inverse: inverse.and_then(|op| now.request(Some(current), op).ok()),
        }))
    }
}

impl Change {
    pub fn request(&self) -> &Request {
        &self.request
    }

    pub(super) async fn recheck(&self, server: &Broker<'_>) -> Result<(), Issue> {
        timeout(READ, async {
            server.guard().await?;
            self.request.validate(&server.catalog().await?)?;
            if self.reviewed.elapsed() >= FRESH {
                return Err(Issue::Changed);
            }
            server.verify().await
        })
        .await
        .map_err(|_| Issue::Timeout)?
    }

    pub(super) async fn execute(self, server: &Broker<'_>) -> Result<Receipt, Issue> {
        if self.request.action == Action::Scan {
            return Err(Issue::Unsupported);
        }
        self.recheck(server).await?;
        let result = server.send(&self.request).await;
        timeout(READ, async {
            loop {
                let view = server.catalog().await.map_err(|_| Issue::Unverified)?;
                if let Err(reason) = result {
                    // A lost response cannot authorize an undo. A denial
                    // only proves failure when the endpoint is unchanged.
                    return if self.request.validate(&view).is_ok() {
                        Err(reason)
                    } else {
                        Err(Issue::Unverified)
                    };
                }
                match self.request.readback(&view) {
                    Ok(Some(receipt)) => return Ok(receipt),
                    Ok(None) => tokio::time::sleep(Duration::from_millis(180)).await,
                    Err(_) => return Err(Issue::Unverified),
                }
            }
        })
        .await
        .map_err(|_| Issue::Unverified)?
    }

    pub async fn apply(self) -> Result<Receipt, Issue> {
        let _lock = WRITER.try_lock().map_err(|_| Issue::Busy)?;
        let conn = timeout(READ, bus::local())
            .await
            .map_err(|_| Issue::Timeout)??;
        let broker = timeout(READ, Broker::open(&conn))
            .await
            .map_err(|_| Issue::Timeout)??;
        self.execute(&broker).await
    }
}
