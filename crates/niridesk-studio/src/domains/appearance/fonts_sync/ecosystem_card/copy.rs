//! Localized resource labels and recovery instructions. Literal filenames
//! are displayed separately as user content. Never expose an I/O error.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::theme_publication::{App, Issue, Location, Review, Target};

pub(super) fn group(app: App) -> &'static str {
    match app {
        App::Niri => "Niri",
        App::Alacritty => "Alacritty",
        App::Gtk3 | App::Gtk4 => "GTK3/GTK4",
        App::Qt | App::Kde => "Qt6/KDE",
        App::Btop => "btop",
        App::Cava => "cava",
        App::Mpv => "mpv",
        App::Fish => "Fish",
        App::Fcitx5 => "Fcitx5",
        App::Nvim => "Neovim",
        App::Yazi => "Yazi",
    }
}

pub(super) fn label(t: Target, l: UiLocale) -> &'static str {
    match t.relative() {
        "niri/theme/theme.kdl" => tr(l, "窗口边框和圆角", "Window outlines and corners"),
        "niri/theme/alacritty.toml" => tr(l, "终端配色和字体", "Terminal colors and font"),
        "gtk-3.0/settings.ini" => tr(l, "第三版字体和图标", "GTK 3 fonts and icons"),
        "gtk-4.0/settings.ini" => tr(l, "第四版字体和图标", "GTK 4 fonts and icons"),
        "gtk-3.0/gtk.css" => tr(l, "第三版用户样式", "GTK 3 user style"),
        "gtk-4.0/gtk.css" => tr(l, "第四版用户样式", "GTK 4 user style"),
        "themes/NiriDesk-Dark/gtk-3.0/gtk.css" => tr(l, "第三版深色主题", "GTK 3 dark theme"),
        "themes/NiriDesk-Light/gtk-3.0/gtk.css" => tr(l, "第三版浅色主题", "GTK 3 light theme"),
        "themes/NiriDesk-Dark/gtk-4.0/gtk.css" => tr(l, "第四版深色主题", "GTK 4 dark theme"),
        "themes/NiriDesk-Light/gtk-4.0/gtk.css" => tr(l, "第四版浅色主题", "GTK 4 light theme"),
        "qt6ct/colors/niridesk.conf" => tr(l, "应用调色板", "Qt palette"),
        "qt6ct/qt6ct.conf" => tr(l, "启用调色板和字体", "Select Qt palette and fonts"),
        "kdeglobals" => tr(l, "桌面配色和字体", "KDE colors and fonts"),
        "btop/btop.conf" => tr(l, "选择监视器主题", "Select the monitor theme"),
        "mpv/mpv.conf" => tr(l, "播放提示", "Playback messages"),
        "mpv/script-opts/osc.conf" => tr(l, "播放控制条", "Playback controls"),
        "fish/conf.d/niridesk_theme.fish" => tr(l, "命令行配色脚本", "Shell color script"),
        "nvim/lua/niridesk_palette.lua" => tr(l, "编辑器配色模块", "Editor palette module"),
        "fcitx5/themes/niridesk/panel.svg" => tr(l, "候选面板", "Candidate panel"),
        "fcitx5/themes/niridesk/highlight.svg" => tr(l, "候选高亮", "Candidate highlight"),
        "fcitx5/themes/niridesk/menu-highlight.svg" => tr(l, "菜单高亮", "Menu highlight"),
        "fcitx5/themes/niridesk/prev.svg" => tr(l, "上一页图标", "Previous page icon"),
        "fcitx5/themes/niridesk/next.svg" => tr(l, "下一页图标", "Next page icon"),
        "fcitx5/themes/niridesk/arrow.svg" => tr(l, "箭头图标", "Arrow icon"),
        "fcitx5/themes/niridesk/check.svg" => tr(l, "勾选图标", "Check icon"),
        "fcitx5/themes/niridesk/theme.conf" => {
            tr(l, "输入法主题定义", "Input method theme definition")
        }
        _ => tr(l, "应用配色", "App colors"),
    }
}

pub(super) fn path(t: Target) -> String {
    let root = match t.location() {
        Location::Config => "$XDG_CONFIG_HOME",
        Location::Data => "$XDG_DATA_HOME",
    };
    format!("{root}/{}", t.relative())
}

