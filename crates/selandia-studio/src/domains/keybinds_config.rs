//! Domain 6 — 快捷键与配置快照 (`KeybindsConfig`):
//! - Instant live-filtered Visual Keybind Chord Table (`parse_niri_keybinds` / `search_keybinds`)
//!   rendering `<kbd>` modifier+key badges, category tags, and actions
//! - Validated Niri KDL Config Inspector & Atomic Editor (`niri/*.kdl` in `JetBrainsMono Nerd Font`,
//!   live `validate_niri_config` (`niri validate -c`), and `atomic_write_kdl_validated`)
//! - Transactional Snapshot Manager (`NiriSnapshotManager`: create & restore timestamped snapshots)

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_sys::{
    ConfigSnapshotMeta, NiriAction, NiriKeybind, atomic_write_kdl_validated, search_keybinds,
    validate_niri_config,
};

use crate::domains::{
    DomainCoordinator, build_domain_hero, build_section_card, configure_ellipsize,
    create_domain_scroller, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub fn build_keybinds_config_domain(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
) -> gtk4::ScrolledWindow {
    let (scroller, page) = create_domain_scroller();

    let (hero, hero_badge) = build_domain_hero(
        "DOMAIN 06",
        "快捷键与配置快照",
        "VISUAL KEYBIND CHORDS · KDL VALIDATOR · SNAPSHOT ROLLBACK",
        "递归解析模块化 binds/*.kdl 和弦 · niri validate -c 门禁原子写入 · 时间点快照无损回滚",
        &format!(
            "{} Chords · {} KDL Files",
            initial.keybinds.len(),
            initial.kdl_files.len()
        ),
    );
    page.append(&hero);

    // ========================================================================
    // Card 1: Instant Live-Filtered Visual Keybind Chord Table
    // ========================================================================
    let (kb_card, kb_actions, kb_body) = build_section_card(
        "可视化快捷键和弦速查表",
        "VISUAL KEYBIND CHORD MATRIX",
        Some("支持按按键组合 (Mod+V)、功能标题 (剪贴板 / 启动器) 或执行动作实时过滤"),
    );
    coord.register_card("keybinds-table", &scroller, &kb_card);

    let kb_count_badge = gtk4::Label::new(Some(&format!("Showing {} binds", initial.keybinds.len())));
    kb_count_badge.add_css_class("nyx-badge");
    kb_actions.append(&kb_count_badge);

    // Search entry + Category filter strip
    let filter_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let kb_search = gtk4::SearchEntry::builder()
        .placeholder_text("输入和弦或关键词过滤 (如 Mod+Space, 截图, clipboard, workspace)…")
        .hexpand(true)
        .build();

    filter_bar.append(&kb_search);
    kb_body.append(&filter_bar);

    let cat_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let mut unique_cats = BTreeSet::new();
    for b in &initial.keybinds {
        unique_cats.insert(b.category.clone());
    }

    let selected_cat: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    type CatButtonList = Rc<RefCell<Vec<(Option<String>, gtk4::Button)>>>;
    let cat_btns: CatButtonList = Rc::new(RefCell::new(Vec::new()));

    let all_cat_btn = gtk4::Button::with_label("全部 All");
    all_cat_btn.add_css_class("nyx-pill-btn");
    all_cat_btn.add_css_class("active");
    set_pointer(&all_cat_btn);
    cat_row.append(&all_cat_btn);
    cat_btns.borrow_mut().push((None, all_cat_btn));

    for cat in unique_cats.into_iter().take(7) {
        let b = gtk4::Button::with_label(&cat);
        b.add_css_class("nyx-pill-btn");
        set_pointer(&b);
        cat_row.append(&b);
        cat_btns.borrow_mut().push((Some(cat), b));
    }
    kb_body.append(&cat_row);

    let kb_table_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(220)
        .hexpand(true)
        .build();
    kb_table_scroll.add_css_class("nyx-code-scroll");

    let kb_rows_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    kb_rows_box.set_margin_top(6);
    kb_rows_box.set_margin_bottom(6);
    kb_rows_box.set_margin_start(6);
    kb_rows_box.set_margin_end(6);
    kb_table_scroll.set_child(Some(&kb_rows_box));
    kb_body.append(&kb_table_scroll);
    page.append(&kb_card);

    let all_binds_rc = Rc::new(initial.keybinds.clone());

    let refresh_kb_table: Rc<dyn Fn()> = {
        let binds = Rc::clone(&all_binds_rc);
        let search_w = kb_search.clone();
        let sel_cat = Rc::clone(&selected_cat);
        let rows_box = kb_rows_box.clone();
        let count_b = kb_count_badge.clone();

        Rc::new(move || {
            let q = search_w.text();
            let cat_opt = sel_cat.borrow().clone();
            let hits: Vec<&NiriKeybind> = search_keybinds(&binds, &q)
                .into_iter()
                .filter(|b| cat_opt.as_deref().is_none_or(|c| b.category == c))
                .collect();

            count_b.set_text(&format!("Showing {} / {}", hits.len(), binds.len()));
            populate_keybind_rows(&rows_box, &hits);
        })
    };

    refresh_kb_table();

    {
        let refresh = Rc::clone(&refresh_kb_table);
        kb_search.connect_search_changed(move |_| refresh());
    }
    for (cat_opt, btn) in cat_btns.borrow().iter() {
        let target_c = cat_opt.clone();
        let sel_cat = Rc::clone(&selected_cat);
        let all_btns = Rc::clone(&cat_btns);
        let refresh = Rc::clone(&refresh_kb_table);
        btn.connect_clicked(move |_| {
            *sel_cat.borrow_mut() = target_c.clone();
            for (c, b) in all_btns.borrow().iter() {
                if *c == target_c {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
            refresh();
        });
    }

    // Hook for Ctrl+K `InspectKeybind`
    {
        let search_w = kb_search.clone();
        let sel_cat = Rc::clone(&selected_cat);
        let coord_c = coord.clone();
        *coord.inspect_keybind_hook.borrow_mut() = Some(Box::new(move |chord: &str| {
            *sel_cat.borrow_mut() = None;
            search_w.set_text(chord);
            coord_c.scroll_and_flash_card("keybinds-table");
        }));
    }

    // ========================================================================
    // Card 2: Validated Niri KDL Config Inspector & Atomic Editor
    // ========================================================================
    let (kdl_card, kdl_actions, kdl_body) = build_section_card(
        "Niri KDL 模块化配置检视器与原子校验器",
        "MODULAR KDL INSPECTOR & VALIDATED ATOMIC WRITER",
        Some("JetBrainsMono Nerd Font 等宽检视 niri/*.kdl；保存前强制运行 niri validate -c，语法错误自动回滚"),
    );
    coord.register_card("kdl-inspector", &scroller, &kdl_card);

    let validate_badge = gtk4::Label::new(Some("niri validate -c · READY"));
    validate_badge.add_css_class("nyx-badge");
    validate_badge.add_css_class("nyx-badge-ok");
    kdl_actions.append(&validate_badge);

    let kdl_files: Rc<Vec<PathBuf>> = Rc::new(initial.kdl_files.clone());
    let base_niri_dir = initial
        .niri_root_config
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .to_path_buf();

    let file_labels: Vec<String> = kdl_files
        .iter()
        .map(|p| {
            p.strip_prefix(&base_niri_dir)
                .unwrap_or(p)
                .display()
                .to_string()
        })
        .collect();
    let file_refs: Vec<&str> = file_labels.iter().map(String::as_str).collect();

    let toolbar_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let file_dd = gtk4::DropDown::from_strings(&file_refs);
    file_dd.set_hexpand(true);

    let check_btn = gtk4::Button::with_label("✓ 校验配置 (niri validate -c)");
    check_btn.add_css_class("nyx-pill-btn");
    set_pointer(&check_btn);

    let save_kdl_btn = gtk4::Button::with_label("原子校验保存 (Atomic Save)");
    save_kdl_btn.add_css_class("nyx-action-primary");
    set_pointer(&save_kdl_btn);

    toolbar_row.append(&file_dd);
    toolbar_row.append(&check_btn);
    toolbar_row.append(&save_kdl_btn);
    kdl_body.append(&toolbar_row);

    let editor_scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Automatic)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(200)
        .hexpand(true)
        .build();
    editor_scroll.add_css_class("nyx-code-scroll");

    let code_view = gtk4::TextView::builder()
        .monospace(true)
        .top_margin(10)
        .bottom_margin(10)
        .left_margin(12)
        .right_margin(12)
        .build();
    code_view.add_css_class("nyx-code-editor");

    if let Some(first_path) = kdl_files.first()
        && let Ok(text) = fs::read_to_string(first_path)
    {
        code_view.buffer().set_text(&text);
    }

    editor_scroll.set_child(Some(&code_view));
    kdl_body.append(&editor_scroll);

    let kdl_diag_lbl = gtk4::Label::new(Some(
        "安全门禁：任何语法错误都将被 niri validate -c 拦截并恢复原文件内容，绝不破坏会话配置。",
    ));
    kdl_diag_lbl.add_css_class("nyx-caption");
    kdl_diag_lbl.set_halign(gtk4::Align::Start);
    kdl_diag_lbl.set_wrap(true);
    kdl_diag_lbl.set_xalign(0.0);
    kdl_body.append(&kdl_diag_lbl);

    page.append(&kdl_card);

    // Wire KDL file switcher, Validate button, and Atomic Save button
    {
        let files_c = Rc::clone(&kdl_files);
        let buf = code_view.buffer();
        let diag = kdl_diag_lbl.clone();
        file_dd.connect_selected_notify(move |dd| {
            let idx = dd.selected() as usize;
            if let Some(p) = files_c.get(idx) {
                match fs::read_to_string(p) {
                    Ok(content) => {
                        let lines = content.lines().count();
                        buf.set_text(&content);
                        diag.set_text(&format!("已加载 {} ({} 行)", p.display(), lines));
                    }
                    Err(e) => diag.set_text(&format!("读取失败: {e}")),
                }
            }
        });
    }

    {
        let rt = runtime.clone();
        let root_cfg = initial.niri_root_config.clone();
        let v_badge = validate_badge.clone();
        let diag = kdl_diag_lbl.clone();
        check_btn.connect_clicked(move |_| {
            let cfg_p = root_cfg.clone();
            let b_done = v_badge.clone();
            let d_done = diag.clone();
            rt.spawn_on_main(
                async move { validate_niri_config(&cfg_p).await },
                move |res| match res {
                    Ok(()) => {
                        b_done.set_text("VALID · exit 0");
                        b_done.remove_css_class("nyx-badge-err");
                        b_done.add_css_class("nyx-badge-ok");
                        d_done.set_text("✓ niri validate -c 校验通过：配置语法与全部 include 链完整合法！");
                    }
                    Err(e) => {
                        b_done.set_text("INVALID KDL");
                        b_done.remove_css_class("nyx-badge-ok");
                        b_done.add_css_class("nyx-badge-err");
                        d_done.set_text(&format!("✗ 校验错误: {e}"));
                    }
                },
            );
        });
    }

    {
        let rt = runtime.clone();
        let files_c = Rc::clone(&kdl_files);
        let dd_c = file_dd;
        let buf = code_view.buffer();
        let root_cfg = initial.niri_root_config.clone();
        let v_badge = validate_badge;
        let diag = kdl_diag_lbl;

        save_kdl_btn.connect_clicked(move |_| {
            let idx = dd_c.selected() as usize;
            let Some(target_path) = files_c.get(idx).cloned() else {
                return;
            };
            let text = buf
                .text(&buf.start_iter(), &buf.end_iter(), false)
                .to_string();

            if rt.read_only_mode {
                diag.set_text("只读测试模式：跳过落盘写入");
                return;
            }

            let root_p = root_cfg.clone();
            let niri_c = rt.niri.clone();
            let b_done = v_badge.clone();
            let d_done = diag.clone();
            rt.spawn_on_main(
                async move {
                    let res = atomic_write_kdl_validated(&root_p, &target_path, &text).await;
                    if res.is_ok()
                        && let Some(client) = niri_c
                    {
                        let _ = client
                            .action(NiriAction::LoadConfigFile { path: None })
                            .await;
                    }
                    (target_path, res)
                },
                move |(path, res)| match res {
                    Ok(()) => {
                        b_done.set_text("SAVED & VALIDATED");
                        b_done.remove_css_class("nyx-badge-err");
                        b_done.add_css_class("nyx-badge-ok");
                        d_done.set_text(&format!(
                            "✓ 已通过 niri validate -c 原子保存 {} 并通知合成器热重载",
                            path.display()
                        ));
                    }
                    Err(e) => {
                        b_done.set_text("ROLLED BACK");
                        b_done.remove_css_class("nyx-badge-ok");
                        b_done.add_css_class("nyx-badge-err");
                        d_done.set_text(&format!(
                            "✗ 语法校验未通过，已自动无损回滚原文件！详情: {e}"
                        ));
                    }
                },
            );
        });
    }

    // ========================================================================
    // Card 3: Transactional Snapshot Manager (`NiriSnapshotManager`)
    // ========================================================================
    let (snap_card, snap_actions, snap_body) = build_section_card(
        "配置时间点快照与回滚舱",
        "TRANSACTIONAL SNAPSHOT MANAGER",
        Some("一键打包备份整个 niri/**/*.kdl 目录树至 recovery-snapshots/，回滚前自动执行完整性校验"),
    );
    coord.register_card("kdl-snapshots", &scroller, &snap_card);

    let snap_count_badge = gtk4::Label::new(Some(&format!(
        "{} Snapshots",
        initial.snapshots.len()
    )));
    snap_count_badge.add_css_class("nyx-badge");
    snap_actions.append(&snap_count_badge);

    let create_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let snap_label_entry = gtk4::Entry::builder()
        .placeholder_text("输入快照备注标签 (例如: studio-clean-baseline)…")
        .hexpand(true)
        .build();
    snap_label_entry.add_css_class("nyx-omniray-entry");

    let create_snap_btn = gtk4::Button::with_label("+ 创建配置快照");
    create_snap_btn.add_css_class("nyx-action-primary");
    set_pointer(&create_snap_btn);

    create_row.append(&snap_label_entry);
    create_row.append(&create_snap_btn);
    snap_body.append(&create_row);

    let snaps_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    snap_body.append(&snaps_list_box);

    let snap_status_lbl = gtk4::Label::new(Some("快照存储目录: ~/.local/state/selandia-niri/recovery-snapshots/"));
    snap_status_lbl.add_css_class("nyx-caption");
    snap_status_lbl.set_halign(gtk4::Align::Start);
    snap_body.append(&snap_status_lbl);

    page.append(&snap_card);

    type SnapshotRenderer = Rc<dyn Fn(&[ConfigSnapshotMeta])>;
    let render_snapshots: SnapshotRenderer = {
        let rt = runtime.clone();
        let list_box = snaps_list_box.clone();
        let count_b = snap_count_badge;
        let status_l = snap_status_lbl.clone();
        let h_badge = hero_badge;
        let total_chords = initial.keybinds.len();
        let total_kdl = initial.kdl_files.len();

        Rc::new(move |snaps| {
            count_b.set_text(&format!("{} Snapshots", snaps.len()));
            h_badge.set_text(&format!(
                "{total_chords} Chords · {total_kdl} KDL · {} Snaps",
                snaps.len()
            ));
            rebuild_snapshot_rows(&list_box, snaps, &rt, &status_l);
        })
    };

    render_snapshots(&initial.snapshots);

    {
        let rt = runtime.clone();
        let entry_c = snap_label_entry;
        let render_s = Rc::clone(&render_snapshots);
        let status_l = snap_status_lbl;

        create_snap_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let raw_lbl = entry_c.text().trim().to_string();
            let label = if raw_lbl.is_empty() {
                "manual-studio".to_string()
            } else {
                raw_lbl
            };
            entry_c.set_text("");

            let mgr = rt.snapshot_mgr.clone();
            let render_done = Rc::clone(&render_s);
            let status_done = status_l.clone();
            rt.spawn_on_main(
                async move {
                    tokio::task::spawn_blocking(move || {
                        let created = mgr.create_snapshot(&label)?;
                        let list = mgr.list_snapshots()?;
                        Ok::<_, selandia_sys::NiriError>((created, list))
                    })
                    .await
                    .ok()
                },
                move |res_opt| {
                    if let Some(Ok((meta, list))) = res_opt {
                        status_done.set_text(&format!(
                            "✓ 已创建快照 {} (包含 {} 个 .kdl 文件)",
                            meta.id, meta.file_count
                        ));
                        render_done(&list);
                    }
                },
            );
        });
    }

    scroller
}

