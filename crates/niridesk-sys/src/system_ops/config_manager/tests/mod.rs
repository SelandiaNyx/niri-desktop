//! Unit tests for `niridesk_sys::system_ops::config_manager`.
//!
//! - **Submodule layout**:
//!   - `catalog_and_io`: Catalog discovery, TOML/INI/JSONC/shell/Lua/size validation, typed policy and revision recording.
//!   - `diff_and_rollback`: Diff preview, backup sequence/pruning, one-click undo, isolated drop-ins, symlink guards, and oversized read limits.

mod catalog_and_io;
mod diff_and_rollback;
mod documents;

use super::{ConfigBackupMeta, ConfigFilesManager, SystemOpsError};

// Synchronous test sequences open and submit a document with no UI delay.
// Production has no ID-only save or blind rollback entry point.
impl ConfigFilesManager {
    async fn fixture_save(
        &self,
        id: &str,
        data: &str,
    ) -> Result<Option<ConfigBackupMeta>, SystemOpsError> {
        let doc = self.open_document(id)?;
        let after = self.save_document(&doc, data).await?;
        assert_eq!(after.text(), data);
        assert_eq!(after.undo_text(), Some(doc.content()));
        Ok(self.list_backups(id).into_iter().next())
    }

    async fn fixture_undo(&self, id: &str) -> Result<(), SystemOpsError> {
        let doc = self.open_document(id)?;
        self.undo_document(&doc).await.map(drop)
    }
}
