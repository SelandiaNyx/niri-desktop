//! NiriDesk preference review. Reuse the existing serialized editor and
//! only consume its latest undo when the raw delta belongs to this object.

use super::{Draft, Key, Mode, Plan, Problem, Target, Task, Value};
use crate::runtime::AppearanceAsset;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AppearanceConfigFile as Config, AppearanceDocument, split_gtk_font_name};
use std::sync::Arc;

fn fields(key: Key) -> Result<&'static [&'static str], Problem> {
    Ok(match key {
        Key::Font => &["font", "font_size"],
        Key::Mono => &["mono_font", "mono_size"],
        Key::Icons => &["icon_theme"],
        Key::TextScale => &["font_scale"],
        Key::Reduced => &["reduced_motion"],
        _ => return Err(Problem::Unavailable),
    })
}

fn describe(key: Key, config: &Config, loc: UiLocale) -> String {
    match key {
        Key::Font => format!("{} {}", config.font, config.font_size),
        Key::Mono => format!("{} {}", config.mono_font, config.mono_size),
        Key::Icons => config
            .icon_theme
            .clone()
            .unwrap_or_else(|| tr(loc, "随主题", "From theme").to_owned()),
        Key::TextScale => format!("{}%", config.font_scale * 100.0),
        Key::Reduced => super::copy::flag(config.reduced_motion, loc).to_owned(),
        _ => String::new(),
    }
}

fn asset(draft: &Draft) -> Result<AppearanceAsset, Problem> {
    let asset = match (draft.key, draft.value.as_ref()) {
        (Key::Font | Key::Mono, Some(Value::Name(name))) => {
            let (family, size) = split_gtk_font_name(name);
            let size = size.ok_or(Problem::Unavailable)?;
            if format!("{family} {size}") != *name {
                return Err(Problem::Unavailable);
            }
            if draft.key == Key::Font {
                AppearanceAsset::Interface(family, size)
            } else {
                AppearanceAsset::Monospace(family, size)
            }
        }
        (Key::Icons, Some(Value::Name(id))) => AppearanceAsset::Icons(id.clone()),
        (Key::TextScale, Some(Value::Scale(value))) => {
            let percent = f64::from_bits(*value) * 100.0;
            if !percent.is_finite() || (percent - percent.round()).abs() > 1e-6 {
                return Err(Problem::Unavailable);
            }
            AppearanceAsset::TextScale(percent.round() as u16)
        }
        (Key::Reduced, Some(Value::Name(name)))
            if matches!(name.as_str(), "reduce" | "no-preference") =>
        {
            AppearanceAsset::ReducedMotion(name == "reduce")
        }
        _ => return Err(Problem::Unavailable),
    };
    asset
        .approved()
        .then_some(asset)
        .ok_or(Problem::Unavailable)
}

pub(super) fn inspect(
    doc: Arc<AppearanceDocument>,
    draft: Draft,
    mode: Mode,
    loc: UiLocale,
) -> Result<Plan, Problem> {
    let keys = fields(draft.key)?;
    doc.check_current().map_err(|_| Problem::Stale)?;
    let before = describe(draft.key, doc.values(), loc);
    let (after, change) = match mode {
        Mode::Save => {
            let change = asset(&draft)?;
            let mut updated = doc.values().clone();
            change.project(&mut updated);
            if &updated == doc.values() {
                return Err(Problem::Same);
            }
            (describe(draft.key, &updated, loc), Some(change))
        }
        Mode::Undo => {
            let next = doc.undo_fields(keys).ok_or(Problem::NoHistory)?;
            (describe(draft.key, next, loc), None)
        }
        Mode::Reset => return Err(Problem::Unavailable),
    };
    let mut plan = Plan::new(Target::Local, draft.key, mode, loc);
    plan.values(&before, &after, loc);
    plan.task = Some(Task::Local { doc, change });
    Ok(plan)
}
