//! Localized copy, weakly held controls and a non-default publication
//! dialog. Images here come from reviewed RGB, never a path or metadata.

use super::Widgets;
use crate::domains::{BadgeKind, set_badge_state};
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::greeter_wallpaper::{Bitmap, Issue, Status};
use std::rc::Rc;

pub(super) type Projection = Rc<dyn Fn(Status)>;

impl Widgets {
    pub(in crate::domains::appearance::identity_account) fn projection(
        &self,
        locked: bool,
        loc: UiLocale,
    ) -> Projection {
        let badge = self.badge.downgrade();
        let note = self.status.downgrade();
        let buttons = [&self.sync, &self.pick, &self.undo, &self.refresh].map(|b| b.downgrade());
        Rc::new(move |status| {
            let [Some(sync), Some(pick), Some(undo), Some(refresh)] =
                buttons.each_ref().map(|b| b.upgrade())
            else {
                return;
            };
            let (Some(badge), Some(note)) = (badge.upgrade(), note.upgrade()) else {
                return;
            };
            let issue = status.file.err().or({
                if !status.helper {
                    Some(Issue::NoHelper)
                } else if !status.greeter {
                    Some(Issue::NoGreeter)
                } else if !status.decoder {
                    Some(Issue::Decoder)
                } else {
                    None
                }
            });
            let stored = status.file == Ok(true);
            let title = if stored {
                tr(loc, "有背景文件", "File present")
            } else if status.file.is_err() {
                tr(loc, "受保护", "Protected")
            } else {
                tr(loc, "尚未发布", "No copy")
            };
            set_badge_state(&badge, BadgeKind::Neutral, title);
            badge.set_tooltip_text(Some(niridesk_sys::GREETER_BG_TARGET_PATH));
            note.remove_css_class("error");
            note.set_text(if locked {tr(loc,"只读预览模式","Read-only preview")}
                else if let Some(issue) = issue {explanation(loc,issue)}
                else if stored {
                    tr(loc,"只可更改和撤销此账户发布且未被改动的图片。文件存在不代表正在使用。",
                        "Only unchanged images published by this account can be edited or undone. The file may not be in use.")
                } else {tr(loc,"支持静态图片或预览图。发布和撤销都需要管理员授权。",
                    "Choose a still image or preview. Publishing and undo both require authorization.")});
            refresh.set_sensitive(true);
            sync.set_sensitive(!locked && issue.is_none());
            pick.set_sensitive(!locked && issue.is_none());
            undo.set_visible(stored);
            undo.set_sensitive(stored && status.helper && !locked);
        })
    }
}

pub(super) fn explanation(loc: UiLocale, issue: Issue) -> &'static str {
    match issue {
        Issue::Source => tr(
            loc,
            "未找到可安全读取的本地静态图片或预览图。请选择不超过 32 兆的普通文件。",
            "No safe local image or still preview was found. Choose a regular file up to 32 MiB.",
        ),
        Issue::Unsupported => tr(
            loc,
            "图片损坏、过大、包含动画或格式不可用。请从可选文件中挑选静态图片。",
            "The image is damaged, too large, animated or unsupported. Choose a still PNG, JPEG or WebP.",
        ),
        Issue::Decoder => tr(
            loc,
            "安全图片预览不可用。请检查系统的图片格式支持和隔离环境。",
            "Secure image preview is unavailable. Check image format and sandbox support.",
        ),
        Issue::NoGreeter => tr(
            loc,
            "未核实已安装的登录器，暂不能发布新图片。",
            "No verified NiriDesk greeter was found. Publishing is unavailable.",
        ),
        Issue::NoHelper => tr(
            loc,
            "未找到可信的授权工具，无法修改公开背景。",
            "The authorization helper is unavailable. The public background cannot be changed.",
        ),
        Issue::Unmanaged => tr(
            loc,
            "现有图片的来源、权限或发布记录无法核实，已保留原样。",
            "The existing image, permissions or publication record could not be verified. Nothing was replaced.",
        ),
        Issue::OtherImage => tr(
            loc,
            "登录器已有其他本地背景，保留现有选择。",
            "Another local greeter image is configured. Its priority is preserved.",
        ),
        Issue::History => tr(
            loc,
            "无法核实此账户的私有备份，已停止操作。",
            "The private backup for this account could not be verified. The change was stopped.",
        ),
        Issue::NoUndo => tr(
            loc,
            "此账户没有可撤销的发布记录。",
            "There is no publication to undo for this account.",
        ),
        Issue::Unchanged => tr(
            loc,
            "公开副本与所选图片相同。",
            "The public copy already matches this image.",
        ),
        Issue::Changed => tr(
            loc,
            "授权前后状态已变化。请刷新后重新预览。",
            "The request is out of date. Refresh and review the image again.",
        ),
        Issue::Cancelled => tr(loc, "已取消授权。", "Authorization was cancelled."),
        Issue::Denied => tr(
            loc,
            "授权未通过或登录背景受到保护。",
            "Authorization failed or the background is protected.",
        ),
        Issue::Unconfirmed => tr(
            loc,
            "无法核实公开副本或撤销记录。更改可能已生效，请先刷新。",
            "The public copy or its undo record could not be verified. The change may have been applied. Refresh first.",
        ),
    }
}