fn populate_keybind_rows(container: &gtk4::Box, binds: &[&NiriKeybind]) {
    while let Some(c) = container.first_child() {
        container.remove(&c);
    }

    for kb in binds.iter().take(60) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");

        // `<kbd>` modifier + keycap badges
        let chord_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
        chord_box.set_size_request(186, -1);
        for part in kb.chord.split('+').filter(|p| !p.is_empty()) {
            let cap = gtk4::Label::new(Some(part));
            cap.add_css_class("nyx-kbd");
            chord_box.append(&cap);
        }

        let cat_badge = gtk4::Label::new(Some(&kb.category));
        cat_badge.add_css_class("nyx-badge");
        cat_badge.set_valign(gtk4::Align::Center);

        let desc_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        desc_col.set_hexpand(true);

        let primary_txt = kb.title.as_deref().unwrap_or(&kb.action);
        let title_lbl = gtk4::Label::new(Some(primary_txt));
        title_lbl.add_css_class("nyx-nav-title");
        title_lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&title_lbl, 42);

        let src_name = kb
            .source_file
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("binds.kdl");
        let action_sub = gtk4::Label::new(Some(&format!(
            "{}  ({src_name}:{})",
            kb.action, kb.line
        )));
        action_sub.add_css_class("nyx-caption");
        action_sub.add_css_class("nyx-tabular");
        action_sub.set_halign(gtk4::Align::Start);
        configure_ellipsize(&action_sub, 58);

        desc_col.append(&title_lbl);
        desc_col.append(&action_sub);

        row.append(&chord_box);
        row.append(&cat_badge);
        row.append(&desc_col);

        if kb.allow_when_locked {
            let lock_pill = gtk4::Label::new(Some("LOCK-OK"));
            lock_pill.add_css_class("nyx-badge");
            lock_pill.add_css_class("nyx-badge-accent");
            lock_pill.set_valign(gtk4::Align::Center);
            row.append(&lock_pill);
        }

        container.append(&row);
    }
}