pub(super) fn issue(l: UiLocale, i: Issue) -> &'static str {
    match i {
        Issue::LinkedNiri => tr(
            l,
            "无法核对安装记录、链接或配色文件。当前配色已保护，只读。",
            "The installation record, link or file could not be verified. Current colors are read-only.",
        ),
        Issue::UnsafeFile => tr(
            l,
            "此文件或目录存在链接、权限限制或不支持的内容，已保护原文。",
            "A linked or restricted path or unsupported contents prevent a safe update.",
        ),
        Issue::UnsafeRecord => tr(
            l,
            "无法核实这份同步记录，已停止写入。",
            "The sync record could not be verified. Writes are paused.",
        ),
        Issue::InvalidTheme => tr(
            l,
            "无法核实已保存的外观。请刷新或选择其他外观。",
            "Cannot verify the saved appearance. Refresh or choose another theme.",
        ),
        Issue::MissingAsset => tr(
            l,
            "请先依次保存此应用前面的配色或图像资源，再选择这项设置。",
            "Save the preceding palette or images for this app before choosing this setting.",
        ),
        Issue::Custom => tr(
            l,
            "此文件包含自定义或不明确的内容。为保留原文，当前只读。",
            "This file contains custom or ambiguous settings. It is read-only to protect your changes.",
        ),
        Issue::Changed => tr(
            l,
            "文件或选择已在其他地方更改，未重试。刷新后重新检查。",
            "The file or selection changed elsewhere. Refresh to review it again.",
        ),
        Issue::Busy => tr(
            l,
            "另一项更改尚未完成。请稍后刷新。",
            "Another change is in progress. Refresh shortly.",
        ),
        Issue::Unverified => tr(
            l,
            "无法确认操作结果。请先刷新核对，避免重复操作。",
            "The result is unconfirmed. Refresh and check before trying again.",
        ),
    }
}

pub(super) fn status(r: &Review, l: UiLocale) -> &'static str {
    if let Some(reason) = r.blocked() {
        return issue(l, reason);
    }
    if r.paused() {
        return tr(
            l,
            "文件或关联位置需要重新确认，已暂停自动更新。",
            "Automatic updates paused. Review the file and its location again.",
        );
    }
    if !r.exists() {
        return tr(
            l,
            "尚未创建。确认后只会创建选中的文件。",
            "New file. Only the selected file will be created after confirmation.",
        );
    }
    match (r.follows(), r.changed()) {
        (true, true) => tr(
            l,
            "已开启跟随。当前文件有差异，可查看后更新。",
            "Following is on. Review the differences before updating now.",
        ),
        (true, false) => tr(
            l,
            "已跟随桌面，当前文件匹配。",
            "Following the desktop. The current file matches.",
        ),
        (false, true) => tr(
            l,
            "当前文件有差异。可预览后选择是否跟随。",
            "The file differs. Review the changes and choose whether it should follow.",
        ),
        (false, false) => tr(
            l,
            "文件已匹配。可选择以后跟随桌面。",
            "The file matches. You can enable future updates.",
        ),
    }
}

pub(super) fn warning(t: Target, l: UiLocale) -> &'static str {
    match t.app() {
        App::Niri => tr(
            l,
            "如果当前合成器引用此文件，窗口样式可能立即改变。",
            "If the compositor includes this file, windows may change immediately.",
        ),
        App::Alacritty => tr(
            l,
            "只保存终端主题文件。导入它的终端可能立即更新。",
            "Only the theme file will be saved. Terminals importing it may update immediately.",
        ),
        App::Nvim | App::Fish => tr(
            l,
            "此文件是脚本，应用在启动或导入时可能执行。这里不会启动应用。",
            "This file is a script and may run when the app starts or imports it. No app will be started here.",
        ),
        App::Fcitx5 => tr(
            l,
            "仅保存选中的资源。输入法主题的启用与撤销仍由输入法页面管理。",
            "Only the selected resource will be saved. Use the input method page to select or restore its active theme.",
        ),
        App::Gtk3 | App::Gtk4 if matches!(t.relative(), "gtk-3.0/gtk.css" | "gtk-4.0/gtk.css") => {
            tr(
                l,
                "用户样式会覆盖应用主题。单次应用后将保留这次配色，可撤销。",
                "User styles override app themes. Applying once keeps these colors until you change or undo them.",
            )
        }
        App::Gtk3 | App::Gtk4 => tr(
            l,
            "应用可能需要重新打开。桌面共享设置也可能优先于此文件。",
            "Apps may need reopening. Shared desktop settings may take precedence over this file.",
        ),
        _ => tr(
            l,
            "只保存选中的文件。应用可能需要重新打开或选择相应主题。",
            "Only the selected file will be saved. You may need to reopen the app or select the theme.",
        ),
    }
}
