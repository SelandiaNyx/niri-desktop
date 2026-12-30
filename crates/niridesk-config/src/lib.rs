//! Configuration contracts shared by the Studio backend and the one-shot
//! administrator program. The target ID determines the exact file, allowed
//! syntax and reversible edits. No user-supplied paths, commands or policy.
//! The privileged entry point and its private state are separate from this library.

pub mod accounts;
pub mod bluez;
pub mod boot;
// Fixed tools are selected inside each domain. Callers never control argv.
mod bounded_command;
pub mod camera;
pub mod charge;
pub mod coredump;
pub mod cpu;
pub mod cups;
pub mod firewall;
pub mod greeter;
pub mod history;
pub mod hosts;
pub mod kernel_modules;
pub mod login_power;
pub mod memory;
pub mod pacman;
pub mod power_policy;
pub mod privacy;
pub mod profile;
pub mod proof;
pub mod regional;
pub mod scx;
pub mod services;
pub mod snapper_time;
mod sysfs;
mod target;
mod unit_paths;
pub mod usb;
pub mod zram;
// Run-only process controls never enter the editable SystemTarget list.
pub mod container_cpu;
pub use target::{SYSTEM_TARGETS, SystemTarget};
