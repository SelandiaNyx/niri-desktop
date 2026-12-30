//! Zero-subprocess live Network & Block Device I/O telemetry sampler and Per-Process
//! I/O, Open File Descriptors (`FD`), and TCP/UDP Socket inspector for `x86_64` Arch Linux.
//!
//! Decomposed into cohesive submodules:
//! - `types`: shared bounds constants and network/disk telemetry data types.
//! - `net_disk_sampler`: `ResourceIoSampler`, `/proc/net/dev`, `/sys/class/net`, `/proc/diskstats`,
//!   and `/sys/block` whole-disk discovery.
//! - `process_sockets`: per-process I/O, socket protocol/state/table decoders, and FD classifier.
//! - `process_inspect`: bounded (`<= 256`) `/proc/<pid>/io` & `/proc/<pid>/fd` inspector.
//! - `tests`: temp-dir fixture and live self-process unit tests.
//!
//! - **Explicitly does NOT touch**: Never spawns `iotop`, `iftop`, `ss`, `lsof`, `iostat`, `lsblk`,
//!   `sudo`, or `pkexec`, and never mutates `/proc` or `/sys`.

mod net_disk_sampler;
mod process_inspect;
mod process_sockets;
mod types;

#[cfg(test)]
mod tests;

pub use net_disk_sampler::{
    ResourceIoSampler, classify_net_interface_in, compute_resource_io_snapshot,
    discover_physical_whole_disks_in, parse_proc_diskstats, parse_proc_net_dev,
};
pub use process_inspect::{inspect_process_resources, inspect_process_resources_in};
pub(crate) use process_inspect::inspect_resources_at;
pub use process_sockets::{
    FdCategory, OpenFdBreakdown, OpenFdEntry, ProcNetSocketEntry, ProcessFdAccess,
    ProcessIoAccess, ProcessIoCounters, ProcessResourceInspection, SocketProtocol, SocketState,
    categorize_fd_target, decode_proc_net_endpoint, load_proc_net_socket_table_in,
    parse_proc_net_sockets_into, parse_proc_pid_io,
};
pub use types::{
    DiskIoRate, MAX_PROCESS_FD_INSPECT, NetInterfaceIoRate, NetInterfaceKind, PhysicalDiskMeta,
    RawDiskStatCounters, RawNetDevCounters, ResourceIoSnapshot,
};
