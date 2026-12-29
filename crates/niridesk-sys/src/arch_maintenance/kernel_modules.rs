//! Read-only /proc/modules exploration and the two independent Studio
//! boot policies. The backing documents belong to the configuration
//! manager. Only a checked, diffed review can request a privileged save.
//! This module never invokes modprobe, unloads a driver or rebuilds initramfs.

mod review;
mod runtime;

use crate::system_ops::{
    ConfigDocument, ConfigFilesManager, SPEC_ID_MODPROBE_BLACKLIST, SPEC_ID_MODULES_LOAD,
    SystemOpsError,
};
pub use niridesk_config::kernel_modules::{
    CRITICAL_PROTECTED_MODULES, MODPROBE_BLACKLIST_STUDIO_PATH, MODULES_LOAD_STUDIO_PATH,
    ModulePolicy, is_critical as is_critical_protected_module,
};
use niridesk_config::kernel_modules::{LiveModules, same_module, validate_name};
pub use review::ModuleReview;
pub use runtime::{KernelModuleState, LoadedKernelModule, PROC_MODULES_PATH, parse_proc_modules};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleError {
    RuntimeUnavailable,
    Unreadable,
    Unsupported,
    InvalidName,
    Protected,
    InUse,
    Conflict,
    NoChange,
    Limit,
    NoUndo,
    ReadOnly,
}

pub fn validate_kernel_module_name(name: &str) -> Result<String, SystemOpsError> {
    let clean = name.trim_matches([' ', '\t']);
    validate_name(clean).map_err(SystemOpsError::Validation)?;
    Ok(clean.to_owned())
}

pub fn validate_blacklist_module_name(name: &str) -> Result<String, SystemOpsError> {
    let clean = validate_kernel_module_name(name)?;
    ModulePolicy::Blacklist
        .validate(&clean)
        .map_err(SystemOpsError::PermissionDenied)?;
    Ok(clean)
}

struct Rules {
    document: ConfigDocument,
    names: Vec<String>,
}

impl Rules {
    fn open(manager: &ConfigFilesManager, policy: ModulePolicy) -> Result<Self, ModuleError> {
        let id = match policy {
            ModulePolicy::Load => SPEC_ID_MODULES_LOAD,
            ModulePolicy::Blacklist => SPEC_ID_MODPROBE_BLACKLIST,
        };
        let document = manager
            .open_document(id)
            .map_err(|_| ModuleError::Unreadable)?;
        let names = policy
            .entries(document.text())
            .map_err(|_| ModuleError::Unsupported)?;
        Ok(Self { document, names })
    }
}

/// Keep failures separate. A missing /proc mount must not hide policy
/// documents or prevent removal of a bad boot setting. A failed read of
/// one file must never be interpreted as permission to replace it.
pub struct KernelModulesSnapshot {
    loaded: Result<Vec<LoadedKernelModule>, ModuleError>,
    live: Result<LiveModules, ModuleError>,
    load: Result<Rules, ModuleError>,
    blacklist: Result<Rules, ModuleError>,
}

impl KernelModulesSnapshot {
    fn rules(&self, policy: ModulePolicy) -> Result<&Rules, ModuleError> {
        match policy {
            ModulePolicy::Load => self.load.as_ref(),
            ModulePolicy::Blacklist => self.blacklist.as_ref(),
        }
        .map_err(|&e| e)
    }

    pub fn loaded(&self) -> Result<&[LoadedKernelModule], ModuleError> {
        self.loaded.as_deref().map_err(|&e| e)
    }

    /// A displayable subset is insufficient to certify blacklist additions.
    pub fn can_check_usage(&self) -> bool {
        self.live.is_ok()
    }

    pub fn entries(&self, policy: ModulePolicy) -> Result<&[String], ModuleError> {
        Ok(&self.rules(policy)?.names)
    }

    pub fn contains(&self, policy: ModulePolicy, name: &str) -> Result<bool, ModuleError> {
        Ok(self
            .entries(policy)?
            .iter()
            .any(|entry| same_module(entry, name)))
    }

    pub fn read_only(&self, policy: ModulePolicy) -> bool {
        self.rules(policy)
            .is_ok_and(|rules| rules.document.entry().read_only)
    }

    pub fn can_undo(&self, policy: ModulePolicy) -> bool {
        self.rules(policy)
            .is_ok_and(|rules| rules.document.can_undo())
    }

    /// UI guard shared by list buttons, typed names and undo additions.
    /// Matching is by exact kmod identity, never a display sanitizer.
    pub fn check_edit(
        &self,
        policy: ModulePolicy,
        name: &str,
        add: bool,
    ) -> Result<(), ModuleError> {
        if self.read_only(policy) {
            return Err(ModuleError::ReadOnly);
        }
        validate_name(name).map_err(|_| ModuleError::InvalidName)?;
        if self.contains(policy, name)? == add {
            return Err(ModuleError::NoChange);
        }
        if !add {
            return Ok(());
        }
        policy.validate(name).map_err(|_| ModuleError::Protected)?;
        if self.contains(policy.peer(), name)? {
            return Err(ModuleError::Conflict);
        }
        if policy == ModulePolicy::Blacklist && self.live.as_ref().map_err(|&e| e)?.in_use(name) {
            return Err(ModuleError::InUse);
        }
        Ok(())
    }
}

/// Blocking read, always dispatched by Studio on a worker. Only the
/// manager can distinguish an absent file from a failed/unsafe read.
pub fn probe_kernel_modules() -> KernelModulesSnapshot {
    let manager = ConfigFilesManager::from_default_paths();
    let raw = runtime::read(Path::new(PROC_MODULES_PATH));
    let live = raw
        .as_deref()
        .map_err(|&e| e)
        .and_then(|text| LiveModules::parse(text).map_err(|_| ModuleError::RuntimeUnavailable));
    KernelModulesSnapshot {
        loaded: raw.map(|text| parse_proc_modules(&text)),
        live,
        load: Rules::open(&manager, ModulePolicy::Load),
        blacklist: Rules::open(&manager, ModulePolicy::Blacklist),
    }
}
