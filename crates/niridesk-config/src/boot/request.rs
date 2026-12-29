//! One-shot default selection or undo. Only digests and a receipt nonce
//! cross the authorization boundary. No path, ID, mutable staged file,
//! boot arguments or executable can be supplied to the privileged side.

use super::Image;
use crate::proof::{Operation, is_token};

pub const VERSION: &str = "boot-v1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub operation: Operation,
    pub base: String,
    pub desired: String,
    pub nonce: String,
    pub seal: String,
    pub issued: i64,
}
impl Request {
    pub fn parse(args: &[String]) -> Option<Self> {
        let [version, verb, base, desired, nonce, commitment] = args else {
            return None;
        };
        if version != VERSION || ![base, desired, nonce].into_iter().all(|s| is_token(s)) {
            return None;
        }
        let (time, seal) = commitment.split_once('.')?;
        let issued = time
            .parse::<i64>()
            .ok()
            .filter(|v| *v >= 0 && v.to_string() == time)?;
        if !is_token(seal) {
            return None;
        }
        let operation = match verb.as_str() {
            "select" => Operation::Save,
            "undo" => Operation::Undo,
            _ => return None,
        };
        Some(Self {
            operation,
            base: base.clone(),
            desired: desired.clone(),
            nonce: nonce.clone(),
            seal: seal.into(),
            issued,
        })
    }
    pub fn arguments(&self) -> [String; 6] {
        let verb = match self.operation {
            Operation::Save => "select",
            Operation::Undo => "undo",
        };
        [
            VERSION.into(),
            verb.into(),
            self.base.clone(),
            self.desired.clone(),
            self.nonce.clone(),
            format!("{}.{}", self.issued, self.seal),
        ]
    }

    pub fn tick() -> i64 {
        rustix::time::clock_gettime(rustix::time::ClockId::Boottime).tv_sec
    }
    /// The enclosing Polkit request is capped at 90 seconds. Leave a
    /// margin for the bounded tool and readback, including after suspend.
    pub fn timely(&self, now: i64) -> bool {
        self.issued >= 0
            && now
                .checked_sub(self.issued)
                .is_some_and(|age| (0..70).contains(&age))
    }
    /// A save may only name an independently discovered Linux entry.
    /// Only an undo backed by a matching privileged journal may clear a
    /// previously absent variable. None and empty strings never alias.
    pub fn target<'a>(&self, image: &'a Image, original: Option<&str>) -> Option<Option<&'a str>> {
        if self.base != image.version() {
            return None;
        }
        let value = match self.operation {
            Operation::Save => {
                let mut matches = image
                    .entries()
                    .iter()
                    .filter(|item| image.goal(Some(&item.id)) == self.desired);
                let item = matches.next()?;
                if matches.next().is_some() || item.id == image.effective() {
                    return None;
                }
                Some(item.id.as_str())
            }
            Operation::Undo => {
                let entry = image.resolve(original)?;
                original.map(|_| entry.id.as_str())
            }
        };
        (value != image.saved() && image.goal(value) == self.desired).then_some(value)
    }
}
