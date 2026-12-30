//! The helper accepts a single full system Docker ID and the host init PID.
//! No engine endpoints, user slices, commands, owner IDs or paths on the wire.
//! The PID is a cross-check, never a lookup key without the reviewed revision.

use crate::proof::{self, Operation};

pub const VERSION: &str = "container-cpu-v1";
pub const LIMIT: usize = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Engine {
    SystemDocker,
    UserDocker(u32),
    UserPodman(u32),
}

impl Engine {
    pub(super) fn owner(self) -> u32 {
        match self {
            Self::SystemDocker => 0,
            Self::UserDocker(uid) | Self::UserPodman(uid) => uid,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Key {
    pub(super) engine: Engine,
    pub(super) id: String,
    pub(super) init: i32,
}

impl Key {
    pub fn new(engine: Engine, id: &str, init: u32) -> Option<Self> {
        let init = i32::try_from(init).ok()?;
        if !proof::is_token(id)
            || init <= 1
            || (engine != Engine::SystemDocker && matches!(engine.owner(), 0 | u32::MAX))
        {
            return None;
        }
        Some(Self {
            engine,
            id: id.to_owned(),
            init,
        })
    }

    pub fn engine(&self) -> Engine {
        self.engine
    }

    pub fn scope(&self) -> String {
        let name = match self.engine {
            Engine::SystemDocker => "docker",
            Engine::UserDocker(_) => "user-docker",
            Engine::UserPodman(_) => "podman",
        };
        format!("{name}.{}", self.id)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Request {
    pub key: Key,
    pub operation: Operation,
    pub base: String,
    pub desired: String,
    pub nonce: String,
}

impl Request {
    pub fn arguments(&self) -> [String; 6] {
        let op = match self.operation {
            Operation::Save => "save",
            Operation::Undo => "undo",
        };
        [
            VERSION.into(),
            op.into(),
            format!("{}.{}", self.key.scope(), self.key.init),
            self.base.clone(),
            self.desired.clone(),
            self.nonce.clone(),
        ]
    }

    pub fn parse(args: &[String]) -> Option<Self> {
        let [v, op, selector, base, desired, nonce] = args else {
            return None;
        };
        if v != VERSION
            || base == desired
            || ![base, desired, nonce].iter().all(|s| proof::is_token(s))
        {
            return None;
        }
        let (id, init) = selector.strip_prefix("docker.")?.split_once('.')?;
        let key = Key::new(Engine::SystemDocker, id, super::values::number(init)?)?;
        let operation = match op.as_str() {
            "save" => Operation::Save,
            "undo" => Operation::Undo,
            _ => return None,
        };
        Some(Self {
            key,
            operation,
            base: base.to_owned(),
            desired: desired.to_owned(),
            nonce: nonce.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_user_scopes_abbreviations_aliases_or_raw_paths_cross_polkit() {
        let id = "7".repeat(64);
        let mut request = Request {
            key: Key::new(Engine::SystemDocker, &id, 67).unwrap(),
            operation: Operation::Save,
            base: "a".repeat(64),
            desired: "c".repeat(64),
            nonce: "d".repeat(64),
        };
        let mut parts = request.arguments();
        assert_eq!(Request::parse(&parts), Some(request.clone()));
        for key in [
            "docker.abc.20".into(),
            format!("docker.{id}.1"),
            format!("docker.{id}.02"),
            format!("docker.{id}.3/.."),
            format!("docker.{id}.+7"),
            format!("docker.{id}.2147483648"),
        ] {
            parts[2] = key;
            assert!(Request::parse(&parts).is_none());
        }
        for engine in [Engine::UserPodman(55), Engine::UserDocker(55)] {
            request.key = Key::new(engine, &id, 12).unwrap();
            assert!(Request::parse(&request.arguments()).is_none());
        }
        assert!(Key::new(Engine::UserPodman(0), &id, 55).is_none());
    }
}
