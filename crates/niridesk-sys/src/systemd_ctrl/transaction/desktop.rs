//! App-specific service actions. Keep the selected launcher and the exact package
//! manifest together until the final readback. Neither an app title, a package
//! guessed from an icon, nor a list-timers row ever grants mutation authority.
//! Include only digests in durable receipts, never Exec strings or user paths.

#[cfg(test)]
mod tests;

use std::sync::Arc;

use super::{
    Control, Manager, ServiceError as Error, ServiceOutcome, ServicePlan, Snapshot,
    SystemdUnitAction as Action, Target, apply_service_action_guarded, check, failed,
    journal::{self, ApplicationProof},
    prepare,
};
use crate::apps_and_store::{DesktopAppEntry, current_launcher, xdg_application_dirs};
use crate::probe_desktop_package;
use niridesk_config::{proof, services::template_name};

type Unit = (String, bool);

struct Association {
    app: DesktopAppEntry,
    package: String,
    units: Vec<Unit>,
    version: String,
}

/// A read-only association. There is no public constructor accepting a list of
/// privileged units. The section, pending confirmation and reply share one copy.
#[derive(Clone)]
pub struct DesktopServiceScope(Arc<Association>);

async fn launcher_version(app: &DesktopAppEntry) -> Result<String, Error> {
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        current_launcher(&app, &xdg_application_dirs()).map(|v| v.version)
    })
    .await
    .map_err(|_| Error::Unavailable)?
    .ok_or(Error::Changed)
}

impl DesktopServiceScope {
    fn bind(
        app: &DesktopAppEntry,
        launcher: &str,
        package: &str,
        units: Vec<Unit>,
    ) -> Result<Self, Error> {
        let raw =
            serde_json::to_string(&(launcher, package, &units)).map_err(|_| Error::Incomplete)?;
        let version = proof::content("desktop-services-v1", Some(&raw));
        Ok(Self(Arc::new(Association {
            app: app.clone(),
            package: package.to_string(),
            units,
            version,
        })))
    }

    /// Called only for an explicitly opened app's Services tab. The reverse
    /// package lookup already checks ownership again after reading the manifest.
    pub async fn probe(app: &DesktopAppEntry) -> Result<Option<Self>, Error> {
        let version = launcher_version(app).await?;
        let Some(package) = probe_desktop_package(&app.desktop_path)
            .await
            .map_err(|_| Error::Package)?
        else {
            return Ok(None);
        };
        let units = package.service_units().await.map_err(|_| Error::Package)?;
        if launcher_version(app).await? != version {
            return Err(Error::Changed);
        }
        Self::bind(app, &version, package.name(), units).map(Some)
    }

    pub fn package(&self) -> &str {
        &self.0.package
    }

    pub fn units(&self) -> &[(String, bool)] {
        &self.0.units
    }

    /// Instances are candidates only. observe() still proves the actual loaded
    /// filename, package owner, canonical ID, overrides and install relationships.
    fn includes(&self, unit: &str, user: bool) -> bool {
        if unit.matches('@').count() > 1 {
            return false;
        }
        let template = template_name(unit);
        self.0.units.iter().any(|(file, scope)| {
            *scope == user && (unit == file || template.as_ref() == Some(file))
        })
    }

    fn compare(&self, current: Option<&Self>) -> Result<(), Error> {
        if current.is_some_and(|other| other.0.version == self.0.version) {
            Ok(())
        } else {
            Err(Error::Package)
        }
    }

    async fn rediscover(&self) -> Result<(), Error> {
        self.compare(Self::probe(&self.0.app).await?.as_ref())
    }

    fn owns(&self, plan: &ServicePlan) -> Result<(), Error> {
        if plan.package() != Some(self.package())
            || plan.timer.is_some()
            || !self.includes(plan.unit(), plan.user_scope())
        {
            return Err(Error::Package);
        }
        Ok(())
    }

    /// A timer may run immediately when armed (missed boot deadline or a
    /// persistent calendar). Require the manager's Unit + Triggers relation and
    /// the actual service file in the same package and bus, even when only the
    /// startup link changes. A stop can always be reviewed independently, but
    /// without a known target it cannot offer a restart as an inverse.
    async fn activation(
        &self,
        manager: &impl Control,
        plan: &ServicePlan,
    ) -> Result<Option<String>, Error> {
        if !plan.unit().ends_with(".timer") {
            return Ok(None);
        }
        let user = plan.user_scope();
        let unit = plan
            .before
            .trigger_service
            .as_deref()
            .filter(|unit| unit.ends_with(".service") && self.includes(unit, user))
            .ok_or(Error::TimerTarget)?;
        let target = Target {
            unit: unit.to_owned(),
            user,
            package: Some(self.package().to_owned()),
        };
        let service = manager.observe(&target, false).await?;
        activation_version(&target, &service).map(Some)
    }

