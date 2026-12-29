//! One row per Niri session. A global target operation is offered once
//! above the list, never attached to a particular stream or recipient.

use super::*;

fn target(loc: UiLocale, cast: &NiriCast) -> String {
    match &cast.target {
        NiriCastTarget::Window { id } => format!("{} #{id}", tr(loc, "窗口", "Window")),
        NiriCastTarget::Output { name } => sanitize_single_line(name, 64),
        NiriCastTarget::Nothing {} => tr(loc, "空白画面", "Blank").to_owned(),
        NiriCastTarget::Other => tr(loc, "未知目标", "Unknown target").to_owned(),
    }
}

pub(super) fn stop_text(loc: UiLocale, id: u64, count: usize) -> String {
    let scope = match loc {
        UiLocale::ZhCn => format!("停止会话 #{id} 的全部 {count} 条流，包含暂停的流。"),
        UiLocale::EnUs => {
            format!("Stop all {count} stream(s) in session #{id}, including paused streams.")
        }
    };
    format!(
        "{scope}\n\n{}",
        tr(
            loc,
            "如需恢复，必须由共享应用重新发起。无法由此判断远程输入权限是否已撤销。",
            "The app must start a new session to resume sharing. This cannot verify revocation of remote input permissions."
        )
    )
}

fn sharing(loc: UiLocale, row: &[NiriCast]) -> (String, String) {
    let id = row[0].session_id;
    let active = row.iter().filter(|cast| cast.is_active).count();
    let total = row.len();
    let title = match loc {
        UiLocale::ZhCn => format!("会话 #{id} · {active}/{total} 条流正在传输"),
        UiLocale::EnUs => format!("Session #{id} · {active}/{total} streaming"),
    };
    let details = row
        .iter()
        .map(|cast| {
            let kind = match cast.kind {
                NiriCastKind::PipeWire => "PipeWire",
                NiriCastKind::WlrScreencopy => "wlr-screencopy",
                NiriCastKind::Other => tr(loc, "未知", "Unknown"),
            };
            let mode = if cast.is_dynamic_target {
                tr(loc, "动态", "Dynamic")
            } else {
                tr(loc, "固定", "Fixed")
            };
            format!("{kind} · {mode} · {}", target(loc, cast))
        })
        .collect::<Vec<_>>()
        .join(" / ");
    (title, details)
}

fn dynamic(list: &gtk4::Box, state: &Rc<Session>, review: &CastReview, generation: u64) {
    let loc = state.loc;
    let (sessions, streams) = review.dynamic_scope();
    if streams == 0 {
        return;
    }
    if !review.can_switch() {
        list.append(&build_list_note_row(tr(
            loc,
            "无法核实全部动态流类型，已禁用共享目标切换。",
            "Some dynamic streams cannot be verified. Target changes are unavailable.",
        )));
        return;
    }
    let title = match loc {
        UiLocale::ZhCn => format!("全部动态共享 · {sessions} 个会话 · {streams} 条流"),
        UiLocale::EnUs => {
            format!("All dynamic sharing · {sessions} session(s) · {streams} stream(s)")
        }
    };
    let row = build_list_row(
        Some("video-display-symbolic"),
        &title,
        Some(tr(
            loc,
            "包括暂停的流，固定目标不变。",
            "Includes paused streams. Fixed targets are unchanged.",
        )),
        false,
    );
    for (kind, label) in [
        (ChoiceKind::Window, tr(loc, "窗口", "Window")),
        (ChoiceKind::Output, tr(loc, "显示器", "Display")),
    ] {
        let button = make_pill_button(label, false);
        let source = review.clone();
        let state = Rc::clone(state);
        button.connect_clicked(move |_| state.choose(generation, &source, kind));
        row.trailing.append(&button);
    }
    let blank = make_pill_button(tr(loc, "清空画面", "Blank"), false);
    let source = review.clone();
    let state = Rc::clone(state);
    blank.connect_clicked(move |anchor| {
        let Ok(plan) = source.prepare_clear() else {
            return;
        };
        let send = Rc::clone(&state);
        confirm_destructive(
            Some(anchor),
            tr(loc, "清空所有动态共享画面", "Blank all dynamic streams"),
            &selection::impact(loc, source.dynamic_scope(), true),
            tr(loc, "清空画面", "Blank streams"),
            move || send.commit(generation, plan, Outcome::Blank),
        );
    });
    row.trailing.append(&blank);
    list.append(&row.root);
}

