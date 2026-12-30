//! Exact target registry for privileged file edits. Paths are constants and
//! callers may supply only their IDs. Dynamic /etc discovery never confers
//! authority. Both sides of an edit must be safe to restore later.

use crate::{bluez, hosts, kernel_modules, login_power, memory, pacman, scx, zram};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SystemTarget {
    Hosts,
    ZramDropin,
    ModulesLoad,
    Blacklist,
    VirtualMemory,
    HugePages,
    Mirrorlist,
    PacmanOptions,
    BluezExperimental,
    LoginPower,
    ScxService,
    ScxLoader,
    ScxLoaderLegacy,
    CameraBlock,
    Locale,
    Console,
    SnapperTimeline,
}

use SystemTarget::*;

pub const SYSTEM_TARGETS: &[SystemTarget] = &[
    Hosts,
    ZramDropin,
    ModulesLoad,
    Blacklist,
    VirtualMemory,
    HugePages,
    Mirrorlist,
    PacmanOptions,
    BluezExperimental,
    LoginPower,
    ScxService,
    ScxLoader,
    ScxLoaderLegacy,
    CameraBlock,
    Locale,
    Console,
    SnapperTimeline,
];

impl SystemTarget {
    pub fn from_id(id: &str) -> Option<Self> {
        SYSTEM_TARGETS.iter().copied().find(|t| t.id() == id)
    }

    pub fn id(self) -> &'static str {
        match self {
            Hosts => "etc.hosts",
            BluezExperimental => "etc.bluez_experimental",
            LoginPower => "etc.login_power",
            ScxService => "etc.scx_service_choice",
            ScxLoader => "etc.scx_loader_choice",
            ScxLoaderLegacy => "etc.scx_loader_legacy_choice",
            Mirrorlist => "etc.live_mirrorlist",
            PacmanOptions => "etc.pacman",
            // etc.zram has historically mixed snapshots of the fragment
            // and the main file. No writer or replay path may accept it.
            ZramDropin => "etc.zram_niridesk",
            ModulesLoad => "etc.modules_load_niridesk",
            Blacklist => "etc.modprobe_blacklist_niridesk",
            VirtualMemory => "etc.sysctl_studio",
            HugePages => "etc.thp_madvise",
            CameraBlock => "etc.camera_uvc_block",
            Locale => "etc.locale_conf",
            Console => "etc.vconsole",
            SnapperTimeline => "etc.snapper_timeline",
        }
    }

    pub fn path(self) -> &'static str {
        match self {
            Hosts => "/etc/hosts",
            BluezExperimental => bluez::PATH,
            LoginPower => login_power::PATH,
            ScxService => "/etc/default/scx",
            ScxLoader => "/etc/scx_loader/config.toml",
            ScxLoaderLegacy => "/etc/scx_loader.toml",
            Mirrorlist => pacman::MIRROR_PATH,
            PacmanOptions => pacman::CONFIG_PATH,
            ZramDropin => zram::DROPIN_PATH,
            ModulesLoad => kernel_modules::MODULES_LOAD_STUDIO_PATH,
            Blacklist => kernel_modules::MODPROBE_BLACKLIST_STUDIO_PATH,
            VirtualMemory => "/etc/sysctl.d/99-niridesk-studio.conf",
            HugePages => "/etc/tmpfiles.d/99-niridesk-thp-madvise.conf",
            CameraBlock => crate::camera::PATH,
            Locale => "/etc/locale.conf",
            Console => "/etc/vconsole.conf",
            SnapperTimeline => crate::snapper_time::PATH,
        }
    }

    /// These two fixed files share the package-domain lock and must
    /// already exist. Both are constrained by their complete delta.
    pub fn is_package(self) -> bool {
        matches!(self, Mirrorlist | PacmanOptions)
    }

    pub fn limit(self) -> usize {
        match self {
            Hosts => hosts::MAX_BYTES,
            BluezExperimental => bluez::LIMIT,
            LoginPower => login_power::LIMIT,
            ScxService | ScxLoader | ScxLoaderLegacy => scx::LIMIT,
            Mirrorlist | PacmanOptions => pacman::MAX_BYTES,
            ZramDropin => zram::MAX_DROPIN_BYTES,
            ModulesLoad | Blacklist => kernel_modules::MAX_DROPIN_BYTES,
            VirtualMemory | HugePages => 64 * 1024,
            CameraBlock => crate::camera::MAX_BYTES,
            Locale | Console => crate::regional::LIMIT,
            SnapperTimeline => crate::snapper_time::LIMIT,
        }
    }

    /// Deletion is only for undo of a proven first creation. Authorization
    /// and the previous file's receipt are checked by the transaction layer.
    pub fn validate(self, before: Option<&str>, after: Option<&str>) -> Result<(), String> {
        if (before.is_none() && after.is_none())
            || [before, after]
                .into_iter()
                .flatten()
                .any(|s| s.len() > self.limit() || s.contains('\0'))
        {
            return Err("invalid configuration size or encoding".into());
        }
        if self.is_package()
            && [before, after]
                .into_iter()
                .flatten()
                .any(pacman::has_private_fields)
        {
            return Err("private package fields".into());
        }
        match self {
            Hosts => hosts::validate_change(before, after),
            BluezExperimental => bluez::validate_change(before, after),
            LoginPower => login_power::validate_change(before, after),
            ScxService | ScxLoader | ScxLoaderLegacy => scx::validate_change(self, before, after),
            Mirrorlist => pacman::validate_change(before, after),
            PacmanOptions => pacman::options::validate_change(before, after),
            ModulesLoad => kernel_modules::validate_load(before, after),
            Blacklist => kernel_modules::validate_blacklist(before, after),
            CameraBlock => crate::camera::validate(before, after),
            Locale | Console => crate::regional::validate_change(self, before, after),
            SnapperTimeline => crate::snapper_time::validate(before, after),
            ZramDropin | VirtualMemory | HugePages => {
                for text in [before, after].into_iter().flatten() {
                    match self {
                        ZramDropin => zram::validate_dropin(text)?,
                        VirtualMemory => memory::validate_vm(text)?,
                        _ => memory::validate_thp(text)?,
                    }
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_scope_and_no_authority_from_legacy_names() {
        for t in SYSTEM_TARGETS {
            assert_eq!(SystemTarget::from_id(t.id()), Some(*t));
            assert!(t.path().starts_with("/etc/") && !t.path().contains(".."));
            assert_eq!(
                SYSTEM_TARGETS
                    .iter()
                    .filter(|v| v.path() == t.path())
                    .count(),
                1
            );
        }
        for id in [
            "etc.zram",
            "etc.scx",
            "etc.scx_loader",
            "etc.logind_power_dropin",
            "etc.hosts/",
            "../hosts",
            "/etc/hosts",
            "etc.pam",
            "etc.fstab",
            "etc.udev.99-demo.rules",
            "etc.makepkg",
            "etc.modprobe.99-niridesk-blacklist.conf",
        ] {
            assert!(SystemTarget::from_id(id).is_none());
        }
        assert!(
            ZramDropin
                .validate(Some("set!a = shell"), Some("[zram0]\nzram-size=500"))
                .is_err()
        );
        assert!(
            ZramDropin
                .validate(None, Some(&" ".repeat(65_537)))
                .is_err()
        );
    }
}
