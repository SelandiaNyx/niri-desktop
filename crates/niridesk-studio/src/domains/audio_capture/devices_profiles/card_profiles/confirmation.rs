//! Profile confirmation and result text. Raw IDs appear only in this
//! bounded plain-text preview. All service errors map to localized outcomes.

use super::labels_sanitize::{
    REVIEW_ID_MAX_CHARS, format_profile_dropdown_label, sanitize_card_title, sanitize_display_text,
};
use gtk4::prelude::*;
use libadwaita::prelude::AlertDialogExt;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::audio_profiles::{
    AudioCardInfo, AudioCardProfileInfo, ProfileEffect, ProfileIssue,
};

pub(super) fn message(issue: ProfileIssue, loc: UiLocale) -> &'static str {
    use ProfileIssue::*;
    match issue {
        Offline => tr(
            loc,
            "无法核实本地音频服务。连接恢复后请刷新。",
            "Cannot verify the local audio service. Refresh after it reconnects.",
        ),
        Incomplete => tr(
            loc,
            "声卡列表不完整，暂时无法切换。请刷新。",
            "The card list is incomplete. Refresh before changing profiles.",
        ),
        Busy => tr(
            loc,
            "正在处理另一项音频调整，请稍后重试。",
            "Another audio change is in progress. Try again shortly.",
        ),
        Changed => tr(
            loc,
            "声卡或模式已变化，请重新选择并确认。",
            "The card or profile changed. Review your selection again.",
        ),
        Unavailable => tr(
            loc,
            "此模式当前不可用，请重新选择。",
            "This profile is unavailable. Choose another mode.",
        ),
        Rejected => tr(
            loc,
            "音频服务拒绝了切换，原模式仍然有效。",
            "The audio service rejected the change. The previous profile is still active.",
        ),
        Unverified => tr(
            loc,
            "无法核实切换结果。请先刷新并检查当前模式，不要重复提交。",
            "Could not verify the change. Refresh and check the active profile before trying again.",
        ),
    }
}

pub(super) fn effect(result: ProfileEffect, loc: UiLocale) -> &'static str {
    match result {
        ProfileEffect::Switched => tr(
            loc,
            "已核实新的声卡模式，可在这张声卡上撤销。",
            "New profile verified. You can undo it on this card.",
        ),
        ProfileEffect::SwitchedWithoutUndo => tr(
            loc,
            "已核实新模式，但原模式不再可用，无法撤销。",
            "New profile verified. The original profile is no longer available for undo.",
        ),
        ProfileEffect::Restored => tr(
            loc,
            "已核实声卡恢复至原模式。",
            "Previous profile restored and verified.",
        ),
    }
}

pub(super) fn summary(loc: UiLocale, name: &str, profile: &AudioCardProfileInfo) -> String {
    let (mode, _) = format_profile_dropdown_label(profile, loc);
    let id = sanitize_display_text(&profile.name, REVIEW_ID_MAX_CHARS);
    // PipeWire can assign the generic A2DP name to the preferred codec.
    // Show the server's actual description separately without inferring a
    // codec from that free-form, possibly translated text.
    let description = sanitize_display_text(&profile.description, REVIEW_ID_MAX_CHARS);
    let reported = if description.is_empty() || description == mode || description == id {
        String::new()
    } else {
        format!(
            "\n{} · {description}",
            tr(loc, "服务说明", "Service description")
        )
    };
    format!(
        "{name} · {mode}\n{id}{reported}\n{} {} · {} {}",
        tr(loc, "输出", "Outputs"),
        profile.sinks,
        tr(loc, "输入", "Inputs"),
        profile.sources,
    )
}

pub(super) fn dialog(
    card: &AudioCardInfo,
    from: &AudioCardProfileInfo,
    to: &AudioCardProfileInfo,
    undo: bool,
    loc: UiLocale,
) -> libadwaita::AlertDialog {
    let heading = if undo {
        tr(
            loc,
            "恢复上次的声卡模式？",
            "Restore the previous card profile?",
        )
    } else {
        tr(loc, "切换声卡模式？", "Switch card profile?")
    };
    let mut body = tr(loc,
        "切换会立即生效，可能中断播放或通话，并改变默认设备。",
        "This takes effect immediately and may interrupt playback or calls and change default devices.",
    ).to_owned();
    if to.name == "off" {
        body.push_str(tr(
            loc,
            " 这张声卡的输入和输出都将关闭。",
            " All inputs and outputs on this card will turn off.",
        ));
    } else if to.sources > 0 {
        body.push_str(tr(
            loc,
            " 新模式提供音频输入，请检查麦克风静音状态。",
            " This mode provides audio input. Check microphone mute settings.",
        ));
    } else if from.sources > 0 {
        body.push_str(tr(
            loc,
            " 新模式不提供音频输入。",
            " The new mode has no audio input.",
        ));
    }
    if card.is_bluetooth() {
        body.push_str(tr(
            loc,
            " 系统报告的模式不能证明实际使用的蓝牙编码器。",
            " The reported profile does not confirm the codec negotiated over Bluetooth.",
        ));
    }
    if !undo {
        body.push_str(if from.available {
            tr(loc,
                " 撤销只恢复声卡模式，设备或可用模式变化后可能无法撤销。",
                " Undo restores only the profile and may become unavailable if devices or modes change.",
            )
        } else {
            tr(loc, " 原模式目前不可用，切换后可能无法撤销。", " The old mode is unavailable. Undo may not be possible.")
        });
    }
    let result = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(&body)
        .build();
    let description = format!(
        "#{} · {}\n{}\n\n{}\n\n{}",
        card.index,
        sanitize_card_title(card),
        sanitize_display_text(&card.name, REVIEW_ID_MAX_CHARS),
        summary(loc, tr(loc, "当前", "Current"), from),
        summary(loc, tr(loc, "目标", "Target"), to),
    );
    let details = gtk4::Label::builder()
        .label(description)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .width_chars(1)
        .xalign(0.0)
        .selectable(true)
        .build();
    details.add_css_class("nd-user-content");
    let pane = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .min_content_height(120)
        .max_content_height(240)
        .propagate_natural_height(true)
        .child(&details)
        .build();
    result.set_extra_child(Some(&pane));
    result.add_response("cancel", tr(loc, "取消", "Cancel"));
    result.add_response(
        "apply",
        if undo {
            tr(loc, "撤销", "Undo")
        } else {
            tr(loc, "切换", "Switch")
        },
    );
    if to.name == "off" {
        result.set_response_appearance("apply", libadwaita::ResponseAppearance::Destructive);
    }
    result.set_default_response(Some("cancel"));
    result.set_close_response("cancel");
    result
}
