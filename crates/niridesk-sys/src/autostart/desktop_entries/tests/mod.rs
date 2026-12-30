//! Focused unit tests for `autostart::desktop_entries`, split by domain
//! (`parsing_and_paths` and `toggles_and_security`).

use std::path::PathBuf;

use crate::apps_and_store::DesktopAppEntry;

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
    // Test scanners take &[PathBuf]. Keep the owning stage alongside the path.
    _stage: crate::fs_safe::transaction::PrivateStage,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let stage = crate::fs_safe::transaction::PrivateStage::in_runtime(label).unwrap();
        Self {
            root: stage.path().to_owned(),
            _stage: stage,
        }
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
