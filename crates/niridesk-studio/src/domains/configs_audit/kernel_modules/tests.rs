//! Unit tests for `configs_audit::kernel_modules`.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use super::helpers::{format_thp_confirm_body, thp_mode_label};
use super::user_env_card::format_user_env_count_badge;


    #[test]
    fn user_env_card_copy_passes_strict_single_language_audit() {
        for loc in UiLocale::ALL {
            for count in [0, 3] {
                validate_single_language_copy(loc, &format_user_env_count_badge(count, loc))
                    .unwrap();
            }
            for s in [
                tr(loc, "用户会话环境变量", "Session Environment Variables"),
                tr(
                    loc,
                    "为桌面登录后的所有程序统一设置全局运行参数（如默认编辑器、游戏或软件的 Wayland 兼容开关）；日常保持默认即可，有调优需求时可点击下方预设一键填入。",
                    "Set global login variables inherited by desktop apps (such as default editor or Wayland compatibility flags for games and apps). Leave empty for normal use, or click a preset below when needed.",
                ),
                tr(
                    loc,
                    "变量名无效：仅允许 1 至 64 位大写字母、数字或下划线，且不能以数字开头。",
                    "Invalid key: must match ^[A-Z_][A-Z0-9_]{0,63}$.",
                ),
                tr(
                    loc,
                    "变量值无效：不能为空且禁止包含换行符或控制字符。",
                    "Invalid value: must be non-empty without newlines or control chars.",
                ),
            ] {
                validate_single_language_copy(loc, s).unwrap();
            }
            for mode in ["madvise", "always", "never"] {
                let body = format_thp_confirm_body(mode, loc);
                validate_single_language_copy(loc, &body).unwrap();
                assert!(body.contains(niridesk_sys::THP_TMPFILES_PATH));
                if loc.is_zh() {
                    assert!(body.contains(thp_mode_label(mode, loc)));
                } else {
                    assert!(body.contains(mode));
                }
            }
        }
    }
