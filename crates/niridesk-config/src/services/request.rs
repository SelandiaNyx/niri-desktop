//! Six bounded arguments. No user path, option, arbitrary executable,
//! command, serialized snapshot or claimed authorization enters the
//! administrator. The verifier must rediscover the exact same evidence.

use super::{
    ServiceError as Error, Snapshot, SystemdUnitAction as Action, Target, check,
    check_service_action,
};
use crate::proof::{self, is_token};

pub const VERSION: &str = "service-v1";
const MAX_AGE: i64 = 55;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    actor: u32,
    target: Target,
    timer: Option<Target>,
    action: Action,
    seal: String,
    policy_revision: Option<String>,
    issued: i64,
    nonce: String,
}

fn package(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with(['.', '-'])
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"@._+-".contains(&b))
}

fn reviewed(
    target: &Target,
    action: Action,
    before: &Snapshot,
    timer: Option<(&Target, &Snapshot)>,
) -> Result<String, Error> {
    if target.user || target.package.as_deref().is_some_and(|p| !package(p)) {
        return Err(Error::Invalid);
    }
    if !before.names.contains(&target.unit)
        || !is_token(&before.digest)
        || !is_token(&before.properties)
    {
        return Err(Error::Identity);
    }
    check(target, action, before)?;
    if let Some((clock, view)) = timer {
        if clock.user
            || clock.package.is_some()
            || target.package.is_some()
            || action != Action::Start
            || !clock.unit.ends_with(".timer")
            || !target.unit.ends_with(".service")
        {
            return Err(Error::TimerTarget);
        }
        check_service_action(&clock.unit, false, Action::Start)?;
        if super::requires_remote_review(&clock.unit, false)
            || super::requires_firewall_review(&clock.unit, false)
            || super::container::managed(&clock.unit, false)
            || view
                .names
                .iter()
                .any(|name| super::container::managed(name, false))
            || view
                .names
                .iter()
                .any(|name| super::requires_firewall_review(name, false))
            || view
                .names
                .iter()
                .any(|name| super::requires_remote_review(name, false))
        {
            return Err(Error::Protected);
        }
        if view.pending
            || view.unsafe_start
            || !view.names.contains(&clock.unit)
            || !is_token(&view.digest)
            || !is_token(&view.properties)
            || view.trigger_service.as_deref() != Some(&target.unit)
        {
            return Err(Error::TimerTarget);
        }
    }
    let raw =
        serde_json::to_string(&(target, action, before, timer)).map_err(|_| Error::Incomplete)?;
    Ok(proof::content(VERSION, Some(&raw)))
}

