//! Camera loading policy only. A card and the raw editor refer to one
//! ConfigDocument, proof and one-step history. No operation unloads a module,
//! changes the running camera, or treats a local customization as our file.

use crate::{ConfigDocument, ConfigFilesManager, SystemOpsError};
use niridesk_config::{SystemTarget, camera, kernel_modules::ModulePolicy};

pub const CAMERA_BLOCK_MODPROBE_PATH: &str = camera::PATH;

pub fn render_camera_block_conf() -> &'static str {
    camera::BLOCK
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraRule {
    Absent,
    Restricted,
    Inactive,
    Custom,
}

impl CameraRule {
    fn classify(text: Option<&str>) -> Self {
        match text {
            None => Self::Absent,
            Some(camera::BLOCK) => Self::Restricted,
            Some(camera::INACTIVE) => Self::Inactive,
            Some(_) => Self::Custom,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraEdit {
    Restrict,
    Lift,
    Undo,
}

/// Scope and revision stay attached to the preview, including when a
/// conflicting editor changes the camera rule during authorization.
#[derive(Clone)]
pub struct CameraPolicy {
    manager: ConfigFilesManager,
    document: ConfigDocument,
    rule: CameraRule,
    can_restrict: bool,
}

impl CameraPolicy {
    pub async fn load() -> Result<Self, SystemOpsError> {
        tokio::task::spawn_blocking(|| Self::open(ConfigFilesManager::from_default_paths()))
            .await
            .map_err(|_| SystemOpsError::CommandFailed("camera-read-failed".into()))?
    }

    fn open(manager: ConfigFilesManager) -> Result<Self, SystemOpsError> {
        let document = manager.open_document(SystemTarget::CameraBlock.id())?;
        let rule = CameraRule::classify(document.exists().then(|| document.text()));
        // Also rechecked in the root helper. A missing peer is fine. An
        // inaccessible or invalid peer cannot be assumed to permit a block.
        let can_restrict = manager
            .open_document(SystemTarget::ModulesLoad.id())
            .is_ok_and(|peer| {
                ModulePolicy::Load
                    .entries(peer.text())
                    .is_ok_and(|list| !list.iter().any(|name| name == "uvcvideo"))
            });
        Ok(Self {
            manager,
            document,
            rule,
            can_restrict,
        })
    }

    pub fn current(&self) -> CameraRule {
        self.rule
    }

    pub fn read_only(&self) -> bool {
        self.document.entry().read_only || self.rule == CameraRule::Custom
    }

    /// A non-empty result authorizes a confirmation prompt, never a write.
    /// Missing, inert and restricted files must stay visibly distinct.
    pub fn preview(&self, edit: CameraEdit) -> Option<CameraRule> {
        if self.read_only() {
            return None;
        }
        let proposed = match edit {
            CameraEdit::Restrict => CameraRule::Restricted,
            CameraEdit::Lift if self.rule == CameraRule::Restricted => CameraRule::Inactive,
            CameraEdit::Lift => return None,
            CameraEdit::Undo => CameraRule::classify(self.document.undo_text()?),
        };
        (proposed != self.rule
            && proposed != CameraRule::Custom
            && (proposed != CameraRule::Restricted || self.can_restrict))
            .then_some(proposed)
    }

    pub async fn apply(&self, edit: CameraEdit) -> Result<(), SystemOpsError> {
        let proposed = self
            .preview(edit)
            .ok_or_else(|| SystemOpsError::Validation("camera-change-unavailable".into()))?;
        let result = if edit == CameraEdit::Undo {
            self.manager.undo_document(&self.document).await?
        } else {
            let text = if edit == CameraEdit::Lift {
                camera::INACTIVE
            } else {
                camera::BLOCK
            };
            self.manager.save_document(&self.document, text).await?
        };
        if CameraRule::classify(result.exists().then(|| result.text())) != proposed {
            return Err(SystemOpsError::CommandFailed(
                "config-readback-failed".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_ops::create_unique_stage_dir;
    use std::fs;

    #[tokio::test]
    async fn camera_policy_and_raw_editor_observe_the_same_document() {
        let root = create_unique_stage_dir("camera-policy").unwrap();
        fs::create_dir_all(root.0.join("etc/modprobe.d")).unwrap();
        let manager = ConfigFilesManager::isolated_audio_manager(&root.0);
        let prior = CameraPolicy::open(manager.clone()).unwrap();
        assert_eq!(prior.current(), CameraRule::Absent);
        assert_eq!(
            prior.preview(CameraEdit::Restrict),
            Some(CameraRule::Restricted)
        );
        assert_eq!(prior.preview(CameraEdit::Lift), None);
        let path = prior.document.entry().path.clone();
        assert!(path.starts_with(root.0.join("etc/modprobe.d")));
        fs::write(&path, camera::BLOCK).unwrap();
        let loaded = CameraPolicy::open(manager.clone()).unwrap();
        assert_eq!(loaded.current(), CameraRule::Restricted);
        assert_eq!(loaded.preview(CameraEdit::Lift), Some(CameraRule::Inactive));
        assert!(prior.apply(CameraEdit::Restrict).await.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), camera::BLOCK);
        for custom in ["", "blacklist uvcvideo\n", "# handwritten\n"] {
            fs::write(&path, custom).unwrap();
            let view = CameraPolicy::open(manager.clone()).unwrap();
            assert_eq!(view.current(), CameraRule::Custom);
            assert!(view.document.entry().read_only);
            for action in [CameraEdit::Restrict, CameraEdit::Lift, CameraEdit::Undo] {
                assert_eq!(view.preview(action), None);
                assert!(view.apply(action).await.is_err());
            }
            assert_eq!(fs::read_to_string(&path).unwrap(), custom);
        }
        fs::write(&path, camera::INACTIVE).unwrap();
        let peer = manager
            .open_document(SystemTarget::ModulesLoad.id())
            .unwrap();
        fs::create_dir_all(peer.entry().path.parent().unwrap()).unwrap();
        fs::write(&peer.entry().path, "uvcvideo\n").unwrap();
        let active = CameraPolicy::open(manager).unwrap();
        assert_eq!(active.current(), CameraRule::Inactive);
        assert_eq!(active.preview(CameraEdit::Restrict), None);
    }
}
