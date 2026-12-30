//! Unit Tests for `net_advanced` (NM Profiles, WireGuard netdev status, Proxy Drop-in & `/etc/hosts`).

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

mod hosts_and_proxy;
mod wg_and_nm;

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let p = env::temp_dir().join(format!(
        "niridesk-netadv-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}
