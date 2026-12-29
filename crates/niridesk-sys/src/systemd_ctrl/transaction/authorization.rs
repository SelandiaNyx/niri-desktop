//! Encode one reviewed system unit. Activation domains with policy
//! evidence cannot fall through to the generic package or timer methods.
//! No privilege escalation or system probe occurs in this conversion.

use super::{ServiceError, ServicePlan, container, firewall, remote::Scope};
use niridesk_config::services::Request;

impl ServicePlan {
    pub(in super::super) fn authorize(&self) -> Result<Request, ServiceError> {
        let uid = crate::fs_safe::effective_uid();
        if container::involves(&self.target, &self.before) {
            if !Scope::Container.permits(self) {
                return Err(ServiceError::Protected);
            }
            return Request::new_container(
                uid,
                &self.target,
                self.action,
                &self.before,
                self.container_revision
                    .as_deref()
                    .ok_or(ServiceError::Protected)?,
            );
        }
        if firewall::involves(&self.target, &self.before) {
            if !Scope::Firewall.permits(self) {
                return Err(ServiceError::Protected);
            }
            return Request::new_firewall(
                uid,
                &self.target,
                self.action,
                &self.before,
                self.firewall_revision
                    .as_deref()
                    .ok_or(ServiceError::Protected)?,
            );
        }
        if self.firewall_revision.is_some() || self.container_revision.is_some() {
            return Err(ServiceError::Protected);
        }
        Request::new(
            uid,
            &self.target,
            self.action,
            &self.before,
            self.timer.as_deref().map(|pair| (&pair.0, &pair.1)),
        )
    }
}
