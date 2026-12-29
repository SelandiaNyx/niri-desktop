//! Optional, coalesced ClassicUI notification after the resource transaction.
//! The desktop owns the vector files only. Never create preferences, start a
//! process, activate a bus name, or reload a different input-method UI.

use std::sync::atomic::{AtomicU8, Ordering};

use super::{Fcitx5Activity, Slot, controller::Watch, runtime::Monitor, validation};
use crate::fcitx5_manager::ini_primitives::{parse_fcitx_bool, unquote_fcitx_value};
use crate::fs_safe;

const IDLE: u8 = 0;
const QUEUED: u8 = 1;
const RUNNING: u8 = 2;
static WORK: AtomicU8 = AtomicU8::new(IDLE);

fn follows(text: &str) -> bool {
    let choice = |key| {
        validation::get(text, "", key)
            .map(unquote_fcitx_value)
            .as_deref()
            == Some("niridesk")
    };
    // With separate light/dark overrides the effective polarity is private
    // to the add-on. Refresh only when both choices follow this resource.
    choice("Theme")
        && match validation::get(text, "", "UseDarkTheme").map(parse_fcitx_bool) {
            None | Some(Some(false)) => true,
            Some(Some(true)) => choice("DarkTheme"),
            Some(None) => false,
        }
}

fn selected(root: &std::path::Path) -> Option<Watch> {
    let watch = Watch::capture(root, [Slot::ClassicUi]).ok()?;
    follows(watch.text(Slot::ClassicUi)?).then_some(watch)
}

fn notify_once() {
    let Ok(root) = fs_safe::resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config") else {
        return;
    };
    let Some(watch) = selected(&root) else {
        return;
    };
    let Fcitx5Activity::Running(pid) = Monitor::session().activity() else {
        return;
    };
    if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        let _confirmed = runtime.block_on(watch.request(pid, &[Slot::ClassicUi]));
        runtime.shutdown_timeout(std::time::Duration::from_millis(250));
    }
}

fn run(queue: &AtomicU8, mut notify: impl FnMut()) {
    loop {
        queue.store(RUNNING, Ordering::Release);
        notify();
        // A resource write arriving during a request must trigger another
        // observation. An idle worker owns neither a timer nor a thread.
        if queue
            .compare_exchange(RUNNING, IDLE, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return;
        }
    }
}

/// Call only after a successful live theme write. Safe from a Tokio worker
/// or a dedicated writer thread. The caller never waits for D-Bus or disk.
pub fn notify_fcitx5_theme_updated() {
    if WORK.swap(QUEUED, Ordering::AcqRel) != IDLE {
        return;
    }
    if std::thread::Builder::new()
        .name("nd-im-theme".into())
        .spawn(|| run(&WORK, notify_once))
        .is_err()
    {
        WORK.store(IDLE, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_during_reload_gets_one_final_observation_and_no_idle_work() {
        let queue = AtomicU8::new(QUEUED);
        let mut samples = 0;
        run(&queue, || {
            samples += 1;
            if samples == 1 {
                assert_eq!(queue.swap(QUEUED, Ordering::AcqRel), RUNNING);
                for _ in 0..24 {
                    assert_eq!(queue.swap(QUEUED, Ordering::AcqRel), QUEUED);
                }
            }
        });
        assert_eq!(samples, 2);
        assert_eq!(queue.load(Ordering::Acquire), IDLE);
    }

    #[test]
    fn only_explicit_unambiguous_classicui_selection_is_reloadable() {
        let temp = crate::system_ops::create_unique_stage_dir("fcitx-classic").unwrap();
        let path = temp.0.join("fcitx5/conf/classicui.conf");
        assert!(selected(&temp.0).is_none());
        assert!(!path.parent().unwrap().exists());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for text in [
            "Theme=other\n",
            "[Theme]\nTheme=niridesk\n",
            "Theme=niridesk\nUseDarkTheme=True\nDarkTheme=other\n",
            "Theme=niridesk\nTheme=custom\n",
            "Theme=niridesk\nUseDarkTheme=broken\n",
        ] {
            std::fs::write(&path, text).unwrap();
            assert!(selected(&temp.0).is_none());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        for text in [
            "Theme=niridesk\n",
            "Theme=\"niridesk\"\nUseDarkTheme=False\nDarkTheme=other\n",
            "Theme=niridesk\nUseDarkTheme=True\nDarkTheme=niridesk\n",
        ] {
            std::fs::write(&path, text).unwrap();
            assert!(selected(&temp.0).is_some());
        }
    }
}
