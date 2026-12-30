//! WirelessEnabled changes every Wi-Fi adapter. Require explicit review,
//! no active radio, stable service identity and a local session. A scan
//! is an independent user request and only completes after LastScan moves.

use super::*;

pub struct RadioChange {
    before: Radio,
    actor: String,
}

#[derive(Clone)]
pub struct RadioReceipt {
    after: Radio,
}

impl Radio {
    pub fn toggle_restriction(&self) -> Option<Issue> {
        self.idle().err()
    }
    fn idle(&self) -> Result<(), Issue> {
        self.check()?;
        if self
            .adapters
            .iter()
            .any(|a| a.active != "/" || a.current != "/" || a.state == 100)
        {
            return Err(Issue::Occupied);
        }
        Ok(())
    }

    pub async fn review(&self) -> Result<RadioChange, Issue> {
        timeout(READ, async {
            let conn = local().await?;
            let broker = Broker::open(&conn).await?;
            self.prepare(&broker, &Local).await
        })
        .await
        .map_err(|_| Issue::Timeout)?
    }

    pub(super) async fn prepare(
        &self,
        broker: &Broker<'_>,
        gate: &impl Gate,
    ) -> Result<RadioChange, Issue> {
        self.idle()?;
        if !broker
            .access()
            .await?
            .rights
            .get("org.freedesktop.NetworkManager.enable-disable-wifi")
            .is_some_and(|value| value == "yes")
        {
            return Err(Issue::Permission);
        }
        let actor = gate.local().await?;
        if broker.radio().await? != *self {
            return Err(Issue::Changed);
        }
        Ok(RadioChange {
            before: self.clone(),
            actor,
        })
    }

    fn same_adapters(&self, other: &Self) -> bool {
        self.bus == other.bus
            && self.owner == other.owner
            && self.hardware == other.hardware
            && self.adapters.len() == other.adapters.len()
            && self.adapters.iter().zip(&other.adapters).all(|(a, b)| {
                a.path == b.path
                    && a.udi == b.udi
                    && a.interface == b.interface
                    && a.managed == b.managed
            })
    }

    pub async fn scan(&self) -> Result<(), Issue> {
        let _guard = WRITER.try_lock().map_err(|_| Issue::Busy)?;
        timeout(Duration::from_secs(18), async {
            let conn = local().await?;
            self.scan_with(&Broker::open(&conn).await?).await
        })
        .await
        .map_err(|_| Issue::ScanUnavailable)?
    }

    pub(super) async fn scan_with(&self, broker: &Broker<'_>) -> Result<(), Issue> {
        self.check()?;
        if !self.enabled {
            return Err(Issue::WifiOff);
        }
        if *self != broker.radio().await? {
            return Err(Issue::Changed);
        }
        let mut pending = Vec::new();
        for d in &self.adapters {
            let p = broker.proxy(&d.path, WIRELESS).await?;
            let stamp: i64 = p.get_property("LastScan").await.map_err(failure)?;
            pending.push((p, stamp));
        }
        // Never send names, directed probes or hidden-SSID options.
        for (radio, _) in &pending {
            let opts = HashMap::<&str, OwnedVariant>::new();
            radio
                .call_with_flags::<_, _, ()>("RequestScan", MethodFlags::NO_AUTO_START, &(opts,))
                .await
                .map_err(|_| Issue::ScanUnavailable)?
                .ok_or(Issue::ScanUnavailable)?;
        }
        for _ in 0..40 {
            let mut done = true;
            for (p, stamp) in &pending {
                let current: i64 = p.get_property("LastScan").await.map_err(failure)?;
                if current <= *stamp || current < 0 {
                    done = false;
                }
            }
            if done {
                if !self.same_adapters(&broker.radio().await?) {
                    return Err(Issue::Changed);
                }
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(350)).await;
        }
        Err(Issue::ScanUnavailable)
    }
}

impl RadioChange {
    pub fn enabling(&self) -> bool {
        !self.before.enabled
    }
    pub fn devices(&self) -> impl Iterator<Item = &str> {
        self.before.adapters.iter().map(|a| a.interface.as_str())
    }

    pub async fn apply(self) -> Result<RadioReceipt, Issue> {
        let _guard = WRITER.try_lock().map_err(|_| Issue::Busy)?;
        timeout(Duration::from_secs(14), async {
            let conn = local().await?;
            self.execute(&Broker::open(&conn).await?, &Local).await
        })
        .await
        .map_err(|_| Issue::Unverified)?
    }

    pub(super) async fn execute(
        self,
        broker: &Broker<'_>,
        gate: &impl Gate,
    ) -> Result<RadioReceipt, Issue> {
        if self.before.prepare(broker, gate).await?.actor != self.actor {
            return Err(Issue::Changed);
        }
        let p = broker
            .proxy(NM_PATH, "org.freedesktop.DBus.Properties")
            .await?;
        let value = zbus::Variant::from(self.enabling());
        p.call_with_flags::<_, _, ()>(
            "Set",
            MethodFlags::NO_AUTO_START,
            &(NM_IFACE, "WirelessEnabled", value),
        )
        .await
        .map_err(failure)?
        .ok_or(Issue::Unverified)?;
        // Firmware events can lag the setter. Do not claim that enabling
        // the radio established a connection. If an autoconnection starts,
        // disable undo rather than interrupting a newly started session.
        for _ in 0..12 {
            let after = broker.radio().await.map_err(|_| Issue::Unverified)?;
            if !self.before.same_adapters(&after) {
                return Err(Issue::Unverified);
            }
            if after.enabled == self.enabling() {
                return Ok(RadioReceipt { after });
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Err(Issue::Unverified)
    }
}

impl RadioReceipt {
    pub fn enabled(&self) -> bool {
        self.after.enabled
    }
    pub fn can_undo(&self, current: &Radio) -> bool {
        self.after.same_adapters(current)
            && self.after.enabled == current.enabled
            && self.after.idle().is_ok()
            && current.idle().is_ok()
            && self
                .after
                .adapters
                .iter()
                .zip(&current.adapters)
                .all(|(a, b)| a.auto == b.auto)
    }
    pub async fn review_undo(&self, current: &Radio) -> Result<RadioChange, Issue> {
        if !self.can_undo(current) {
            return Err(Issue::Changed);
        }
        current.review().await
    }
}
