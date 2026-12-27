//! Unit tests for `kernel_tunables`, split by domain (`sysctl_and_thp` and `modules_and_env`).

use std::env;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

mod modules_and_env;
mod sysctl_and_thp;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

fn assert_err_contains<T: std::fmt::Debug>(
    res: Result<T, crate::system_ops::SystemOpsError>,
    needle: &str,
) {
    assert!(
        res.is_err(),
        "expected Err containing {needle:?}, got {res:?}"
    );
    if let Err(err) = res {
        let msg = err.to_string();
        assert!(
            msg.contains(needle),
            "expected error {msg:?} to contain {needle:?}"
        );
    }
}

fn unique_tmp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let p = env::temp_dir().join(format!("niridesk-{tag}-{}-{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}
