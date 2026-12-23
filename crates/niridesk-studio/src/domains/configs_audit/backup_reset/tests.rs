//! Unit tests for `configs_audit::backup_reset`.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::PortableFileCategory;

use super::portable_bundle::{format_bundle_category_badge, format_bundle_preview_summary};
use super::snapshots_card::validate_and_delete_snapshot_dir;


    #[test]
    fn portable_bundle_ui_copy_passes_strict_single_language_audit() {
        for loc in UiLocale::ALL {
            for cat in [
                Some(PortableFileCategory::NiriConfig),
                Some(PortableFileCategory::DesktopConfig),
                Some(PortableFileCategory::NiriDeskState),
                None,
            ] {
                validate_single_language_copy(loc, format_bundle_category_badge(cat, loc))
                    .unwrap();
            }
            for has_kdl in [true, false] {
                let summary = format_bundle_preview_summary(12, 48_120, has_kdl, loc);
                validate_single_language_copy(loc, &summary).unwrap();
            }
            for static_copy in [
                tr(loc, "跨机便携迁移包与恢复", "Portable Machine Migration Bundle"),
                tr(
                    loc,
                    "将可移植的用户级 Niri 模块、环境变量与桌面偏好打包为 tar.gz 迁移包（严格排除显示器、显卡渲染守护、隐私数据库与 /etc 主机配置），支持安全预览与校验后事务导入。",
                    "Export portable user-level Niri, env, and desktop configs into a .tar.gz bundle (strictly excluding display/render guards, secrets, and /etc), with tar-slip-safe preview and KDL-validated import.",
                ),
                tr(loc, "导出 tar.gz 迁移包", "Export .tar.gz Bundle"),
                tr(loc, "选择并预览迁移包", "Choose & Preview Bundle"),
                tr(loc, "确认事务性导入", "Apply Transactional Import"),
            ] {
                validate_single_language_copy(loc, static_copy).unwrap();
            }
        }
    }

    #[test]
    fn snapshot_delete_guard_rejects_traversal_symlinks_and_escapes() {
        let base = std::env::temp_dir().join(format!(
            "niridesk-snap-guard-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        let state_root = base.join("state");
        let snaps_root = state_root.join("recovery-snapshots");
        let valid_snap = snaps_root.join("manual-01");
        let outside_dir = base.join("outside-dir");
        std::fs::create_dir_all(&valid_snap).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();

        // Reject traversal / invalid IDs
        assert!(validate_and_delete_snapshot_dir(&state_root, "../outside-dir", &outside_dir).is_err());
        assert!(validate_and_delete_snapshot_dir(&state_root, "a/b", &valid_snap).is_err());
        assert!(validate_and_delete_snapshot_dir(&state_root, "", &valid_snap).is_err());
        // Reject mismatched directory name
        assert!(validate_and_delete_snapshot_dir(&state_root, "other-id", &valid_snap).is_err());
        // Reject directory outside `recovery-snapshots`
        assert!(validate_and_delete_snapshot_dir(&state_root, "outside-dir", &outside_dir).is_err());

        // Reject symlink pointing outside `recovery-snapshots`
        #[cfg(unix)]
        {
            let link_snap = snaps_root.join("link-01");
            std::os::unix::fs::symlink(&outside_dir, &link_snap).unwrap();
            assert!(validate_and_delete_snapshot_dir(&state_root, "link-01", &link_snap).is_err());
            assert!(outside_dir.is_dir());
            let _ = std::fs::remove_file(&link_snap);
        }

        // Accept legitimate child directory under `<state_root>/recovery-snapshots/<id>`
        assert!(validate_and_delete_snapshot_dir(&state_root, "manual-01", &valid_snap).is_ok());
        assert!(!valid_snap.exists());

        let _ = std::fs::remove_dir_all(&base);
    }