const PAGE: usize = 8;

pub(super) fn render(
    list: &gtk4::Box,
    state: &Rc<Session>,
    review: &CastReview,
    generation: u64,
    start: usize,
) {
    clear_box_children(list);
    let loc = state.loc;
    let total = review.sessions().count();
    if total == 0 {
        list.append(&build_list_note_row(tr(loc,
            "Niri 当前没有报告共享会话。其他捕获方式和远程输入权限不在此列表中。",
            "Niri reports no sharing sessions. Other capture methods and remote input permissions are outside this list.")));
        return;
    }
    dynamic(list, state, review, generation);
    for streams in review.sessions().skip(start).take(PAGE) {
        let (title, details) = sharing(loc, streams);
        let row = build_list_row(
            Some("video-display-symbolic"),
            &title,
            Some(&details),
            false,
        );
        if let Some(label) = &row.subtitle {
            label.add_css_class("nd-user-content");
        }
        let id = streams[0].session_id;
        let count = streams.len();
        if review.prepare_stop(id).is_ok() {
            let button = make_pill_button(tr(loc, "停止会话", "Stop session"), false);
            let state = Rc::clone(state);
            let source = review.clone();
            button.connect_clicked(move |anchor| {
                let Ok(plan) = source.prepare_stop(id) else {
                    return;
                };
                let send = Rc::clone(&state);
                confirm_destructive(
                    Some(anchor),
                    tr(loc, "停止整个共享会话", "Stop the entire sharing session"),
                    &stop_text(loc, id, count),
                    tr(loc, "停止会话", "Stop session"),
                    move || send.commit(generation, plan, Outcome::Stop),
                );
            });
            row.trailing.append(&button);
        } else {
            let badge = gtk4::Label::new(None);
            set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "仅查看", "View only"));
            badge.set_tooltip_text(Some(tr(
                loc,
                "Niri 仅支持停止完整的 PipeWire 会话。",
                "Niri can stop only verified PipeWire sessions.",
            )));
            row.trailing.append(&badge);
        }
        list.append(&row.root);
    }
    if total > PAGE {
        let paging = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        for (label, index) in [
            (tr(loc, "上一页", "Previous"), start.checked_sub(PAGE)),
            (
                tr(loc, "下一页", "Next"),
                (start + PAGE < total).then_some(start + PAGE),
            ),
        ] {
            let button = make_pill_button(label, false);
            button.set_sensitive(index.is_some());
            let source = review.clone();
            let state = Rc::clone(state);
            button.connect_clicked(move |_| {
                if let Some(list) = state.list.upgrade()
                    && let Some(index) = index
                    && state.ready(generation)
                {
                    render(&list, &state, &source, generation, index);
                }
            });
            paging.append(&button);
        }
        list.append(&paging);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopped_scope_is_the_whole_session_and_never_claims_input_revocation() {
        let stream = |stream_id, is_active| NiriCast {
            session_id: 8,
            stream_id,
            kind: NiriCastKind::PipeWire,
            target: NiriCastTarget::Output {
                name: "Demo\u{202E}A".into(),
            },
            is_dynamic_target: true,
            is_active,
            pid: None,
            pw_node_id: None,
        };
        for loc in UiLocale::ALL {
            let text = stop_text(loc, 8, 2);
            assert!(text.contains("#8") && text.contains('2'));
            assert!(text.contains(tr(loc, "远程输入", "remote input")));
            let (title, details) = sharing(loc, &[stream(10, true), stream(11, false)]);
            assert!(title.contains("#8") && title.contains("1/2"));
            assert!(!details.contains('\u{202E}'));
        }
    }
}