    async fn attach(
        &self,
        manager: &impl Control,
        mut plan: ServicePlan,
    ) -> Result<ServicePlan, Error> {
        self.owns(&plan)?;
        let activation = match self.activation(manager, &plan).await {
            Ok(key) => key,
            Err(_) if plan.action == Action::Stop => None,
            Err(error) => return Err(error),
        };
        plan.application = Some(ApplicationProof {
            scope: self.0.version.clone(),
            activation,
        });
        plan.requires_gate = true;
        Ok(plan)
    }

    /// None requests an explicit startup-link toggle using the observed state.
    /// It never requests "run now" or a guessed activation service.
    pub async fn prepare_action(
        &self,
        unit: &str,
        user: bool,
        action: Option<Action>,
    ) -> Result<ServicePlan, Error> {
        if !self.includes(unit, user) {
            return Err(Error::Package);
        }
        let ((), plan) = tokio::try_join!(
            self.rediscover(),
            prepare(&Manager, unit, user, Some(self.package()), action)
        )?;
        self.attach(&Manager, plan).await
    }

    fn receipt_unit(&self, record: &journal::Record) -> Option<String> {
        let target = record.target();
        (record
            .application()
            .is_some_and(|app| app.scope == self.0.version)
            && target.package.as_deref() == Some(self.package())
            && self.includes(&target.unit, target.user))
        .then_some(target.unit)
    }

    /// For restoring an app startup change after closing or reopening the view.
    /// No package actions or service queries are triggered by this local hint.
    pub async fn last_change(&self, user: bool) -> Option<String> {
        let record = tokio::task::spawn_blocking(move || journal::latest(user))
            .await
            .ok()?
            .ok()??;
        self.receipt_unit(&record)
    }

    pub async fn prepare_undo(&self, unit: &str, user: bool) -> Result<ServicePlan, Error> {
        let record = tokio::task::spawn_blocking(move || journal::latest(user))
            .await
            .map_err(|_| Error::Snapshot)??
            .ok_or(Error::Changed)?;
        if self.receipt_unit(&record).as_deref() != Some(unit) {
            return Err(Error::Changed);
        }
        let mut plan = self
            .prepare_action(unit, user, Some(record.action()))
            .await?;
        if record.application() != plan.application.as_ref() {
            return Err(Error::Changed);
        }
        record.check(&plan.before)?;
        plan.requires_receipt = true;
        Ok(plan)
    }

    async fn verify_activation(
        &self,
        manager: &impl Control,
        plan: &ServicePlan,
    ) -> Result<(), Error> {
        self.owns(plan)?;
        let expected = plan
            .application
            .as_ref()
            .filter(|p| plan.requires_gate && p.scope == self.0.version)
            .ok_or(Error::Changed)?;
        if plan.action == Action::Stop && expected.activation.is_none() {
            return Ok(());
        }
        if self.activation(manager, plan).await? != expected.activation {
            return Err(Error::Changed);
        }
        Ok(())
    }

    async fn verify(&self, plan: &ServicePlan) -> Result<(), Error> {
        tokio::try_join!(self.rediscover(), self.verify_activation(&Manager, plan))?;
        Ok(())
    }

    pub async fn apply(&self, plan: ServicePlan) -> ServiceOutcome {
        // Rechecking before asking for authorization avoids unnecessary prompts.
        // The second check runs inside the existing READY -> COMMIT gate. It
        // includes the app proof even for a runtime inverse from an open view.
        if let Err(error) = self.verify(&plan).await {
            return failed(error, None);
        }
        let mut outcome = apply_service_action_guarded(plan.clone(), self.verify(&plan)).await;
        if outcome.result.is_ok() && self.verify(&plan).await.is_err() {
            outcome.result = Err(Error::Unverified);
            outcome.undo = None;
        }
        outcome
    }
}

fn activation_version(target: &Target, service: &Snapshot) -> Result<String, Error> {
    if !service.names.contains(&target.unit) {
        return Err(Error::TimerTarget);
    }
    // Package-scoped timers may not indirectly start a protected session alias
    // that this panel would be unable to stop safely.
    if service
        .names
        .iter()
        .any(|name| niridesk_config::services::protects_session(name, target.user, Action::Stop))
    {
        return Err(Error::Protected);
    }
    // An active service is not run twice when its timer fires. That normal state
    // is permitted only after all other safety and alias checks have passed.
    match check(target, Action::Start, service) {
        Ok(()) => {}
        Err(Error::Changed) if service.status.active == "active" => {}
        Err(error) => return Err(error),
    }
    // A completed job naturally changes invocation and timestamps. Compare
    // identity and activation policy, not those transient runtime fields.
    let raw = serde_json::to_string(&(
        target,
        &service.fragment,
        &service.digest,
        &service.names,
        &service.additions,
        service.oneshot,
        service.can_start,
        service.unsafe_start,
    ))
    .map_err(|_| Error::Incomplete)?;
    Ok(proof::content("desktop-timer-activation-v1", Some(&raw)))
}
