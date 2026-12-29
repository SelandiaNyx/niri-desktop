//! Small allowlists for NiriDesk's vm.* sysctl and THP tmpfiles fragments.
//! These files may affect boot. Arbitrary tmpfiles operations, shell syntax,
//! continuations, duplicate keys and path substitutions are rejected.

mod field;
mod fragment;
pub mod kernel;
pub mod live;
pub use field::{Edit, Field, Group};
pub use fragment::Fragment;

pub fn validate_vm(text: &str) -> Result<(), String> {
    Fragment::parse(Group::VirtualMemory, text).map(|_| ())
}

pub fn validate_thp(text: &str) -> Result<(), String> {
    Fragment::parse(Group::HugePages, text).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    const ENABLED: &str = "/sys/kernel/mm/transparent_hugepage/enabled";
    const DEFRAG: &str = "/sys/kernel/mm/transparent_hugepage/defrag";
    #[test]
    fn only_checked_assignments() {
        validate_vm(
            "# 中文\r\nvm.swappiness=0\r\nvm.max_map_count = 1048576\nvm.vfs_cache_pressure = 80",
        )
        .unwrap();
        for body in [
            "vm.swappiness=201",
            "vm.swappiness=09",
            "vm.max_map_count=10",
            "vm.vfs_cache_pressure=9",
            "kernel.core_pattern=|/bin/id",
            "vm.swappiness=3\nvm.swappiness=2",
            "vm.swappiness=2\\\n3",
            "vm.swappiness=2\rfoo",
            "vm.swappiness=1;",
            "-vm.swappiness=1",
        ] {
            assert!(validate_vm(body).is_err());
        }
    }
    #[test]
    fn writes_to_two_kernel_nodes_only() {
        let good = format!("w- {ENABLED} - - - - madvise\nw- {DEFRAG} - - - - defer+madvise\n");
        validate_thp(&good).unwrap();
        for text in [
            good.repeat(2),
            good.replace("w-", "w+"),
            good.replace(ENABLED, "/etc/shadow"),
            good.replace(DEFRAG, "/sys/*"),
            good.replace(" - ", " root "),
            good.replace("madvise", "bad"),
            format!("{good}R /var/cache\n"),
            good.replace("w-", "w-\u{200d}"),
        ] {
            assert!(validate_thp(&text).is_err());
        }
    }
}