pub(super) struct Preview {
    width: usize,
    height: usize,
    bytes: Vec<u8>,
}

impl From<&Bitmap> for Preview {
    fn from(image: &Bitmap) -> Self {
        let size = image.size();
        Self {
            width: size.width(),
            height: size.height(),
            bytes: image.rgb(),
        }
    }
}

impl Preview {
    fn widget(self, caption: &str) -> gtk4::Box {
        let pane = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        let label = gtk4::Label::new(Some(&format!(
            "{caption} · {} × {}",
            self.width, self.height
        )));
        label.add_css_class("nd-caption");
        label.set_wrap(true);
        let texture = gdk4::MemoryTexture::new(
            self.width as i32,
            self.height as i32,
            gdk4::MemoryFormat::R8g8b8,
            &glib::Bytes::from_owned(self.bytes),
            self.width * 3,
        );
        let picture = gtk4::Picture::for_paintable(&texture);
        picture.set_can_shrink(true);
        picture.set_content_fit(gtk4::ContentFit::Contain);
        picture.set_size_request(108, 110);
        picture.set_hexpand(true);
        picture.set_alternative_text(Some(caption));
        pane.append(&picture);
        pane.append(&label);
        pane
    }
}

pub(super) fn dialog(
    loc: UiLocale,
    undo: bool,
    old: Option<Preview>,
    new: Option<Preview>,
) -> libadwaita::AlertDialog {
    let remove = new.is_none();
    let heading = if remove {
        tr(loc, "移除公开副本？", "Remove the public copy?")
    } else if undo {
        tr(
            loc,
            "恢复上次的公开背景？",
            "Restore the previous public image?",
        )
    } else {
        tr(
            loc,
            "公开这张登录背景？",
            "Publish this sign-in background?",
        )
    };
    let body = if remove {
        tr(
            loc,
            "仅移除此账户上次发布的副本。登录器下次启动时可能显示其他背景。已经保存的副本不受影响。",
            "Only the copy published by this account will be removed. Another image may appear at the next sign-in. Previously saved copies are unaffected.",
        )
    } else {
        tr(
            loc,
            "登录前和本机所有账户都能看到或复制这张静态图片。透明部分以黑色填充，大图会缩小。登录器下次启动时可能使用此图，自定义设置仍优先。",
            "Anyone at sign-in and all local accounts can view or copy this still image. Transparency is blended onto black and large images are reduced. It may appear the next time the greeter starts. Custom settings still take priority.",
        )
    };
    let pictures = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    pictures.set_homogeneous(true);
    if let Some(p) = old {
        pictures.append(&p.widget(tr(loc, "当前副本", "Current copy")));
    }
    if let Some(p) = new {
        pictures.append(&p.widget(tr(loc, "将公开", "To publish")));
    }
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(body)
        .extra_child(&pictures)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response(
        "confirm",
        if remove {
            tr(loc, "授权移除", "Authorize removal")
        } else {
            tr(loc, "授权公开", "Authorize publication")
        },
    );
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Destructive);
    dialog
}
