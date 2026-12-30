//! Closed destinations and single-use plans shared by two appearance cards.
//! A single transaction has one destination and one operation. A preview
//! captures the exact proposal, never the later contents of a UI control.

use super::{Key, Value, copy, local};
use crate::{
    desktop_settings::{self, Issue, Receipt, State},
    runtime::AppearanceAsset,
};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AppearanceDocument,
    theme_publication::{DesktopField, DesktopFile, FileReview, Issue as FileIssue},
};
use std::sync::Arc;

#[derive(Clone)]
pub(in crate::domains::appearance) struct Draft {
    pub key: Key,
    pub value: Option<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Local,
    File(DesktopFile),
    Session,
}

impl Target {
    pub fn options(key: Key) -> &'static [Self] {
        use DesktopFile::*;
        use Target::*;
        match key {
            Key::Font | Key::Icons => &[Local, File(Gtk4), File(Gtk3), Session],
            Key::Mono | Key::TextScale | Key::Reduced => &[Local, Session],
            Key::Cursor | Key::Size | Key::Animations => {
                &[File(Niri), File(Gtk4), File(Gtk3), Session]
            }
            Key::Contrast => &[Session],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Save,
    Undo,
    Reset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Problem {
    File(FileIssue),
    Session(Issue),
    Stale,
    NoHistory,
    Same,
    Unavailable,
    Unverified,
}

pub(super) enum Task {
    Local {
        doc: Arc<AppearanceDocument>,
        change: Option<AppearanceAsset>,
    },
    File(Box<FileReview>),
    Session {
        prior: State,
        next: Option<Value>,
    },
}

pub(super) struct Plan {
    pub destination: Target,
    pub key: Key,
    pub mode: Mode,
    pub text: String,
    pub task: Option<Task>,
}

impl Plan {
    pub fn new(destination: Target, key: Key, mode: Mode, loc: UiLocale) -> Self {
        Self {
            destination,
            key,
            mode,
            text: copy::scope(destination, key, loc).to_owned(),
            task: None,
        }
    }
    fn append(&mut self, text: &str) {
        self.text.push_str("\n\n");
        self.text.push_str(text);
    }
    pub fn values(&mut self, before: &str, after: &str, loc: UiLocale) {
        self.append(&format!(
            "{}  {before}\n{}  {after}",
            tr(loc, "当前", "Current"),
            tr(loc, "更改后", "After")
        ));
    }
}

fn file_plan(
    manager: &niridesk_sys::ConfigFilesManager,
    file: DesktopFile,
    draft: Draft,
    mode: Mode,
    loc: UiLocale,
) -> Result<Plan, Problem> {
    let field = match draft.key {
        Key::Font => DesktopField::Font,
        Key::Icons => DesktopField::Icons,
        Key::Cursor => DesktopField::Cursor,
        Key::Size => DesktopField::Size,
        Key::Animations => DesktopField::Animations,
        _ => return Err(Problem::Unavailable),
    };
    let review = match mode {
        Mode::Save => {
            let value = match draft.value.ok_or(Problem::Unavailable)? {
                Value::Name(s) => s,
                Value::Size(n) => n.to_string(),
                Value::Flag(on) => u8::from(on).to_string(),
                Value::Scale(_) => return Err(Problem::Unavailable),
            };
            FileReview::prepare(manager, file, field, &value).map_err(Problem::File)?
        }
        Mode::Undo => FileReview::recovery(manager, file, field)
            .map_err(Problem::File)?
            .ok_or(Problem::NoHistory)?,
        Mode::Reset => return Err(Problem::Unavailable),
    };
    let mut plan = Plan::new(Target::File(file), draft.key, mode, loc);
    plan.append(review.relative());
    if let Some(path) = review.linked_path() {
        plan.append(tr(
            loc,
            "这是已核实的部署链接，本次将修改它指向的源文件。",
            "This verified deployment link updates its source file.",
        ));
        plan.append(&path.display().to_string());
    }
    plan.values(
        &copy::file_value(field, file, review.prior(), loc),
        &copy::file_value(field, file, review.result(), loc),
        loc,
    );
    if review.removes_file() {
        plan.append(tr(
            loc,
            "将移除上次创建的文件。",
            "Removes the file created by the last save.",
        ));
    } else if review.creates_file() {
        plan.append(tr(loc, "将新建此文件。", "Creates this file."));
    }
    if review.changed() {
        if review.stops_following() {
            plan.append(tr(loc,"此文件已跟随主题。单独保存会停止跟随，撤销也不会恢复跟随。","This file follows your theme. Saving separately stops updates. Undo will leave updates off."));
        }
        plan.task = Some(Task::File(Box::new(review)));
    } else {
        plan.append(copy::problem(Problem::Same, loc));
    }
    Ok(plan)
}

fn session_plan(
    state: State,
    draft: Draft,
    mode: Mode,
    last: Option<Receipt>,
    loc: UiLocale,
) -> Result<Plan, Problem> {
    let key = draft.key;
    if state.key != key {
        return Err(Problem::Stale);
    }
    let mut plan = Plan::new(Target::Session, key, mode, loc);
    plan.append(&format!("{}\n{}", key.schema(), key.name()));
    let next = match mode {
        Mode::Save => Some(draft.value.ok_or(Problem::Unavailable)?),
        Mode::Undo => last
            .ok_or(Problem::NoHistory)?
            .inverse(&state)
            .map_err(Problem::Session)?,
        Mode::Reset => None,
    };
    let inheritance = |has| {
        if has {
            tr(loc, "手动值", "Explicit")
        } else {
            tr(loc, "继承值", "Inherited")
        }
    };
    let before = copy::value(key, &state.current, loc);
    let after = copy::value(key, next.as_ref().unwrap_or(&state.default), loc);
    let default = copy::value(key, &state.default, loc);
    plan.append(&format!("{}  {default}", tr(loc, "默认值", "Default")));
    plan.values(
        &format!("{before} · {}", inheritance(state.user.is_some())),
        &format!("{after} · {}", inheritance(next.is_some())),
        loc,
    );
    if let Err(e) = state.validate(&next) {
        plan.append(copy::problem(Problem::Session(e), loc));
    } else if state.user == next {
        plan.append(copy::problem(Problem::Same, loc));
    } else {
        plan.task = Some(Task::Session { prior: state, next });
    }
    Ok(plan)
}

pub(super) async fn prepare(
    target: Target,
    draft: Draft,
    mode: Mode,
    doc: Option<Arc<AppearanceDocument>>,
    last: Option<Receipt>,
    loc: UiLocale,
    manager: Arc<niridesk_sys::ConfigFilesManager>,
) -> Result<Plan, Problem> {
    if !Target::options(draft.key).contains(&target) {
        return Err(Problem::Unavailable);
    }
    if target == Target::Session {
        let state = desktop_settings::inspect(draft.key)
            .await
            .map_err(Problem::Session)?;
        return session_plan(state, draft, mode, last, loc);
    }
    let plan = tokio::task::spawn_blocking(move || match target {
        Target::Local => local::inspect(doc.ok_or(Problem::Stale)?, draft, mode, loc),
        Target::File(file) => file_plan(&manager, file, draft, mode, loc),
        Target::Session => Err(Problem::Unavailable),
    })
    .await
    .map_err(|_| Problem::Unverified)??;
    if let Some(Task::File(file)) = &plan.task {
        file.validate().await.map_err(Problem::File)?;
    }
    Ok(plan)
}

#[cfg(test)]
mod tests;
