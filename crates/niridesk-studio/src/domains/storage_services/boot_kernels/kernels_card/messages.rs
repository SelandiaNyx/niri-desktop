//! Localized reasons for leaving an uncertain menu untouched. The UI
//! never exposes command diagnostics, raw load options or EFI variable data.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{BootEvidenceIssue as E, BootIssue, GrubSelection as G};

pub(super) fn issue(loc: UiLocale, problem: BootIssue) -> &'static str {
    use BootIssue::*;
    match problem {
        Grub(G::OneShot) => tr(
            loc,
            "这个菜单已有一次性启动项。下次选择可能不同于长期默认值，现有设置已保留。",
            "This GRUB menu has a one-time selection. It can differ from the saved default. Existing settings are protected.",
        ),
        Grub(G::Saved) => tr(
            loc,
            "显示的是引导菜单中保存的选择。无法保证单独修改它后能完整还原其他引导设置，因此这里只供查看。",
            "This GRUB menu uses a saved selection. Changing it could also affect other boot settings, so this menu is read-only.",
        ),
        Grub(G::Menu) => tr(
            loc,
            "显示的是已生成菜单中的选择。重新生成菜单可能覆盖自定义启动项，因此这里只供查看。",
            "This selection comes from a generated GRUB menu. Regeneration could replace custom entries, so the menu is read-only.",
        ),
        Grub(G::Unknown) => tr(
            loc,
            "找到了引导菜单，但无法唯一确定其选择。可能存在多个菜单、同名条目或自定义逻辑。",
            "A GRUB menu was found, but multiple menus, duplicate names or custom rules prevent identifying one selection.",
        ),
        Evidence(E::NoEfi) => tr(
            loc,
            "无法读取固件提供的启动信息。仅列出可见的启动项或内核。",
            "Firmware boot information is unavailable. Only visible entries or installed kernels are listed.",
        ),
        Evidence(E::UnknownLoader) => tr(
            loc,
            "无法确认本次使用的引导器。磁盘上可能保留着旧菜单，因此这里只供查看。",
            "The active bootloader could not be confirmed. Old menus may remain on disk, so this list is read-only.",
        ),
        Evidence(E::Unsupported) => tr(
            loc,
            "当前引导方式未提供可验证、可撤销的默认项切换。保留现有设置。",
            "This boot setup does not support a verifiable, reversible change. Existing settings are protected.",
        ),
        Evidence(E::Firmware) => tr(
            loc,
            "无法核实固件启动顺序或启动项归属，现有默认项已保留。",
            "The firmware boot order or entry ownership could not be verified. The existing default is protected.",
        ),
        Evidence(E::Override) => tr(
            loc,
            "发现一次性选择或其他优先启动规则。为避免覆盖它们，暂时只供查看。",
            "A one-time selection or another boot override takes precedence. Changes are disabled to preserve it.",
        ),
        Evidence(E::Volume) => tr(
            loc,
            "无法唯一对应正在使用的引导分区和挂载位置。未改动任何分区。",
            "The active boot partition could not be matched to a single mount. No partition was changed.",
        ),
        Evidence(E::Entries) => tr(
            loc,
            "无法核对完整菜单及其启动文件。混合菜单、重名和不可读文件都会禁止更改。",
            "The full menu and its boot files could not be verified. Mixed menus, duplicate IDs or unreadable files prevent changes.",
        ),
        Evidence(E::Default) => tr(
            loc,
            "无法唯一确定原默认项，无法保证能撤销。本次保留原有设置。",
            "The previous default is uncertain, so an undo cannot be guaranteed. Existing settings are protected.",
        ),
        NoHelper => tr(
            loc,
            "找不到可信的授权助手或引导工具。仍可查看启动项。",
            "A trusted administrator helper or boot utility is unavailable. You can still inspect the entries.",
        ),
        NoBackup => tr(
            loc,
            "无法安全保存或核对撤销记录。为保护原有选择，暂时只供查看。",
            "The undo record cannot be stored or verified safely. Changes are disabled to protect the previous selection.",
        ),
        Unavailable | Evidence(E::Unavailable) => tr(
            loc,
            "无法完整读取所需的启动信息或工具不可用。请稍后刷新。",
            "Required boot information or tools are unavailable. Refresh to check again.",
        ),
        Changed | Evidence(E::Changed) => tr(
            loc,
            "本次预览已失效。请核对最新的启动项再决定是否更改。",
            "The preview is out of date. Check the current entries before making a new choice.",
        ),
        Busy => tr(
            loc,
            "另一个启动项操作还未完成。请在它结束后刷新。",
            "Another boot operation is in progress. Refresh when it finishes.",
        ),
        Cancelled => tr(
            loc,
            "已取消管理员授权，未更改默认启动项。",
            "Authorization was cancelled. The default was left unchanged.",
        ),
        Denied => tr(
            loc,
            "管理员授权未通过或助手无法启动，未更改默认启动项。",
            "Authorization failed or the helper could not start. The default was left unchanged.",
        ),
        Unconfirmed => tr(
            loc,
            "无法确认写入结果。启动项可能已更改，请先刷新并核对默认项，切勿直接重试。",
            "The result is uncertain. The default may have changed. Refresh and verify it before trying again.",
        ),
    }
}

pub(super) fn guidance(loc: UiLocale, issue_code: Option<BootIssue>, locked: bool) -> &'static str {
    if let Some(code) = issue_code {
        issue(loc, code)
    } else if locked {
        tr(
            loc,
            "工作室处于只读模式，当前无法更改启动项。",
            "Studio is in read-only mode. Boot entries cannot be changed.",
        )
    } else {
        tr(
            loc,
            "仅更改固件中的默认选择，下次启动生效。重启前，若启动文件和设置保持不变，可在这里撤销上一次操作。",
            "Only the firmware default changes. It takes effect on the next boot. You can undo the last change here before restarting if the boot files and settings stay unchanged.",
        )
    }
}
