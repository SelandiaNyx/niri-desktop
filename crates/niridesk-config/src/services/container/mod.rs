//! Container and virtual-machine manager policy. A socket is a privileged
//! API entry point, never proof that containers are running or stopped.
//! Only four exact vendor units in the system manager accept a reviewed
//! request. User units and related sockets stay visible and independent.

mod inventory;
#[cfg(test)]
mod tests;
mod workload;

use super::{ServiceError, Snapshot, SystemdUnitAction as Action, Target};
pub use inventory::{Activity, Inventory, Phase, SHOW, Startup, list, read};
pub use workload::{Endpoint, Monitor, docker_idle, review};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Docker,
    Podman,
    Waydroid,
    Libvirt,
}

pub const UNITS: &[&str] = &[
    "docker.service",
    "podman.socket",
    "waydroid-container.service",
    "libvirtd.service",
];

const LIBVIRT: &[&str] = &[
    "libvirtd.service",
    "libvirtd.socket",
    "libvirtd-ro.socket",
    "libvirtd-admin.socket",
    "libvirtd-tcp.socket",
    "libvirtd-tls.socket",
    "virtlogd.socket",
    "virtlockd.socket",
    "virtlogd.service",
    "virtlockd.service",
    "xendomains.service",
    "libvirt-guests.service",
];

/// A modular daemon can listen on a socket while its service is inactive.
const DRIVERS: &[&str] = &[
    "virtqemud",
    "virtlxcd",
    "virtxend",
    "virtvboxd",
    "virtbhyved",
    "virtnetworkd",
    "virtnodedevd",
    "virtnwfilterd",
    "virtsecretd",
    "virtstoraged",
    "virtinterfaced",
    "virtproxyd",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Missing,
    Unavailable,
    External,
    Changed,
    Busy,
    Alternative,
    Dependent,
    Socket,
    Workload,
    UnknownWorkload,
    Invalid,
}
pub type Result<T> = std::result::Result<T, Reason>;

impl Kind {
    pub const ALL: [Self; 4] = [Self::Docker, Self::Podman, Self::Waydroid, Self::Libvirt];
    pub const fn unit(self) -> &'static str {
        match self {
            Self::Docker => UNITS[0],
            Self::Podman => UNITS[1],
            Self::Waydroid => UNITS[2],
            Self::Libvirt => UNITS[3],
        }
    }
    pub const fn package(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
            Self::Waydroid => "waydroid",
            Self::Libvirt => "libvirt",
        }
    }
    pub fn from_target(target: &Target) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| {
            !target.user
                && target.unit == kind.unit()
                && target.package.as_deref() == Some(kind.package())
        })
    }
    pub fn target(self) -> Target {
        Target {
            unit: self.unit().into(),
            user: false,
            package: Some(self.package().into()),
        }
    }
    pub fn members(self, user: bool) -> Vec<String> {
        let fixed: &[&str] = match (self, user) {
            (Self::Docker, false) => &["docker.service", "docker.socket", "containerd.service"],
            (Self::Docker, true) => &["docker.service", "docker.socket", "docker-desktop.service"],
            (Self::Podman, _) => &["podman.socket", "podman.service"],
            (Self::Waydroid, false) => &["waydroid-container.service"],
            (Self::Waydroid, true) => &["waydroid-session.service"],
            (Self::Libvirt, true) => &LIBVIRT[..4],
            (Self::Libvirt, false) => LIBVIRT,
        };
        let mut names = fixed.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        if self == Self::Libvirt {
            for stem in DRIVERS {
                for ext in [".service", ".socket", "-ro.socket", "-admin.socket"] {
                    names.push(format!("{stem}{ext}"))
                }
            }
            names.extend([
                "virtproxyd-tls.socket".into(),
                "virtproxyd-tcp.socket".into(),
            ]);
        }
        names
    }
    pub fn permitted(self, op: Action) -> bool {
        // A libvirt client may see a filtered subset of guests. No single
        // driver's empty inventory authorizes stopping the whole daemon.
        // Likewise an empty Waydroid GetSession only means its manager
        // tracks no user. Stopping it can still take down a detached LXC.
        op != Action::Restart
            && !(matches!(self, Self::Libvirt | Self::Waydroid) && op == Action::Stop)
    }
    pub(super) fn dependency(self, unit: &str) -> bool {
        match self {
            Self::Docker => matches!(unit, "docker.socket" | "containerd.service"),
            Self::Podman => unit == "podman.service",
            Self::Libvirt => {
                LIBVIRT[1..4].contains(&unit)
                    || matches!(unit, "virtlogd.socket" | "virtlockd.socket")
            }
            Self::Waydroid => false,
        }
    }
}

fn modular(stem: &str) -> bool {
    let stem = stem
        .strip_suffix("-ro")
        .or_else(|| stem.strip_suffix("-admin"))
        .unwrap_or(stem);
    DRIVERS.contains(&stem) || matches!(stem, "virtproxyd-tls" | "virtproxyd-tcp")
}

pub fn managed(name: &str, user: bool) -> bool {
    let Some((stem, "socket" | "service" | "timer")) = name.rsplit_once('.') else {
        return false;
    };
    let stem = stem.split_once('@').map_or(stem, |(s, _)| s);
    matches!(
        stem,
        "docker"
            | "podman"
            | "waydroid-container"
            | "waydroid-session"
            | "libvirtd"
            | "libvirtd-ro"
            | "libvirtd-admin"
            | "libvirtd-tls"
            | "libvirtd-tcp"
            | "virtlogd"
            | "virtlockd"
    ) || modular(stem)
        || (!user && matches!(stem, "containerd" | "libvirt-guests"))
        || (user && stem == "docker-desktop")
}

/// Only the specific source package can declare its normal activation
/// edges. Arbitrary timers and other socket names never inherit authority.
pub(super) fn indirect(target: &Target, name: &str, trigger: bool) -> bool {
    managed(name, target.user)
        && !Kind::from_target(target).is_some_and(|kind| {
            if trigger {
                kind == Kind::Podman && name == "podman.service"
            } else {
                kind.dependency(name)
            }
        })
}

pub(super) fn check(
    target: &Target,
    op: Action,
    view: &Snapshot,
) -> std::result::Result<(), ServiceError> {
    let protected = |name: &str| managed(name, target.user);
    if view.trigger_service.as_deref().is_some_and(protected) {
        return Err(ServiceError::Protected);
    }
    if !protected(&target.unit) && !view.names.iter().any(|s| protected(s)) {
        return Ok(());
    }
    let kind = Kind::from_target(target).ok_or(ServiceError::Protected)?;
    let status = (&*view.status.active, &*view.status.sub_state);
    let settled = matches!(status, ("inactive", "dead") | ("active", "running"))
        || kind == Kind::Podman && status == ("active", "listening");
    if !kind.permitted(op)
        || !settled
        || view.names.len() != 1
        || !view.names.contains(&target.unit)
        || !view.additions.is_empty()
        || view.oneshot
        || view.trigger_service.is_some()
        || !matches!(&*view.status.enablement, "enabled" | "disabled")
    {
        return Err(ServiceError::Protected);
    }
    Ok(())
}
