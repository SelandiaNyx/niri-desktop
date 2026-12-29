//! Read-only catalog conveniences and public document operations.
//! Every write requires the exact document opened for the user's review.
//! Do not add a write API that silently reloads its own baseline.

use super::{
    ConfigCatalogEntry, ConfigDocument, ConfigFilesManager, MAX_CONFIG_FILE_BYTES, SystemOpsError,
    generate_unified_diff,
};

impl ConfigFilesManager {
    pub fn find_entry(&self, spec_id: &str) -> Result<ConfigCatalogEntry, SystemOpsError> {
        self.entry_for(spec_id)
            .ok_or_else(|| SystemOpsError::Validation("unknown configuration".into()))
    }

    pub fn read_config_text(&self, spec_id: &str) -> Result<String, SystemOpsError> {
        Ok(self.open_document(spec_id)?.text().to_owned())
    }

    pub fn preview_diff(&self, spec_id: &str, proposed: &str) -> Result<String, SystemOpsError> {
        if proposed.len() > MAX_CONFIG_FILE_BYTES || proposed.contains('\0') {
            return Err(SystemOpsError::Validation(
                "invalid configuration size or encoding".into(),
            ));
        }
        let file = self.open_document(spec_id)?;
        if file.0.location.target.is_some_and(|t| t.is_package())
            && niridesk_config::pacman::has_private_fields(proposed)
        {
            return Err(super::path_guard::denied());
        }
        let label = file
            .entry()
            .path
            .file_name()
            .and_then(|p| p.to_str())
            .unwrap_or(spec_id);
        Ok(generate_unified_diff(file.text(), proposed, label))
    }

    pub async fn validate_proposed_content(
        &self,
        spec_id: &str,
        proposed: &str,
    ) -> Result<(), SystemOpsError> {
        let file = self.open_document(spec_id)?;
        self.validate(&file, Some(proposed), false).await
    }

    /// Run before a review dialog on a worker. An expensive external syntax
    /// check must not advance the editor to a file it has never displayed.
    pub async fn validate_document(
        &self,
        file: &ConfigDocument,
        proposed: &str,
    ) -> Result<(), SystemOpsError> {
        self.review(file, Some(proposed), false).await
    }

    pub async fn validate_undo_document(
        &self,
        file: &ConfigDocument,
    ) -> Result<(), SystemOpsError> {
        self.review(file, Self::inverse(file)?, true).await
    }

    async fn review(
        &self,
        file: &ConfigDocument,
        desired: Option<&str>,
        undo: bool,
    ) -> Result<(), SystemOpsError> {
        file.check(&self.open_document(&file.entry().id)?)?;
        self.validate(file, desired, undo).await?;
        file.check(&self.open_document(&file.entry().id)?)
    }

    pub async fn save_document(
        &self,
        file: &ConfigDocument,
        proposed: &str,
    ) -> Result<ConfigDocument, SystemOpsError> {
        self.commit(file, Some(proposed), false).await
    }

    pub async fn undo_document(
        &self,
        file: &ConfigDocument,
    ) -> Result<ConfigDocument, SystemOpsError> {
        self.commit(file, Self::inverse(file)?, true).await
    }

    fn inverse(file: &ConfigDocument) -> Result<Option<&str>, SystemOpsError> {
        if file.entry().read_only {
            return Err(super::path_guard::denied());
        }
        file.undo_text()
            .ok_or_else(|| SystemOpsError::Validation("no saved backup for this revision".into()))
    }
}
