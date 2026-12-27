//! Unit tests for `omniray::query_engine`, split by domain:
//!
//! - `apps_and_ranking`: command palette prefix/fuzzy ranking, power prefixes,
//!   clipboard filtering, relative time formatting, window icon resolution,
//!   CJK/ASCII fair fuzzy scoring, and NaN-safe score sorting.
//! - `modes_and_calc`: Omni-Ray v5/v6 instant calculators (`vercmp`, `exit`,
//!   `oncal`, `ppi`, `mask`, `freq`/`period`, `base`) and mode-isolation guards.

use niridesk_sys::{StateStore, UserDesktopState};

use super::*;

mod apps_and_ranking;
mod modes_and_calc;

fn mk_test_desktop_app(id: &str, name: &str, keyword: &str) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: format!("{id}.desktop"),
        desktop_path: std::path::PathBuf::from(format!("/usr/share/applications/{id}.desktop")),
        name_en: name.to_string(),
        name_zh: None,
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: Some("utilities-terminal-symbolic".to_string()),
        exec_raw: id.to_string(),
        exec_argv: vec![id.to_string()],
        working_dir: None,
        terminal: false,
        categories: vec!["System".to_string()],
        keywords: vec![keyword.to_string()],
        startup_wm_class: None,
        prefers_dgpu: false,
    }
}

fn mk_test_shell_model(apps: Vec<DesktopAppEntry>) -> ShellModel {
    let store = StateStore::open_in_memory().expect("in-memory store");
    let mut model = ShellModel::new(true, store, UserDesktopState::default());
    model.desktop_apps = apps;
    model
}