impl Request {
    pub fn new(
        actor: u32,
        target: &Target,
        action: Action,
        before: &Snapshot,
        timer: Option<(&Target, &Snapshot)>,
    ) -> Result<Self, Error> {
        if super::requires_firewall_review(&target.unit, target.user)
            || super::container::managed(&target.unit, target.user)
        {
            return Err(Error::Protected);
        }
        Self::issue(actor, target, action, before, timer)
    }
    /// A distinct method is bound into the wire request. A package plan
    /// and a timer never have authority to enable a firewall service.
    pub fn new_firewall(
        actor: u32,
        target: &Target,
        action: Action,
        before: &Snapshot,
        revision: &str,
    ) -> Result<Self, Error> {
        if !super::firewall_target(target, action) || !is_token(revision) {
            return Err(Error::Protected);
        }
        let mut request = Self::issue(actor, target, action, before, None)?;
        // Starting a service also loads its policy. Seal the rule snapshot
        // next to the unit snapshot without extending the generic grammar.
        request.seal = proof::content(&request.seal, Some(revision));
        request.policy_revision = Some(revision.to_owned());
        Ok(request)
    }
    pub fn new_container(
        actor: u32,
        target: &Target,
        action: Action,
        before: &Snapshot,
        revision: &str,
    ) -> Result<Self, Error> {
        use super::container::Kind;
        if !Kind::from_target(target).is_some_and(|kind| kind.permitted(action))
            || !is_token(revision)
        {
            return Err(Error::Protected);
        }
        let mut request = Self::issue(actor, target, action, before, None)?;
        request.seal = proof::content(&request.seal, Some(revision));
        request.policy_revision = Some(revision.to_owned());
        Ok(request)
    }
    fn issue(
        actor: u32,
        target: &Target,
        action: Action,
        before: &Snapshot,
        timer: Option<(&Target, &Snapshot)>,
    ) -> Result<Self, Error> {
        if actor == 0 || actor == u32::MAX {
            return Err(Error::Denied);
        }
        let seal = reviewed(target, action, before, timer)?;
        Ok(Self {
            actor,
            target: target.clone(),
            timer: timer.map(|(source, _)| source.clone()),
            action,
            seal,
            policy_revision: None,
            issued: Self::tick(),
            nonce: proof::new_nonce().map_err(|_| Error::Unavailable)?,
        })
    }
    pub fn actor(&self) -> u32 {
        self.actor
    }
    pub fn firewall_revision(&self) -> Option<&str> {
        if !super::firewall_target(&self.target, self.action) {
            return None;
        }
        self.policy_revision()
    }
    pub fn container_revision(&self) -> Option<&str> {
        super::container::Kind::from_target(&self.target)?;
        self.policy_revision()
    }
    fn policy_revision(&self) -> Option<&str> {
        self.policy_revision.as_deref()
    }
    pub fn target(&self) -> &Target {
        &self.target
    }
    pub fn timer(&self) -> Option<&Target> {
        self.timer.as_ref()
    }
    pub fn action(&self) -> Action {
        self.action
    }
    pub fn tick() -> i64 {
        rustix::time::clock_gettime(rustix::time::ClockId::Boottime).tv_sec
    }
    /// Covers the authorization delay, subsequent gate and final system
    /// reads, leaving 35 seconds for the bounded job and receipt transfer.
    pub fn timely(&self, now: i64) -> bool {
        self.issued >= 0
            && now
                .checked_sub(self.issued)
                .is_some_and(|age| (0..MAX_AGE).contains(&age))
    }
    pub fn verify(&self, snapshot: &Snapshot, timer: Option<&Snapshot>) -> Result<(), Error> {
        if self.timer.is_some() != timer.is_some() {
            return Err(Error::Changed);
        }
        let actual = reviewed(
            &self.target,
            self.action,
            snapshot,
            self.timer.as_ref().zip(timer),
        )?;
        let actual = match self.policy_revision() {
            Some(version) => proof::content(&actual, Some(version)),
            None => actual,
        };
        if actual == self.seal {
            Ok(())
        } else {
            Err(Error::Changed)
        }
    }
    pub fn receipt(&self) -> String {
        proof::content(
            &self.seal,
            Some(&format!("{}.{}.{}", self.issued, self.actor, self.nonce)),
        )
    }
    pub fn arguments(&self) -> [String; 6] {
        let (scope, other) = if let Some(timer) = self.timer() {
            ("timer", timer.unit.as_str())
        } else if let Some(name) = self.target.package.as_deref() {
            (
                if super::firewall_target(&self.target, self.action) {
                    "firewall"
                } else if super::container::Kind::from_target(&self.target).is_some() {
                    "container"
                } else {
                    "package"
                },
                name,
            )
        } else {
            ("single", "none")
        };
        [
            VERSION.to_owned(),
            format!("{scope}.{}", self.action.as_cli_verb()),
            self.target.unit.clone(),
            match self.policy_revision() {
                Some(revision) => format!("{other}:{revision}"),
                None => other.to_owned(),
            },
            self.seal.clone(),
            format!("{}.{}.{}", self.issued, self.actor, self.nonce),
        ]
    }
    pub fn parse(args: &[String]) -> Option<Self> {
        let [version, method, unit, source, seal, stamp] = args else {
            return None;
        };
        if version != VERSION || !is_token(seal) || args.iter().any(|a| a.len() > 128) {
            return None;
        }
        let (issued, rest) = stamp.split_once('.')?;
        let (actor, nonce) = rest.split_once('.')?;
        let actor = actor
            .parse::<u32>()
            .ok()
            .filter(|v| *v != 0 && *v != u32::MAX && v.to_string() == actor)?;
        let issued = issued
            .parse::<i64>()
            .ok()
            .filter(|t| *t >= 0 && t.to_string() == issued)?;
        if !is_token(nonce) {
            return None;
        }
        let (scope, op) = method.split_once('.')?;
        let action = match op {
            "start" => Action::Start,
            "stop" => Action::Stop,
            "restart" => Action::Restart,
            "enable" => Action::Enable,
            "disable" => Action::Disable,
            _ => return None,
        };
        check_service_action(unit, false, action).ok()?;
        let mut target = Target {
            unit: unit.clone(),
            user: false,
            package: None,
        };
        let mut policy_revision = None;
        let timer = match scope {
            "single" if source == "none" => None,
            "firewall" | "container" => {
                let (name, version) = source.split_once(':')?;
                if !package(name) || !is_token(version) {
                    return None;
                }
                target.package = Some(name.to_owned());
                policy_revision = Some(version.to_owned());
                None
            }
            "package" if package(source) => {
                target.package = Some(source.clone());
                None
            }
            "timer"
                if action == Action::Start
                    && source.ends_with(".timer")
                    && unit.ends_with(".service") =>
            {
                check_service_action(source, false, Action::Start).ok()?;
                Some(Target {
                    unit: source.clone(),
                    user: false,
                    package: None,
                })
            }
            _ => return None,
        };
        if (scope == "container") != super::container::managed(unit, false)
            || (scope == "container"
                && !super::container::Kind::from_target(&target)
                    .is_some_and(|kind| kind.permitted(action)))
            || (scope == "firewall") != super::requires_firewall_review(unit, false)
            || (scope == "firewall" && !super::firewall_target(&target, action))
            || timer.as_ref().is_some_and(|s| {
                super::requires_firewall_review(&s.unit, false)
                    || super::container::managed(&s.unit, false)
            })
        {
            return None;
        }
        Some(Self {
            actor,
            target,
            timer,
            action,
            seal: seal.clone(),
            policy_revision,
            issued,
            nonce: nonce.to_owned(),
        })
    }
}
