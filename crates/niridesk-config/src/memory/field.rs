//! The five memory controls shared by the raw editor, structured UI and
//! privileged writer. Paths and accepted values come from the field, never
//! from an argument supplied to the helper. One edit has exactly one scope.

use crate::SystemTarget;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    VirtualMemory,
    HugePages,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Swappiness,
    MapCount,
    CachePressure,
    Enabled,
    Defrag,
}

use Field::*;

impl Group {
    pub const ALL: [Self; 2] = [Self::VirtualMemory, Self::HugePages];

    pub fn fields(self) -> &'static [Field] {
        match self {
            Self::VirtualMemory => &[Swappiness, MapCount, CachePressure],
            Self::HugePages => &[Enabled, Defrag],
        }
    }

    pub fn target(self) -> SystemTarget {
        match self {
            Self::VirtualMemory => SystemTarget::VirtualMemory,
            Self::HugePages => SystemTarget::HugePages,
        }
    }

    pub fn scope(self) -> &'static str {
        match self {
            Self::VirtualMemory => "live.vm",
            Self::HugePages => "live.thp",
        }
    }
}

impl Field {
    pub fn group(self) -> Group {
        match self {
            Swappiness | MapCount | CachePressure => Group::VirtualMemory,
            Enabled | Defrag => Group::HugePages,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Swappiness => "vm.swappiness",
            MapCount => "vm.max_map_count",
            CachePressure => "vm.vfs_cache_pressure",
            Enabled | Defrag => self.node(),
        }
    }

    pub fn node(self) -> &'static str {
        match self {
            Swappiness => "/proc/sys/vm/swappiness",
            MapCount => "/proc/sys/vm/max_map_count",
            CachePressure => "/proc/sys/vm/vfs_cache_pressure",
            Enabled => "/sys/kernel/mm/transparent_hugepage/enabled",
            Defrag => "/sys/kernel/mm/transparent_hugepage/defrag",
        }
    }

    pub fn bounds(self) -> Option<(u32, u32)> {
        match self {
            Swappiness => Some((0, 200)),
            MapCount => Some((65_530, 2_147_483_642)),
            CachePressure => Some((10, 200)),
            Enabled | Defrag => None,
        }
    }

    pub fn tokens(self) -> &'static [&'static str] {
        match self {
            Enabled => &["always", "madvise", "never"],
            Defrag => &["always", "defer", "defer+madvise", "madvise", "never"],
            _ => &[],
        }
    }

    pub fn accepts(self, text: &str) -> bool {
        match self.bounds() {
            Some((lo, hi)) => decimal(text).is_some_and(|n| (lo..=hi).contains(&n)),
            None => self.tokens().contains(&text),
        }
    }
}

/// Reject signs, implied octal and whitespace. Kernel parsers and sysctl
/// file loaders must agree on the number displayed in the confirmation.
pub(super) fn decimal(text: &str) -> Option<u32> {
    let n = text.parse::<u32>().ok()?;
    (n.to_string() == text).then_some(n)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    group: Group,
    entries: Vec<(Field, String)>,
}

impl Edit {
    pub fn new<'a>(
        group: Group,
        pairs: impl IntoIterator<Item = (Field, &'a str)>,
    ) -> Result<Self, String> {
        let mut entries = Vec::with_capacity(group.fields().len());
        for (field, value) in pairs {
            if field.group() != group
                || !field.accepts(value)
                || entries.iter().any(|(key, _)| *key == field)
            {
                return Err("invalid or repeated field in memory edit".into());
            }
            entries.push((field, value.to_owned()));
        }
        if entries.is_empty() {
            return Err("missing memory setting".into());
        }
        entries.sort_by_key(|(field, _)| *field);
        Ok(Self { group, entries })
    }

    pub fn group(&self) -> Group {
        self.group
    }
    pub fn changes(&self) -> impl Iterator<Item = (Field, &str)> {
        self.entries.iter().map(|(f, v)| (*f, v.as_str()))
    }
}
