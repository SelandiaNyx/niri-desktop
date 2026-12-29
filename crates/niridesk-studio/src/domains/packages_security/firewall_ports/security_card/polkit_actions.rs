//! Existing security card, two independent controls. Only the reviewed
//! direction may be submitted. Confirmation and authorization both keep
//! the target identity and generation. Read-only and unmapped views cannot
//! authorize a write. No process, manager or file I/O runs in these callbacks.

use super::super::changes::issue_text;
use super::state_and_rows::{
    SecurityCardState as State, firewall_row_desc_and_badge, populate_security_rows,
};
use crate::domains::make_pill_button;
use gtk4::prelude::*;
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::HostFirewallBackend as Backend;
use niridesk_sys::app_store_and_netsec::firewall_ports::{
    FirewallField::{self, Protection, Startup},
    FirewallIssue as Issue, FirewallPanel, FirewallReview, FirewallSwitch,
};
use std::rc::Rc;

fn label(field: FirewallField, enabled: bool, loc: UiLocale) -> &'static str {
    match (field, enabled) {
        (Protection, true) => tr(loc, "启用防护", "Turn on"),
        (Protection, false) => tr(loc, "停用防护", "Turn off"),
        (Startup, true) => tr(loc, "开机加载", "Enable at boot"),
        (Startup, false) => tr(loc, "取消开机加载", "Disable at boot"),
    }
}

pub(super) fn summary(state: &State) -> (&'static str, &'static str, bool) {
    let loc = state.loc;
    if state.runtime.read_only_mode {
        return (
            tr(
                loc,
                "只读预览，不读取防火墙。",
                "Read-only preview. No firewall query.",
            ),
            tr(loc, "预览", "Preview"),
            false,
        );
    }
    match state.fw_panel.borrow().as_ref() {
        Err(issue) => (issue_text(*issue, loc), tr(loc, "只读", "Read-only"), false),
        Ok(None) => firewall_row_desc_and_badge(false, None, state.fw_backend_loaded.get(), loc),
        Ok(Some(panel)) if panel.backend() == Backend::Ufw => {
            let configured = panel.value(Protection);
            let status = if configured {
                tr(loc, "配置开启", "Configured on")
            } else {
                tr(loc, "配置关闭", "Configured off")
            };
            (
                tr(
                    loc,
                    "UFW 配置如右所示。当前规则需要授权后核对。",
                    "UFW configuration shown. Live rules are verified during authorization.",
                ),
                status,
                false,
            )
        }
        Ok(Some(panel)) => {
            firewall_row_desc_and_badge(panel.value(Protection), Some(panel.backend()), true, loc)
        }
    }
}

fn note(col: &gtk4::Box, text: &str) {
    let line = gtk4::Label::new(Some(text));
    line.set_wrap(true);
    line.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    line.set_xalign(0.0);
    line.add_css_class("nd-caption");
    col.append(&line)
}

pub(super) fn append_firewall_actions(col: &gtk4::Box, state: &Rc<State>) {
    if state.runtime.read_only_mode {
        return;
    }
    let panel = state.fw_panel.borrow();
    let Ok(Some(panel)) = panel.as_ref() else {
        return;
    };
    let loc = state.loc;
    let startup = if panel.value(Startup) {
        tr(loc, "已设为开机加载", "Enabled at boot")
    } else {
        tr(loc, "未设为开机加载", "Disabled at boot")
    };
    note(col, &format!("{} · {startup}", panel.backend().unit()));
    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let mut errors = Vec::new();
    for field in FirewallField::ALL {
        match panel.change(field) {
            Ok(plan) => append_button(&actions, state, plan, false),
            Err(issue) => {
                if !errors.contains(&issue) {
                    errors.push(issue);
                    note(col, issue_text(issue, loc));
                }
            }
        }
    }
    if let Some(inverse) = state
        .fw_undo
        .borrow()
        .clone()
        .filter(|change| panel.accepts(change))
    {
        append_button(&actions, state, inverse, true);
    }
    col.append(&actions);
}

fn append_button(container: &gtk4::Box, state: &Rc<State>, plan: FirewallSwitch, undo: bool) {
    let loc = state.loc;
    let title = if undo {
        tr(loc, "撤销", "Undo")
    } else {
        label(plan.field(), plan.enabled(), loc)
    };
    let button = make_pill_button(title, false);
    let state = state.clone();
    button.connect_clicked(move|anchor|{
        if !anchor.is_mapped()||state.runtime.read_only_mode||state.fw_busy.replace(true){return}
        let epoch=state.bump_refresh_gen();
        state.set_refresh_btn_sensitive(false);
        let weak=anchor.downgrade();
        anchor.set_sensitive(false);
        let done=state.clone();
        let selected=plan.clone();
        let stopping=selected.backend()==Backend::Firewalld&&selected.field()==Protection&&!selected.enabled();
        state.coord.spawn_scoped(&state.runtime,async move{selected.review().await},move |review|{
            if done.refresh_gen.get()!=epoch{return}
            done.fw_busy.set(false);
            done.set_refresh_btn_sensitive(true);
            let Some(anchor)=weak.upgrade() else{return};
            anchor.set_sensitive(true);
            if !anchor.is_mapped(){return}
            match review{
                Ok(verified)=>confirm(&done,&anchor,verified,undo,epoch),
                Err(Issue::Protected) if stopping=>{
                    done.coord.toast(tr(loc,
                        "临时规则或活动连接无法安全恢复，已保留当前防护。",
                        "Temporary rules or active connections could not be restored safely. Protection was left unchanged."));
                }
                Err(issue)=>done.coord.toast(issue_text(issue,loc)),
            }
        });
    });
    container.append(&button);
}

