//! Focused unit tests for `app_store` filtering and ranking.

use std::collections::HashSet;

use niridesk_ipc::UiLocale;
use niridesk_sys::{CuratedAppCategory, curated_app_store_catalog};

use super::filter_curated_apps;

#[test]
fn filter_curated_apps_respects_category_and_ranks_exact_package_match() {
    let entries = curated_app_store_catalog(&HashSet::new());

    for loc in UiLocale::ALL {
        let only_files = filter_curated_apps(&entries, Some(CuratedAppCategory::FilesOffice), "", loc);
        assert!(!only_files.is_empty());
        assert!(
            only_files
                .iter()
                .all(|e| e.category == CuratedAppCategory::FilesOffice)
        );

        let exact = filter_curated_apps(&entries, None, "  yazi  ", loc);
        assert!(!exact.is_empty());
        assert_eq!(exact[0].package_name, "yazi");

        let none = filter_curated_apps(&entries, None, "zzzz-no-such-app-niridesk", loc);
        assert!(none.is_empty());
    }
}
