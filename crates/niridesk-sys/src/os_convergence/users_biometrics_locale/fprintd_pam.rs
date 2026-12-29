//! Passive fprintd owner probe and local PAM rule evidence for the
//! lock, login and authorization services. No authentication, enrollment
//! query, device activation, policy modification or policy generation.

use serde::{Deserialize, Serialize};

use crate::passkey::{FingerprintStatus, probe_fingerprint_service};
use crate::system_ops::pam_audit::{PamRuleState, Policy, Rule, Service};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FprintdPosture {
    pub fingerprint: FingerprintStatus,
    pub pam_module_installed: bool,
    pub lock: PamRuleState,
    pub greetd: PamRuleState,
    pub polkit: PamRuleState,
}

/// Service status and policy are separate. A local rule cannot establish
/// the active login service, stack order, device state or enrollment.
pub async fn probe_fprintd_posture() -> FprintdPosture {
    let mut posture = tokio::task::spawn_blocking(|| {
        let policy = Policy::system();
        let evidence = |service| policy.read(service).evidence(Rule::Fingerprint);
        FprintdPosture {
            pam_module_installed: Rule::Fingerprint.module_present(),
            lock: evidence(Service::Lock),
            greetd: evidence(Service::Greetd),
            polkit: evidence(Service::Polkit),
            ..FprintdPosture::default()
        }
    })
    .await
    .unwrap_or_default();
    posture.fingerprint = probe_fingerprint_service().await;
    posture
}
