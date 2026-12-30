//! Font, accessibility and icon choices belong to the same file as the palette. Validate
//! user-selected catalog values before preview. Sharing the editor prevents
//! an older font callback from overwriting newer display or layout choices.

use crate::{domains::DomainCoordinator, runtime::StudioRuntime};
use niridesk_design::tr;
use niridesk_sys::{validate_font_family_name, validate_font_size_pt, validate_theme_id};

#[derive(Clone)]
pub(crate) enum AppearanceAsset {
    Interface(String, u32),
    Monospace(String, u32),
    Icons(String),
    TextScale(u16),
    ReducedMotion(bool),
}

impl AppearanceAsset {
    pub(crate) fn project(&self, values: &mut niridesk_sys::AppearanceConfigFile) {
        match self.clone() {
            AppearanceAsset::Interface(family, size) => {
                values.font = family;
                values.font_size = f64::from(size);
            }
            AppearanceAsset::Monospace(family, size) => {
                values.mono_font = family;
                values.mono_size = f64::from(size);
            }
            AppearanceAsset::Icons(id) => values.icon_theme = Some(id),
            AppearanceAsset::TextScale(percent) => values.font_scale = f32::from(percent) / 100.0,
            AppearanceAsset::ReducedMotion(reduced) => values.reduced_motion = reduced,
        }
    }

    pub(crate) fn approved(&self) -> bool {
        match self {
            Self::Interface(family, size) | Self::Monospace(family, size) => {
                validate_font_family_name(family).is_ok_and(|value| &value == family)
                    && validate_font_size_pt(*size).is_ok()
            }
            Self::TextScale(scale) => (85..=135).contains(scale),
            Self::ReducedMotion(_) => true,
            Self::Icons(id) => validate_theme_id(id).is_ok_and(|value| &value == id),
        }
    }
}

impl StudioRuntime {
    pub(crate) fn select_appearance_asset(
        &self,
        coord: &DomainCoordinator,
        asset: AppearanceAsset,
    ) {
        if self.read_only_mode || self.appearance.projecting.get() {
            return;
        }
        if !asset.approved() {
            coord.toast(tr(
                coord.locale.get(),
                "请重新选择可保存的外观设置。",
                "Select a valid appearance value.",
            ));
            return;
        }
        let preview = {
            let mut theme = self.theme_state.borrow_mut();
            match &asset {
                AppearanceAsset::Interface(family, _) => {
                    theme.set_ui_font_override(Some(family.clone()))
                }
                AppearanceAsset::Monospace(family, size) => {
                    theme.set_mono_font_override(Some(family.clone()), Some(*size as f32))
                }
                AppearanceAsset::TextScale(percent) => {
                    theme.font_scale = f32::from(*percent) / 100.0;
                    theme.recompute();
                }
                AppearanceAsset::ReducedMotion(reduced) => {
                    theme.reduced_motion = *reduced;
                    theme.recompute();
                }
                AppearanceAsset::Icons(id) => {
                    theme.resolved.icon_theme_override = Some(id.clone());
                    theme.recompute();
                }
            }
            theme.clone()
        };
        coord.notify_theme_changed(&preview);
        self.edit_appearance(|values| asset.project(values));
    }
}

#[cfg(test)]
mod tests {
    use super::AppearanceAsset::*;
    #[test]
    fn reject_unusable_font_and_icon_choices_before_preview() {
        assert!(Interface("Noto Sans CJK SC".into(), 11).approved());
        assert!(Monospace("Mono".into(), 12).approved());
        assert!(!Interface("Font\nother".into(), 11).approved());
        assert!(!Monospace("Mono".into(), 0).approved());
        assert!(Icons("Fresh-Blue".into()).approved());
        assert!(!Icons("../escape".into()).approved());
    }
}
