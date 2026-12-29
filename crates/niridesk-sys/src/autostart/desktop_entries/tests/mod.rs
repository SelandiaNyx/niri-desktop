//! Focused unit tests for `autostart::desktop_entries`, split by domain
//! (`parsing_and_paths` and `toggles_and_security`).

use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::apps_and_store::DesktopAppEntry;
use crate::system_ops::current_unix_ms;

mod parsing_and_paths;
mod toggles_and_security;
mod transactions;
mod sources;

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

struct TempDir {
    root: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!(
            "niridesk-desktop-entries-test-{label}-{}-{}-{seq}",
            std::process::id(),
            current_unix_ms()
        ));
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn sample_app(name_en: &str, exec_raw: &str) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: "sample.desktop".into(),
        desktop_path: PathBuf::from("/usr/share/applications/sample.desktop"),
        name_en: name_en.into(),
        name_zh: Some("示例\u{202E}\n应用".into()),
        generic_name: None,
        comment_en: Some("Demo\x07\u{200B} app".into()),
        comment_zh: Some("说明\0\r\n内容".into()),
        icon: Some("sample-icon\u{2066}".into()),
        exec_raw: exec_raw.into(),
        exec_argv: vec!["sample".into()],
        working_dir: Some(PathBuf::from("/opt/sample\u{202E}")),
        terminal: true,
        categories: vec![],
        keywords: vec![],
        startup_wm_class: None,
        prefers_dgpu: false,
    }
}