pub(super) fn advice(
    backend: Backend,
    field: FirewallField,
    enabled: bool,
    loc: UiLocale,
) -> &'static str {
    match (backend, field, enabled) {
        (Backend::Ufw, Startup, _) => tr(
            loc,
            "只更改开机加载链接，不改当前防护。开机时是否加载规则还取决于 UFW 配置开关。",
            "Only startup links will change. Current protection is unchanged. Boot also depends on the UFW configuration switch.",
        ),
        (_, Startup, _) => tr(
            loc,
            "只更改开机加载链接，当前服务和规则不变。下次启动时网络访问范围可能改变。",
            "Only startup links change. The running service and rules stay as they are. Network access may change at the next boot.",
        ),
        (Backend::Ufw, Protection, true) => tr(
            loc,
            "立即加载 UFW 规则并保存启用设置，不改变开机加载链接。网络连接可能中断。授权后会核对当前防护。",
            "Load UFW rules now and save the enabled setting without changing startup links. Connections may be interrupted. Live protection is checked after authorization.",
        ),
        (Backend::Ufw, Protection, false) => tr(
            loc,
            "立即停用 UFW 并保存停用设置，保留开机加载链接和规则。其他设备可能访问本机服务。",
            "Turn off UFW now and save the disabled setting. Startup links and rules are retained. Other devices may reach local services.",
        ),
        (Backend::Firewalld, Protection, true) => tr(
            loc,
            "立即启动服务并载入已保存的规则，开机策略不变。现有连接可能中断。",
            "Start the service now with saved rules. Startup is unchanged. Existing connections may be interrupted.",
        ),
        (Backend::Firewalld, Protection, false) => tr(
            loc,
            "立即停止服务，不改变开机策略。其他设备可能访问本机服务。若检测到临时规则或无法核对，操作将停止。",
            "Stop the service now without changing startup. Other devices may reach local services. Temporary or unverifiable rules block this action.",
        ),
    }
}

fn confirm(
    state: &Rc<State>,
    anchor: &gtk4::Button,
    review: FirewallReview,
    undo: bool,
    epoch: u64,
) {
    let loc = state.loc;
    let plan = review.change();
    let label = label(plan.field(), plan.enabled(), loc);
    let heading = if undo {
        tr(loc, "撤销防火墙更改？", "Undo firewall change?")
    } else {
        label
    };
    let destination = plan
        .zone()
        .map(|s| format!("{}  {s}\n", tr(loc, "区域", "Zone")))
        .unwrap_or_default();
    let preview = format!(
        "{}\n{destination}{}  {}\n{}  {}\n{}",
        plan.backend().unit(),
        tr(loc, "已保存的端口与服务", "Saved ports and services"),
        plan.rule_count(),
        tr(loc, "涉及的开机链接", "Startup links affected"),
        plan.links(),
        label
    );
    let content = gtk4::Label::new(Some(&preview));
    content.set_selectable(true);
    content.set_wrap(true);
    content.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    content.add_css_class("nd-user-content");
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(advice(plan.backend(), plan.field(), plan.enabled(), loc))
        .extra_child(&content)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response("apply", label);
    dialog.set_response_appearance("apply", libadwaita::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let state = state.clone();
    let weak = anchor.downgrade();
    dialog.choose(Some(anchor), gtk4::gio::Cancellable::NONE, move |answer| {
        if answer != "apply"
            || !weak.upgrade().is_some_and(|b| b.is_mapped())
            || state.runtime.read_only_mode
        {
            return;
        }
        if epoch != state.refresh_gen.get() || state.fw_busy.get() {
            state.coord.toast(issue_text(Issue::Stale, loc));
            return;
        }
        execute(&state, review, undo);
    });
}

fn execute(state: &Rc<State>, review: FirewallReview, undo: bool) {
    state.fw_busy.set(true);
    state.set_refresh_btn_sensitive(false);
    let epoch = state.bump_refresh_gen();
    let done = state.clone();
    let loc = state.loc;
    state.coord.spawn_scoped(
        &state.runtime,
        async move {
            let result = review.apply().await;
            (result, FirewallPanel::read().await)
        },
        move |(result, latest)| {
            if epoch != done.refresh_gen.get() {
                return;
            }
            done.fw_busy.set(false);
            done.set_refresh_btn_sensitive(true);
            if done.sec_body.upgrade().is_none() {
                return;
            }
            let issue = match result {
                Ok(inverse) => {
                    done.fw_undo.replace(if undo { None } else { inverse });
                    None
                }
                Err(issue) => Some(issue),
            };
            done.accept_panel(latest);
            populate_security_rows(&done);
            done.hooks.trigger_ports_rules();
            done.coord.toast(if let Some(issue) = issue {
                issue_text(issue, loc)
            } else if undo {
                tr(
                    loc,
                    "已撤销并核对防火墙更改。",
                    "Firewall change undone and verified.",
                )
            } else if done.fw_undo.borrow().is_none() {
                tr(
                    loc,
                    "已核对更改。当前状态不支持安全撤销。",
                    "Change verified. Safe undo is unavailable in the current state.",
                )
            } else {
                tr(loc, "已核对防火墙更改。", "Firewall change verified.")
            });
        },
    );
}
