//! Domain 3 Submodule — Dual-Track Named Workspaces Card
//! (`display-named-workspaces` inside Sub-Tab 3 `"layout"`).
//!
//! - **What this file owns**:
//!   Clearly separated dual-track workspace naming UI matching Niri `26.04` semantics:
//!   1. **Persistent Named Workspaces** (`conf/workspaces.kdl`): adds/removes declarative
//!      `workspace "<name>"` entries (with optional `open-on-output`) validated via
//!      `save_named_workspaces_validated` and reloaded with Niri.
//!   2. **Active Session Temporary Rename** (runtime IPC only): calls
//!      `NiriClient::set_workspace_name` / `unset_workspace_name` without modifying disk KDL.
//! - **Explicitly does NOT touch**: Never writes `conf/display-settings.kdl`, `conf/input.kdl`,
//!   or custom window rules.
//! - **Fault-isolation & safety boundaries**: Uses the isolated managed marker block in
//!   `conf/workspaces.kdl` preserving user comments verbatim; skips disk/IPC writes in
//!   `read_only_mode`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    NAMED_WORKSPACES_REL_PATH, NamedWorkspaceSpec, NiriAction, NiriClient, WorkspaceReference,
    load_named_workspaces, save_named_workspaces_validated,
};

use super::monitors_canvas::sanitize_error_text;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_group_label, build_list, build_list_row,
    build_section_card, set_badge_state, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build Card `"display-named-workspaces"` for Domain 3 Sub-Tab `"layout"`.
