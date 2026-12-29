//! Private roots only. No network, executable, live package command, or
//! authorization request. The request closure is an in-memory fake transport.

use super::*;
use std::cell::{Cell, RefCell};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;

const CONFIG: &str = "[options]\nArchitecture = auto\n[core-testing]\nInclude = /etc/pacman.d/mirrorlist\n[extra]\nInclude = /etc/pacman.d/mirrorlist\n";
const ONE: &str = "Server = https://one.example/Case/$repo/os/$arch";
const TWO: &str = "Server = https://two.example/$repo/os/$arch";
const HTTP: &str = "Server = http://old.example/$repo/os/$arch";
const PRESET: &str = "Server = https://mirrors.tuna.tsinghua.edu.cn/archlinux/$repo/os/$arch";

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl Fixture {
    fn new(text: &str) -> Self {
        let root = std::env::temp_dir().join(niridesk_config::proof::new_nonce().unwrap());
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("pacman.d")).unwrap();
        let fx = Self(root);
        for (path, body) in [(fx.list(), text), (fx.config(), CONFIG)] {
            fs::write(&path, body).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        fx
    }
    fn list(&self) -> PathBuf {
        self.0.join("pacman.d/mirrorlist")
    }
    fn config(&self) -> PathBuf {
        self.0.join("pacman.conf")
    }
    fn open(&self) -> Result<MirrorWorkspace, MirrorIssue> {
        let mgr = ConfigFilesManager::new(
            self.0.join("niri"),
            self.0.join("cfg"),
            self.0.join("journal"),
        )
        .with_etc_root(&self.0);
        MirrorWorkspace::open_in(mgr)
    }
    fn readiness(&self) -> Result<ArchMirrorlistDocument, MirrorIssue> {
        readiness(
            &self.0,
            crate::fs_safe::effective_uid(),
            rustix::process::getegid().as_raw(),
        )
    }
}

#[test]
fn preview_is_bounded_and_identity_bound() {
    let fx = Fixture::new(&format!("# header\r\n{ONE}\r\n#{TWO}\n{HTTP}\n\n{ONE}"));
    let mut ws = fx.open().unwrap();
    assert_eq!(ws.issue(), None);
    assert_eq!(ws.repositories(), ["core-testing", "extra"]);
    assert_eq!(fx.readiness().unwrap().entries, ws.entries());
    assert!(!ws.swap(1, 2));
    assert!(!ws.swap(0, 3));
    assert!(!ws.toggle(2));
    assert!(ws.toggle(3));
    assert!(!ws.toggle(0));
    assert!(ws.toggle(1));
    assert!(ws.swap(0, 1));
    let preview = ws.review(false).unwrap();
    assert_eq!(
        preview.proposed.as_ref(),
        format!("# header\r\n{TWO}\r\n{ONE}\n{HTTP}\n\n#{ONE}")
    );
    assert!(preview.diff_pages()[0].contains("@@ 2 @@"));
    assert!(!preview.diff_pages()[0].contains("old.example"));
    assert!(!preview.diff_pages()[0].contains("# header"));
    assert!(!ws.can_undo());
    assert!(ws.review(true).is_err());
    let replacement = fx.0.join("same");
    fs::copy(fx.config(), &replacement).unwrap();
    fs::rename(replacement, fx.config()).unwrap();
    assert!(ws.review(false).is_err());
    assert!(!fx.0.join("journal").exists());
}

#[test]
fn no_new_urls_from_presets_or_sort() {
    let text = format!("{ONE}\n#{PRESET}\n{PRESET}\n# region\n{TWO}\n{ONE}");
    let fx = Fixture::new(&text);
    let mut ws = fx.open().unwrap();
    assert!(!ws.prefer(MirrorRegionPreset::Europe));
    assert!(ws.prefer(MirrorRegionPreset::ChinaMainland));
    assert_eq!(ws.entries().len(), 5);
    assert!(ws.entries()[0].url.contains("tuna"));
    assert!(!ws.entries()[2].enabled);
    assert!(!ws.sort_tested());
    assert_eq!(
        ws.review(false).unwrap().proposed.as_ref(),
        format!("{PRESET}\n{ONE}\n#{PRESET}\n# region\n{TWO}\n{ONE}")
    );
    assert_eq!(fs::read_to_string(fx.list()).unwrap(), text);
}

