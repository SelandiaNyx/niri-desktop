//! Two independent counters protect asynchronous jobs and human approval.
//! Leaving the page revokes prompts without throwing away an in-flight write.
//! All fallback copy is static. Paths, file text and network errors stay out.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::MirrorIssue;
use std::cell::Cell;

#[derive(Default)]
pub(super) struct Gate {
    epoch: Cell<u64>,
    busy: Cell<bool>,
    consent: Cell<u64>,
}

impl Gate {
    pub(super) fn advance(&self) -> u64 {
        let ticket = self.epoch.get().wrapping_add(1);
        self.epoch.set(ticket);
        self.revoke();
        ticket
    }
    pub(super) fn revoke(&self) {
        self.consent.set(self.consent.get().wrapping_add(1));
    }
    pub(super) fn prompt(&self) -> u64 {
        self.revoke();
        self.consent.get()
    }
    pub(super) fn allowed(&self, approval: u64) -> bool {
        self.idle() && self.consent.get() == approval
    }
    pub(super) fn idle(&self) -> bool {
        !self.busy.get()
    }
    pub(super) fn current(&self, ticket: u64) -> bool {
        self.idle() && self.epoch.get() == ticket
    }
    pub(super) fn start(&self) -> Option<u64> {
        if self.busy.replace(true) {
            return None;
        }
        Some(self.advance())
    }
    pub(super) fn finish(&self, ticket: u64) -> bool {
        self.epoch.get() == ticket && self.busy.replace(false)
    }
}

pub(super) fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-caption");
    label.set_hexpand(true);
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label.set_xalign(0.0);
    label
}

pub(super) fn explanation(issue: MirrorIssue, loc: UiLocale) -> &'static str {
    match issue {
        MirrorIssue::Missing => tr(
            loc,
            "找不到镜像列表。不会创建文件或更改软件仓库。",
            "The mirror list is missing. No file will be created and repositories are unchanged.",
        ),
        MirrorIssue::UnsafeFile => tr(
            loc,
            "无法安全读取镜像列表或仓库配置。请重新读取以确认状态。",
            "The mirror list or repository configuration could not be read safely. Reload to check again.",
        ),
        MirrorIssue::UnsupportedConfig => tr(
            loc,
            "仅供预览。仓库包含方式、架构或签名设置无法安全核实。不会更改或连接镜像。",
            "Preview only. Includes, architecture or signature policy could not be verified. Mirrors will not be changed or contacted.",
        ),
        MirrorIssue::NotIncluded => tr(
            loc,
            "仅供预览。未找到直接引用此列表的软件仓库。",
            "Preview only. No repository directly includes this list.",
        ),
        MirrorIssue::UnsupportedList => tr(
            loc,
            "仅显示能识别的镜像。列表含其他指令或不支持的格式，无法安全修改或检测。",
            "Only recognized mirrors are shown. Unsupported directives or formatting prevent safe changes and checks.",
        ),
        MirrorIssue::NoActiveHttps => tr(
            loc,
            "仅供预览。原列表没有启用的加密镜像，无法保证撤销后仍有可用项。",
            "Preview only. The original list has no enabled HTTPS mirror to preserve on undo.",
        ),
    }
}