pub(super) fn build_named_workspaces_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "命名工作区管理", "Named Workspaces"),
        Some(tr(
            loc,
            "明确区分「持久化固定命名（写入配置热重载生效）」与「当前会话临时重命名（仅运行时生效、不写盘）」。",
            "Clearly separates persistent named workspaces (saved to workspaces.kdl) from active-session temporary renames (runtime IPC only).",
        )),
    );

    let status_badge = gtk4::Label::new(None);
    status_badge.add_css_class("nd-badge");
    status_badge.set_visible(false);
    actions.append(&status_badge);

    let niri_dir = runtime
        .niri_root_config
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .to_path_buf();
    let specs_state: Rc<RefCell<Vec<NamedWorkspaceSpec>>> = Rc::new(RefCell::new(Vec::new()));

    // =========================================================================
    // Track A: Persistent Named Workspaces (conf/workspaces.kdl)
    // =========================================================================
    body.append(&build_group_label(tr(
        loc,
        "持久化固定命名工作区（写入配置文件，热重载生效）",
        "Persistent Named Workspaces (written to conf/workspaces.kdl, survives reload)",
    )));

    let persistent_list = build_list();
    type RebuildSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let rebuild_persistent: RebuildSlot = Rc::new(RefCell::new(None));
    let output_choices: Vec<String> = {
        let mut out = vec![tr(loc, "自动分配屏幕", "Auto Output").to_string()];
        for o in &initial.niri_outputs {
            out.push(o.name.clone());
        }
        out
    };

    let render_persistent: Rc<dyn Fn()> = {
        let list_w = persistent_list.downgrade();
        let st = Rc::clone(&specs_state);
        let ro = runtime.read_only_mode;
        let rebuild_slot = Rc::downgrade(&rebuild_persistent);
        Rc::new(move || {
            let Some(list_c) = list_w.upgrade() else { return; };
            while let Some(child) = list_c.first_child() {
                list_c.remove(&child);
            }
            let items = st.borrow().clone();
            if items.is_empty() {
                let empty = build_list_row(
                    None,
                    tr(
                        loc,
                        "当前未定义持久化命名工作区",
                        "No persistent named workspaces defined",
                    ),
                    Some(tr(
                        loc,
                        "默认保持动态数字工作区编号，按需在下方添加固定名称",
                        "Dynamic numeric workspace numbering remains active by default",
                    )),
                    false,
                );
                list_c.append(&empty.root);
                return;
            }
            for (idx, spec) in items.iter().enumerate() {
                let sub = spec.open_on_output.as_deref().map(|o| match loc {
                    UiLocale::ZhCn => format!("默认打开于屏幕：{o}"),
                    UiLocale::EnUs => format!("Opens on output: {o}"),
                });
                let row = build_list_row(
                    Some("view-paged-symbolic"),
                    &spec.name,
                    sub.as_deref(),
                    false,
                );
                row.title.add_css_class("nd-user-content");
                if let Some(ref s) = row.subtitle {
                    s.add_css_class("nd-user-content");
                }
                let rm_btn = gtk4::Button::with_label(tr(loc, "移除", "Remove"));
                rm_btn.add_css_class("nd-pill-btn");
                rm_btn.set_sensitive(!ro);
                set_pointer(&rm_btn);
                {
                    let s = Rc::clone(&st);
                    let rb = rebuild_slot.clone();
                    rm_btn.connect_clicked(move |_| {
                        let removed = {
                            let mut guard = s.borrow_mut();
                            if idx < guard.len() {
                                guard.remove(idx);
                                true
                            } else {
                                false
                            }
                        };
                        if removed
                            && let Some(slot) = rb.upgrade()
                            && let Some(f) = slot.borrow().clone()
                        {
                            f();
                        }
                    });
                }
                row.trailing.append(&rm_btn);
                list_c.append(&row.root);
            }
        })
    };
    *rebuild_persistent.borrow_mut() = Some(Rc::clone(&render_persistent));
    {
        let slot_clear = Rc::clone(&rebuild_persistent);
        card.connect_destroy(move |_| {
            slot_clear.borrow_mut().take();
        });
    }
    render_persistent();
    if !runtime.read_only_mode {
        let st_init = Rc::clone(&specs_state);
        let rb_init = Rc::downgrade(&rebuild_persistent);
        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(move || load_named_workspaces(&niri_dir))
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_default()
            },
            move |loaded| {
                if loaded.is_empty() || !st_init.borrow().is_empty() {
                    return;
                }
                *st_init.borrow_mut() = loaded;
                if let Some(slot) = rb_init.upgrade()
                    && let Some(f) = slot.borrow().clone()
                {
                    f();
                }
            },
        );
    }
    body.append(&persistent_list);

    // Add persistent workspace row
    let add_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let name_entry = gtk4::Entry::new();
    name_entry.set_placeholder_text(Some(tr(loc, "固定工作区名称", "Workspace name")));
    name_entry.set_hexpand(true);
    name_entry.set_sensitive(!runtime.read_only_mode);
    add_box.append(&name_entry);

    // Keep the original names for Niri. Bounded labels are presentation only.
    let display_names = output_choices.iter()
        .map(|name| crate::domains::sanitize::sanitize_single_line(name, 32))
        .collect::<Vec<_>>();
    let out_refs: Vec<&str> = display_names.iter().map(String::as_str).collect();
    let out_dd = gtk4::DropDown::from_strings(&out_refs);
    out_dd.add_css_class("nd-user-content");
    out_dd.set_sensitive(!runtime.read_only_mode);
    add_box.append(&out_dd);

    let add_btn = gtk4::Button::with_label(tr(loc, "添加", "Add"));
    add_btn.add_css_class("nd-pill-btn");
    add_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&add_btn);
    {
        let st = Rc::clone(&specs_state);
        let ne = name_entry.clone();
        let dd = out_dd.clone();
        let choices = output_choices.clone();
        let rb = Rc::clone(&render_persistent);
        let badge = status_badge.clone();
        add_btn.connect_clicked(move |_| {
            let trimmed = ne.text().trim().to_string();
            if trimmed.is_empty() {
                return;
            }
            if st.borrow().iter().any(|s| s.name == trimmed) {
                badge.set_visible(true);
                set_badge_state(
                    &badge,
                    BadgeKind::Warn,
                    tr(loc, "名称已存在", "Duplicate name"),
                );
                return;
            }
            let out_idx = dd.selected() as usize;
            let open_on_output = if out_idx > 0 {
                choices.get(out_idx).cloned()
            } else {
                None
            };
            st.borrow_mut().push(NamedWorkspaceSpec {
                name: trimmed,
                open_on_output,
            });
            ne.set_text("");
            rb();
        });
    }
    add_box.append(&add_btn);

    let save_btn = gtk4::Button::with_label(tr(loc, "保存至配置", "Save to Config"));
    save_btn.add_css_class("nd-action-primary");
    save_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&save_btn);
    {
        let rt = runtime.clone();
        let st = Rc::clone(&specs_state);
        let badge_w = status_badge.downgrade();
        save_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let specs = st.borrow().clone();
            let root_cfg = rt.niri_root_config.clone();
            let target = root_cfg
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .join(NAMED_WORKSPACES_REL_PATH);
            btn.set_sensitive(false);
            let badge_done = badge_w.clone();
            let btn_done = btn.downgrade();
            let ro_done = rt.read_only_mode;
            rt.spawn_on_main(
                async move {
                    save_named_workspaces_validated(&root_cfg, &target, &specs).await?;
                    if let Ok(client) = NiriClient::from_env() {
                        let _ = client
                            .action(NiriAction::LoadConfigFile { path: None })
                            .await;
                    }
                    Ok::<(), niridesk_sys::SystemOpsError>(())
                },
                move |res| {
                    if let Some(btn_done) = btn_done.upgrade() {
                        btn_done.set_sensitive(!ro_done);
                    }
                    let Some(badge_done) = badge_done.upgrade() else {
                        return;
                    };
                    badge_done.set_visible(true);
                    match res {
                        Ok(()) => set_badge_state(
                            &badge_done,
                            BadgeKind::Ok,
                            tr(loc, "已保存并重载", "Saved & Reloaded"),
                        ),
                        Err(e) => {
                            let safe = sanitize_error_text(&e.to_string(), 240);
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Err,
                                tr(loc, "校验失败", "Validation Failed"),
                            );
                            badge_done.set_tooltip_text((!safe.is_empty()).then_some(safe.as_str()));
                        }
                    }
                },
            );
        });
    }
    add_box.append(&save_btn);
    body.append(&add_box);

    // =========================================================================
    // Track B: Active Session Temporary Rename (runtime IPC only, NOT persisted)
    // =========================================================================
    body.append(&build_group_label(tr(
        loc,
        "当前会话临时重命名（仅运行时生效，不写入配置）",
        "Active Session Temporary Rename (runtime IPC only, not persisted)",
    )));

    let temp_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let temp_target_entry = gtk4::Entry::new();
    temp_target_entry.set_placeholder_text(Some(tr(
        loc,
        "工作区编号或留空（当前）",
        "Index or blank (focused)",
    )));
    temp_target_entry.set_width_chars(14);
    temp_target_entry.set_sensitive(!runtime.read_only_mode);
    temp_box.append(&temp_target_entry);

    let temp_name_entry = gtk4::Entry::new();
    temp_name_entry.set_placeholder_text(Some(tr(loc, "临时名称", "Temporary name")));
    temp_name_entry.set_hexpand(true);
    temp_name_entry.set_sensitive(!runtime.read_only_mode);
    temp_box.append(&temp_name_entry);

    let temp_apply_btn = gtk4::Button::with_label(tr(loc, "临时应用", "Rename Now"));
    temp_apply_btn.add_css_class("nd-pill-btn");
    temp_apply_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&temp_apply_btn);
    {
        let rt = runtime.clone();
        let target_e = temp_target_entry.clone();
        let name_e = temp_name_entry.clone();
        let badge = status_badge.clone();
        temp_apply_btn.connect_clicked(move |_| {
            let name = name_e.text().trim().to_string();
            if name.is_empty() || rt.read_only_mode {
                return;
            }
            let raw_ref = target_e.text().trim().to_string();
            let reference = if raw_ref.is_empty() {
                None
            } else if let Ok(idx) = raw_ref.parse::<u8>() {
                Some(WorkspaceReference::Index(idx))
            } else {
                Some(WorkspaceReference::Name(raw_ref))
            };
            let badge_done = badge.downgrade();
            rt.spawn_on_main(
                async move {
                    let client = NiriClient::from_env()?;
                    client.set_workspace_name(name, reference).await
                },
                move |res| {
                    let Some(badge_done) = badge_done.upgrade() else {
                        return;
                    };
                    badge_done.set_visible(true);
                    match res {
                        Ok(()) => set_badge_state(
                            &badge_done,
                            BadgeKind::Ok,
                            tr(loc, "临时名称已应用", "Temporary Name Applied"),
                        ),
                        Err(e) => {
                            let safe = sanitize_error_text(&e.to_string(), 240);
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Err,
                                tr(loc, "IPC 失败", "IPC Failed"),
                            );
                            badge_done.set_tooltip_text((!safe.is_empty()).then_some(safe.as_str()));
                        }
                    }
                },
            );
        });
    }
    temp_box.append(&temp_apply_btn);

    let temp_clear_btn = gtk4::Button::with_label(tr(loc, "清除临时名", "Clear Name"));
    temp_clear_btn.add_css_class("nd-pill-btn");
    temp_clear_btn.set_sensitive(!runtime.read_only_mode);
    set_pointer(&temp_clear_btn);
    {
        let rt = runtime.clone();
        let target_e = temp_target_entry.clone();
        let badge = status_badge.clone();
        temp_clear_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let raw_ref = target_e.text().trim().to_string();
            let reference = if raw_ref.is_empty() {
                None
            } else if let Ok(idx) = raw_ref.parse::<u8>() {
                Some(WorkspaceReference::Index(idx))
            } else {
                Some(WorkspaceReference::Name(raw_ref))
            };
            let badge_done = badge.downgrade();
            rt.spawn_on_main(
                async move {
                    let client = NiriClient::from_env()?;
                    client.unset_workspace_name(reference).await
                },
                move |res| {
                    let Some(badge_done) = badge_done.upgrade() else {
                        return;
                    };
                    badge_done.set_visible(true);
                    match res {
                        Ok(()) => set_badge_state(
                            &badge_done,
                            BadgeKind::Ok,
                            tr(loc, "已清除临时名", "Temporary Name Cleared"),
                        ),
                        Err(e) => {
                            let safe = sanitize_error_text(&e.to_string(), 240);
                            set_badge_state(
                                &badge_done,
                                BadgeKind::Err,
                                tr(loc, "IPC 失败", "IPC Failed"),
                            );
                            badge_done.set_tooltip_text((!safe.is_empty()).then_some(safe.as_str()));
                        }
                    }
                },
            );
        });
    }
    temp_box.append(&temp_clear_btn);
    body.append(&temp_box);

    card
}