#[test]
fn unverified_consumers_and_unrecoverable_lists_are_preview_only() {
    let fx = Fixture::new(ONE);
    for (config, issue) in [
        ("[options]\nArchitecture = auto", MirrorIssue::NotIncluded),
        (
            "[options]\nInclude = /etc/private",
            MirrorIssue::UnsupportedConfig,
        ),
        (
            "[options]\n[extra]\nInclude = /etc/pacman.d/*.conf",
            MirrorIssue::UnsupportedConfig,
        ),
    ] {
        fs::write(fx.config(), config).unwrap();
        let mut ws = fx.open().unwrap();
        assert_eq!(ws.issue(), Some(issue));
        assert_eq!(ws.entries().len(), 1);
        assert!(!ws.toggle(0));
        assert!(ws.review(false).is_err());
        assert!(matches!(fx.readiness(),Err(e) if e==issue));
    }
    fs::write(fx.config(), CONFIG).unwrap();
    for (text, issue) in [
        (format!("{HTTP}\n#{ONE}"), MirrorIssue::NoActiveHttps),
        (
            format!("Server = https://host.example:8444/$repo/$arch\n{ONE}"),
            MirrorIssue::UnsupportedList,
        ),
        (
            format!("SigLevel = Never\n{ONE}"),
            MirrorIssue::UnsupportedList,
        ),
    ] {
        fs::write(fx.list(), text).unwrap();
        let ws = fx.open().unwrap();
        assert_eq!(ws.issue(), Some(issue));
        assert!(matches!(fx.readiness(),Err(e) if e==issue));
        assert!(ws.entries().iter().all(|r| !r.url.contains("token")));
    }
    fs::write(
        fx.list(),
        format!("Server = https://token@host.example/$repo/$arch\n{ONE}"),
    )
    .unwrap();
    assert!(matches!(fx.open(), Err(MirrorIssue::UnsafeFile)));
    assert!(matches!(fx.readiness(), Err(MirrorIssue::UnsafeFile)));
    fs::remove_file(fx.list()).unwrap();
    assert_eq!(fx.open().unwrap().issue(), Some(MirrorIssue::Missing));
    symlink(fx.config(), fx.list()).unwrap();
    assert!(matches!(fx.open(), Err(MirrorIssue::UnsafeFile)));
    assert!(matches!(fx.readiness(), Err(MirrorIssue::UnsafeFile)));
}

#[tokio::test]
async fn only_committed_visible_active_https_database_headers_are_checked() {
    let text = format!(
        "{ONE}\n{HTTP}\n#{TWO}\n{TWO}\n{}",
        format!("{ONE}\n").repeat(12)
    );
    let fx = Fixture::new(&text);
    let mut ws = fx.open().unwrap();
    assert!(!ws.installed());
    let urls = RefCell::new(Vec::new());
    let calls = Cell::new(0);
    let mock = |url: reqwest::Url| {
        urls.borrow_mut().push(url.to_string());
        calls.set(calls.get() + 1);
        std::future::ready((url.host_str() == Some("two.example")).then_some(()))
    };
    assert!(ws.toggle(2));
    assert!(ws.clone().benchmark_with(0, mock).await.is_err());
    assert!(ws.toggle(2));
    assert!(ws.clone().benchmark_with(usize::MAX, mock).await.is_err());
    assert_eq!(calls.get(), 0);
    let mut measured = ws.clone().benchmark_with(0, mock).await.unwrap();
    assert_eq!(calls.get(), 2);
    assert_eq!(
        urls.borrow()[0],
        "https://one.example/Case/core-testing/os/x86_64/core-testing.db"
    );
    assert_eq!(
        urls.borrow()[1],
        "https://two.example/core-testing/os/x86_64/core-testing.db"
    );
    assert_eq!(
        measured.entries()[1].probe_status,
        MirrorProbeStatus::Untested
    );
    assert_eq!(
        measured.entries()[2].probe_status,
        MirrorProbeStatus::Untested
    );
    assert_eq!(
        measured.entries()[3].probe_status,
        MirrorProbeStatus::Reachable
    );
    assert_eq!(
        measured.entries()[12].probe_status,
        MirrorProbeStatus::Untested
    );
    assert!(!measured.dirty());
    let mut staged = measured.clone();
    assert!(staged.toggle(3));
    assert_eq!(
        staged.entries()[3].probe_status,
        MirrorProbeStatus::Untested
    );
    assert_eq!(staged.entries()[3].rtt_ms, None);
    assert!(!staged.can_swap(5, 6));
    assert!(measured.sort_tested());
    assert_eq!(measured.entries()[0].id, 0);
    assert_eq!(measured.entries()[2].id, 3);
    assert!(!measured.entries()[3].enabled);
    let changed = ws
        .benchmark_with(1, |_| {
            fs::write(fx.config(), CONFIG.replace("core-testing", "different")).unwrap();
            std::future::ready(Some(()))
        })
        .await;
    assert!(changed.is_err());
}
