//! One transaction, one service, one activation after the commit barrier.
//! A skipped condition also emits a successful Result. Require a real main
//! process, a matching condition check and a final transition back to dead.
//! Keep no unit environment, arguments or D-Bus message beyond the operation.

use super::{Completion, ServiceError};
use std::collections::HashMap;
use zbus::{Message, OwnedVariant};

type Fields = HashMap<String, OwnedVariant>;
type Changed = (String, Fields, Vec<String>);

pub(super) struct Evidence {
    since: u64,
    checked: Option<u64>,
    conditions: bool,
    launched: Option<u64>,
    successful: bool,
    exited: Option<u64>,
    changed: Option<u64>,
}

impl Evidence {
    pub(super) fn new(since: u64) -> Self {
        Self {
            since,
            checked: None,
            conditions: false,
            launched: None,
            successful: false,
            exited: None,
            changed: None,
        }
    }

    pub(super) fn process(&mut self, message: &Message) -> Result<(), ServiceError> {
        let (interface, data, _): Changed = message
            .body()
            .deserialize()
            .map_err(|_| ServiceError::Unverified)?;
        self.update(&interface, &data)
    }

    fn update(&mut self, interface: &str, data: &Fields) -> Result<(), ServiceError> {
        let number = |key: &str| data.get(key).and_then(|value| u64::try_from(value).ok());
        let flag = |key: &str| data.get(key).and_then(|value| bool::try_from(value).ok());
        let string = |key: &str| data.get(key).and_then(|value| <&str>::try_from(value).ok());
        match interface {
            "org.freedesktop.systemd1.Service" => {
                // During ExecStartPre there may be no main PID yet. Only count
                // the timestamp when the manager also reports a real PID.
                if let Some(time) =
                    number("ExecMainStartTimestampMonotonic").filter(|v| *v > self.since)
                    && data
                        .get("ExecMainPID")
                        .and_then(|v| u32::try_from(v).ok())
                        .is_some_and(|v| v > 0)
                {
                    self.launched = Some(time);
                }
                if let Some(result) = string("Result") {
                    self.successful = result == "success";
                }
            }
            "org.freedesktop.systemd1.Unit" => {
                let Some(time) = number("ConditionTimestampMonotonic").filter(|v| *v > self.since)
                else {
                    return Ok(());
                };
                // A second invocation before the readback cannot be attributed
                // to the reviewed job, even if it ran the same executable.
                if self.checked.is_some_and(|previous| previous != time) {
                    return Err(ServiceError::Unverified);
                }
                self.checked = Some(time);
                self.conditions = flag("ConditionResult").ok_or(ServiceError::Unverified)?;
                self.changed = None;
                if self.conditions
                    && flag("AssertResult") == Some(true)
                    && string("ActiveState") == Some("inactive")
                    && string("SubState") == Some("dead")
                {
                    self.exited = number("InactiveExitTimestampMonotonic");
                    self.changed = number("StateChangeTimestampMonotonic");
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn finish(self) -> Result<Completion, ServiceError> {
        if self.checked.is_some() && !self.conditions && self.launched.is_none() {
            return Err(ServiceError::Skipped);
        }
        if let (Some(check), Some(start), Some(exit), Some(change)) =
            (self.checked, self.launched, self.exited, self.changed)
            && self.successful
            && self.conditions
            && check <= start
            && check <= exit
            && change >= start
            && change >= exit
        {
            return Ok(Completion::Ran(change));
        }
        Err(ServiceError::Unverified)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UNIT: &str = "org.freedesktop.systemd1.Unit";
    const SERVICE: &str = "org.freedesktop.systemd1.Service";

    fn string(value: &str) -> OwnedVariant {
        zbus::Str::from(value).into()
    }

    fn unit(at: u64, condition: bool) -> Fields {
        Fields::from([
            ("ConditionTimestampMonotonic".into(), at.into()),
            ("ConditionResult".into(), condition.into()),
            ("AssertResult".into(), true.into()),
            ("ActiveState".into(), string("inactive")),
            ("SubState".into(), string("dead")),
            ("InactiveExitTimestampMonotonic".into(), 115u64.into()),
            ("StateChangeTimestampMonotonic".into(), 120u64.into()),
        ])
    }

    fn service(at: u64, pid: u32, result: &str) -> Fields {
        Fields::from([
            ("ExecMainStartTimestampMonotonic".into(), at.into()),
            ("ExecMainPID".into(), pid.into()),
            ("Result".into(), string(result)),
        ])
    }

    #[test]
    fn manager_default_success_and_skipped_condition_are_not_execution() {
        let mut proof = Evidence::new(100);
        proof.update(SERVICE, &service(0, 0, "success")).unwrap();
        proof.update(UNIT, &unit(101, false)).unwrap();
        assert!(matches!(proof.finish(), Err(ServiceError::Skipped)));
        for current in [
            service(0, 0, "success"),
            service(105, 0, "success"),
            service(89, 8, "success"),
            service(105, 8, "exit-code"),
            service(199, 8, "success"),
        ] {
            let mut proof = Evidence::new(100);
            proof.update(SERVICE, &current).unwrap();
            proof.update(UNIT, &unit(101, true)).unwrap();
            assert!(matches!(proof.finish(), Err(ServiceError::Unverified)));
        }
    }

    #[test]
    fn only_one_fresh_activation_can_confirm_an_unloaded_job() {
        let mut proof = Evidence::new(100);
        proof.update(UNIT, &unit(89, false)).unwrap();
        proof.update(SERVICE, &service(105, 11, "success")).unwrap();
        proof.update(UNIT, &unit(102, true)).unwrap();
        assert!(matches!(proof.finish(), Ok(Completion::Ran(120))));

        let mut proof = Evidence::new(100);
        proof.update(UNIT, &unit(102, true)).unwrap();
        assert_eq!(
            proof.update(UNIT, &unit(103, true)),
            Err(ServiceError::Unverified)
        );

        let mut proof = Evidence::new(100);
        proof.update(SERVICE, &service(105, 11, "success")).unwrap();
        let mut last = unit(102, true);
        last.insert("ActiveState".into(), string("activating"));
        proof.update(UNIT, &last).unwrap();
        assert!(matches!(proof.finish(), Err(ServiceError::Unverified)));
    }
}
