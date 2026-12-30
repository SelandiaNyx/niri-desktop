//! Per-subvolume Snapper policy. Only existing, reversible native fields are
//! writable. The service retains ownership of its files, permissions, unknown
//! keys and shared timers. This module never invokes cleanup or deletes data.
//! Every publication and undo uses one authenticated set-config and readback.

mod read;
mod timers;
mod transaction;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::time::Instant;

use niridesk_config::proof;
use serde::{Deserialize, Serialize};

use super::SnapperConfig;
pub use timers::{Cadence, Timers, inspect as inspect_timers};
pub use transaction::{apply, load};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Issue {
    Missing,
    Unavailable,
    Unsupported,
    Invalid(Field),
    Unchanged,
    Changed,
    Backup,
    Cancelled,
    Denied,
    Unconfirmed,
    Receipt,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Switch,
    Count,
    Seconds,
}

/// No arbitrary strings become keys. Missing or noncanonical values remain
/// untouched, since set-config has no inverse for an originally absent key.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum Field {
    Automatic,
    PruneTimeline,
    Hourly,
    Daily,
    Weekly,
    Monthly,
    Quarterly,
    Yearly,
    TimelineAge,
    PruneNumber,
    Regular,
    Important,
    NumberAge,
    PruneEmpty,
    EmptyAge,
}

impl Field {
    pub const ALL: [Field; 15] = [
        Self::Automatic,
        Self::PruneTimeline,
        Self::Hourly,
        Self::Daily,
        Self::Weekly,
        Self::Monthly,
        Self::Quarterly,
        Self::Yearly,
        Self::TimelineAge,
        Self::PruneNumber,
        Self::Regular,
        Self::Important,
        Self::NumberAge,
        Self::PruneEmpty,
        Self::EmptyAge,
    ];

    fn key(self) -> &'static str {
        use Field::*;
        match self {
            Automatic => "TIMELINE_CREATE",
            PruneTimeline => "TIMELINE_CLEANUP",
            Hourly => "TIMELINE_LIMIT_HOURLY",
            Daily => "TIMELINE_LIMIT_DAILY",
            Weekly => "TIMELINE_LIMIT_WEEKLY",
            Monthly => "TIMELINE_LIMIT_MONTHLY",
            Quarterly => "TIMELINE_LIMIT_QUARTERLY",
            Yearly => "TIMELINE_LIMIT_YEARLY",
            TimelineAge => "TIMELINE_MIN_AGE",
            PruneNumber => "NUMBER_CLEANUP",
            Regular => "NUMBER_LIMIT",
            Important => "NUMBER_LIMIT_IMPORTANT",
            NumberAge => "NUMBER_MIN_AGE",
            PruneEmpty => "EMPTY_PRE_POST_CLEANUP",
            EmptyAge => "EMPTY_PRE_POST_MIN_AGE",
        }
    }

    pub fn kind(self) -> Kind {
        use Field::*;
        match self {
            Automatic | PruneTimeline | PruneNumber | PruneEmpty => Kind::Switch,
            TimelineAge | NumberAge | EmptyAge => Kind::Seconds,
            _ => Kind::Count,
        }
    }

    pub fn accepts(self, text: &str) -> bool {
        // A conservative signed int bound also prevents overflows on older
        // clients. Don't reinterpret units, leading signs or unknown syntax.
        fn number(text: &str) -> Option<u32> {
            let n = text.parse::<u32>().ok()?;
            (n <= i32::MAX as u32 && n.to_string() == text).then_some(n)
        }
        match self.kind() {
            Kind::Switch => matches!(text, "yes" | "no"),
            Kind::Seconds => number(text).is_some(),
            Kind::Count => match text.split_once('-') {
                Some((lo, hi)) => matches!((number(lo),number(hi)),(Some(a),Some(b)) if a <= b),
                None => number(text).is_some(),
            },
        }
    }
}

type Values = BTreeMap<Field, String>;

#[derive(Clone, Eq, PartialEq)]
struct State {
    config: SnapperConfig,
    values: Values,
    // Bind excluded keys as well, without storing ACLs or private extensions.
    rest: String,
}

impl State {
    fn scope(&self) -> String {
        proof::content(
            &format!("snapper-policy/{}", self.config.name()),
            Some(self.config.subvolume()),
        )
    }

    fn version(&self) -> Result<String, Issue> {
        let data = serde_json::to_vec(&(&self.rest, &self.values)).map_err(|_| Issue::Backup)?;
        Ok(proof::content_bytes(&self.scope(), Some(&data)))
    }
}

struct Undo {
    nonce: String,
    original: Values,
}

pub struct Document {
    state: State,
    timers: Timers,
    undo: Option<Undo>,
    backup_ok: bool,
}

impl Document {
    pub fn get(&self, field: Field) -> Option<&str> {
        self.state.values.get(&field).map(String::as_str)
    }

    pub fn config(&self) -> &SnapperConfig {
        &self.state.config
    }

    pub fn timers(&self) -> &Timers {
        &self.timers
    }

    pub fn backup_available(&self) -> bool {
        self.backup_ok
    }

    pub fn can_undo(&self) -> bool {
        self.undo.is_some() && self.backup_ok
    }

    pub fn review(&self, draft: impl IntoIterator<Item = (Field, String)>) -> Result<Plan, Issue> {
        self.plan(draft, None)
    }

    pub fn review_undo(&self) -> Result<Plan, Issue> {
        let inverse = self.undo.as_ref().ok_or(Issue::Changed)?;
        self.plan(inverse.original.clone(), Some(inverse.nonce.clone()))
    }

    fn plan(
        &self,
        draft: impl IntoIterator<Item = (Field, String)>,
        undo: Option<String>,
    ) -> Result<Plan, Issue> {
        if !self.backup_ok {
            return Err(Issue::Backup);
        }
        let mut after = self.state.clone();
        let mut seen = std::collections::BTreeSet::new();
        for (field, value) in draft {
            if !seen.insert(field) || !after.values.contains_key(&field) || !field.accepts(&value) {
                return Err(Issue::Invalid(field));
            }
            after.values.insert(field, value);
        }
        if self.state == after {
            return Err(Issue::Unchanged);
        }
        Ok(Plan {
            before: self.state.clone(),
            after,
            undo,
            reviewed: Instant::now(),
        })
    }
}

/// Single use. The UI renders exactly these differences and must confirm
/// them separately before calling apply, even for an inverse operation.
pub struct Plan {
    before: State,
    after: State,
    undo: Option<String>,
    reviewed: Instant,
}

impl Plan {
    pub fn config(&self) -> &SnapperConfig {
        &self.before.config
    }

    pub fn is_undo(&self) -> bool {
        self.undo.is_some()
    }

    pub fn changes(&self) -> impl Iterator<Item = (Field, &str, &str)> {
        self.before.values.iter().filter_map(|(&field, was)| {
            let next = self.after.values.get(&field)?;
            (was != next).then_some((field, was.as_str(), next.as_str()))
        })
    }

    fn originals(&self) -> Values {
        self.changes()
            .map(|(f, was, _)| (f, was.to_owned()))
            .collect()
    }
}