fn rebuild_snapshot_rows(
    container: &gtk4::Box,
    snaps: &[ConfigSnapshotMeta],
    rt: &StudioRuntime,
    status_lbl: &gtk4::Label,
) {
    while let Some(c) = container.first_child() {
        container.remove(&c);
    }

    if snaps.is_empty() {
        let empty = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        empty.add_css_class("nyx-subcard");
        let lbl = gtk4::Label::new(Some(
            "尚无已保存的配置快照 — 点击上方【+ 创建配置快照】即可随时留存当前 Niri 配置基线。",
        ));
        lbl.add_css_class("nyx-caption");
        lbl.set_xalign(0.0);
        lbl.set_wrap(true);
        empty.append(&lbl);
        container.append(&empty);
        return;
    }

    for snap in snaps.iter().take(8) {
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        row.add_css_class("nyx-subcard");

        let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        text_col.set_hexpand(true);

        let title = gtk4::Label::new(Some(&format!("{}  ·  {}", snap.label, snap.id)));
        title.add_css_class("nyx-nav-title");
        title.set_halign(gtk4::Align::Start);
        configure_ellipsize(&title, 54);

        let secs = (snap.created_at_ms / 1000) as i64;
        let ts_str = glib::DateTime::from_unix_local(secs)
            .and_then(|dt| dt.format("%Y-%m-%d %H:%M:%S"))
            .map(|g| g.to_string())
            .unwrap_or_else(|_| format!("epoch {}ms", snap.created_at_ms));

        let sub = gtk4::Label::new(Some(&format!(
            "创建时间: {ts_str}  ·  包含 {} 个模块化 KDL 文件",
            snap.file_count
        )));
        sub.add_css_class("nyx-caption");
        sub.add_css_class("nyx-tabular");
        sub.set_halign(gtk4::Align::Start);

        text_col.append(&title);
        text_col.append(&sub);

        let restore_btn = gtk4::Button::with_label("↺ 校验并恢复");
        restore_btn.add_css_class("nyx-pill-btn");
        set_pointer(&restore_btn);

        let snap_id = snap.id.clone();
        let rt_c = rt.clone();
        let status_c = status_lbl.clone();
        restore_btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let mgr = rt_c.snapshot_mgr.clone();
            let id_c = snap_id.clone();
            let niri_c = rt_c.niri.clone();
            let st_done = status_c.clone();
            rt_c.spawn_on_main(
                async move {
                    let count = mgr.restore_snapshot(&id_c).await?;
                    if let Some(client) = niri_c {
                        let _ = client
                            .action(NiriAction::LoadConfigFile { path: None })
                            .await;
                    }
                    Ok::<_, selandia_sys::NiriError>((id_c, count))
                },
                move |res| match res {
                    Ok((id, cnt)) => st_done.set_text(&format!(
                        "✓ 已校验并无损恢复快照 {id}（共覆盖 {cnt} 个 .kdl 文件）"
                    )),
                    Err(e) => st_done.set_text(&format!("✗ 恢复快照失败: {e}")),
                },
            );
        });

        row.append(&text_col);
        row.append(&restore_btn);
        container.append(&row);
    }
}
