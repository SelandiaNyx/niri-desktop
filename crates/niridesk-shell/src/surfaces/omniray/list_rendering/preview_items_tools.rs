//! Omni-Ray right-pane preview dispatcher (`render_preview_pane`) and inline tool previews
//! (`Calc`, `OsAction`, `StudioSetting`, `Emoji`, `Snippet`, `SnippetCmd`, `File`, `Process`).
//!
//! - **Owns**: `render_preview_pane` (delegating `App`/`Clipboard`/`Window` to
//!   `preview_items_media`).
//! - **Does NOT own**: Media/clipboard/window previews (`preview_items_media`) or OKLCH color
//!   swatch drawing (`color_swatches`).

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::StateStore;
use niridesk_sys::apps_and_store::SnippetCommand;
use tokio::sync::mpsc::UnboundedSender;

use super::super::power_modes::{format_rss_human, open_path_detached};
use super::super::query_engine::{BoundedIconCache, OmniItem, TextureLruCache};
use super::color_swatches::{build_color_swatch_widget, format_calc_subtitle_for_locale};
use super::listbox_and_icons::{OmniPreviewCtx, action_footer, make_omni_icon_image};
use super::preview_items_media::{
    render_app_preview, render_clipboard_preview, render_window_preview,
};
use crate::state::{OmniMode, UiEvent, format_bytes_human};
use crate::surfaces::clear_box_children;

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_preview_pane(
    preview_box: &gtk4::Box,
    selected: Option<&OmniItem>,
    store: Option<&StateStore>,
    loaded_payload: Option<&[u8]>,
    mode: OmniMode,
    query_empty: bool,
    locale: UiLocale,
    tex_cache: &Rc<RefCell<TextureLruCache>>,
    app_icons: &BoundedIconCache<gdk4::Texture>,
    tx: &UnboundedSender<UiEvent>,
    ctx: &OmniPreviewCtx,
) {
    clear_box_children(preview_box);

    let Some(item) = selected else {
        let empty_text = if query_empty {
            match mode {
                OmniMode::Calc => tr(
                    locale,
                    "输入算式、单位换算或色值，例如 3840/1.25、#39C5BB",
                    "Type an expression, unit conversion, or color, e.g. 3840/1.25, #39C5BB",
                ),
                OmniMode::Clipboard => {
                    tr(locale, "剪贴板历史为空", "Clipboard history is empty")
                }
                OmniMode::Windows => tr(locale, "没有打开的窗口", "No open windows"),
                OmniMode::Apps => tr(
                    locale,
                    "输入关键词搜索应用与设置，输入 > 打开命令面板，或输入算式即时求值",
                    "Search apps and settings, type > for command palette, or evaluate math",
                ),
            }
        } else {
            tr(
                locale,
                "无匹配条目 · 输入算式或关键词即时检索",
                "No matching items · Type keywords or a math expression",
            )
        };
        let empty = gtk4::Label::new(Some(empty_text));
        empty.add_css_class("nd-caption");
        empty.set_wrap(true);
        empty.set_vexpand(true);
        preview_box.append(&empty);
        return;
    };

    match item {
        OmniItem::App(app) => render_app_preview(preview_box, app, locale, app_icons, tx),
        OmniItem::Clipboard(clip) => render_clipboard_preview(
            preview_box,
            clip,
            store,
            loaded_payload,
            locale,
            tex_cache,
            tx,
            ctx,
        ),
        OmniItem::Window(win) => render_window_preview(preview_box, win, locale, tx),
        OmniItem::Calc(res) => {
            let big = gtk4::Label::new(Some(&res.primary_output));
            big.add_css_class("nd-headline");
            big.add_css_class("nd-tabular");
            big.set_halign(gtk4::Align::Start);
            preview_box.append(&big);

            let sub_text = format_calc_subtitle_for_locale(res, locale);
            let sub = gtk4::Label::new(Some(&sub_text));
            sub.add_css_class("nd-code-preview");
            sub.set_wrap(true);
            sub.set_xalign(0.0);
            preview_box.append(&sub);

            if let Some(ref sw) = res.color {
                let sw_sub = match locale {
                    UiLocale::ZhCn => format!("sRGB {}, {}, {}", sw.r, sw.g, sw.b),
                    UiLocale::EnUs => sw.oklch_summary.clone(),
                };
                preview_box.append(&build_color_swatch_widget(sw, &sw_sub, locale, tx));
            }

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let copy_btn = gtk4::Button::with_label(tr(
                locale,
                "复制计算结果 (Enter)",
                "Copy Result (Enter)",
            ));
            let out_txt = res.primary_output.clone();
            let toast_lbl = match locale {
                UiLocale::ZhCn => format!("已复制 {}", res.primary_output),
                UiLocale::EnUs => format!("Copied {}", res.primary_output),
            };
            let tx_c = tx.clone();
            copy_btn.connect_clicked(move |_| {
                let _ = tx_c.send(UiEvent::CopyTextAndClose {
                    text: out_txt.clone(),
                    label: toast_lbl.clone(),
                });
            });
            preview_box.append(&action_footer(&copy_btn, None));
        }
        OmniItem::OsAction(action, live_badge) => {
            let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            let icon = make_omni_icon_image(action.icon_name, 36, app_icons);
            let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            let title = gtk4::Label::new(Some(action.title(locale)));
            title.add_css_class("nd-headline");
            title.set_halign(gtk4::Align::Start);
            title.set_ellipsize(pango::EllipsizeMode::End);
            let sub_text = match live_badge {
                Some(state_txt) => format!("{} · {state_txt}", action.badge(locale)),
                None => action.badge(locale).to_string(),
            };
            let sub = gtk4::Label::new(Some(&sub_text));
            sub.add_css_class("nd-overline");
            sub.set_halign(gtk4::Align::Start);
            col.append(&title);
            col.append(&sub);
            hdr.append(&icon);
            hdr.append(&col);
            preview_box.append(&hdr);

            let desc = gtk4::Label::new(Some(action.subtitle(locale)));
            desc.add_css_class("nd-caption");
            desc.set_wrap(true);
            desc.set_halign(gtk4::Align::Start);
            preview_box.append(&desc);

            let meta_txt = match (action.shortcut_hint, live_badge, locale) {
                (Some(chord), Some(st), UiLocale::ZhCn) => {
                    format!("当前状态：{st}\n全局快捷键：{chord}\n执行路径：即时桌面指令总线")
                }
                (None, Some(st), UiLocale::ZhCn) => {
                    format!("当前状态：{st}\n执行路径：即时桌面指令总线")
                }
                (Some(chord), None, UiLocale::ZhCn) => {
                    format!("全局快捷键：{chord}\n执行路径：即时桌面指令总线")
                }
                (None, None, UiLocale::ZhCn) => "执行路径：即时桌面指令总线".to_string(),
                (Some(chord), Some(st), UiLocale::EnUs) => {
                    format!("Live State: {st}\nShortcut: {chord}\nExecution: Instant Shell Command Bus")
                }
                (None, Some(st), UiLocale::EnUs) => {
                    format!("Live State: {st}\nExecution: Instant Shell Command Bus")
                }
                (Some(chord), None, UiLocale::EnUs) => {
                    format!("Shortcut: {chord}\nExecution: Instant Shell Command Bus")
                }
                (None, None, UiLocale::EnUs) => "Execution: Instant Shell Command Bus".to_string(),
            };
            let meta = gtk4::Label::new(Some(&meta_txt));
            meta.add_css_class("nd-code-preview");
            meta.set_xalign(0.0);
            meta.set_wrap(true);
            preview_box.append(&meta);

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let run_btn =
                gtk4::Button::with_label(tr(locale, "立即执行 (Enter)", "Execute Action (Enter)"));
            run_btn.set_tooltip_text(Some(tr(
                locale,
                "点击或按 Enter 立即执行此快捷动作",
                "Click or press Enter to run this command action",
            )));
            let ev = action.to_ui_event(locale, ctx.current_rail_style);
            let tx_c = tx.clone();
            run_btn.connect_clicked(move |_| {
                let _ = tx_c.send(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close,
                });
                let _ = tx_c.send(ev.clone());
            });
            preview_box.append(&action_footer(&run_btn, None));
        }
        OmniItem::StudioSetting(setting) => {
            let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            let icon = make_omni_icon_image(setting.icon_name, 36, app_icons);
            let col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            let title = gtk4::Label::new(Some(setting.title(locale)));
            title.add_css_class("nd-headline");
            title.set_halign(gtk4::Align::Start);
            title.set_ellipsize(pango::EllipsizeMode::End);
            let sub = gtk4::Label::new(Some(setting.badge(locale)));
            sub.add_css_class("nd-overline");
            sub.set_halign(gtk4::Align::Start);
            col.append(&title);
            col.append(&sub);
            hdr.append(&icon);
            hdr.append(&col);
            preview_box.append(&hdr);

            let desc = gtk4::Label::new(Some(setting.subtitle(locale)));
            desc.add_css_class("nd-caption");
            desc.set_wrap(true);
            desc.set_halign(gtk4::Align::Start);
            preview_box.append(&desc);

            let route_txt = match locale {
                UiLocale::ZhCn => format!(
                    "所属设置域：{}\n直达行为：聚焦 Studio、自动切换子标签并高亮目标卡片",
                    setting.tab.label(UiLocale::ZhCn)
                ),
                UiLocale::EnUs => format!(
                    "Domain: {}\nTarget Card: {} ({})\nAction: Focus Studio, reveal subtab, scroll & highlight",
                    setting.tab.label(UiLocale::EnUs),
                    setting.card_id,
                    setting.tab.as_slug(),
                ),
            };
            let route = gtk4::Label::new(Some(&route_txt));
            route.add_css_class("nd-code-preview");
            route.set_xalign(0.0);
            route.set_wrap(true);
            preview_box.append(&route);

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let open_btn = gtk4::Button::with_label(tr(
                locale,
                "直达 Studio 设置卡片 (Enter)",
                "Open in Studio (Enter)",
            ));
            open_btn.set_tooltip_text(Some(tr(
                locale,
                "点击或按 Enter 打开 Studio 并高亮此设置卡片",
                "Click or press Enter to open and highlight this Studio card",
            )));
            let target_tab = setting.tab;
            let target_card = setting.card_id;
            let tx_c = tx.clone();
            open_btn.connect_clicked(move |_| {
                let _ = tx_c.send(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close,
                });
                let _ = tx_c.send(UiEvent::OpenStudioCard {
                    tab: target_tab,
                    card_id: target_card.to_string(),
                });
            });
            preview_box.append(&action_footer(&open_btn, None));
        }
        OmniItem::Emoji(entry) => {
            let big = gtk4::Label::new(Some(entry.glyph));
            big.add_css_class("nd-headline");
            big.add_css_class("nd-user-content");
            big.set_halign(gtk4::Align::Start);
            big.set_margin_top(6);
            preview_box.append(&big);

            let name = match locale {
                UiLocale::ZhCn => entry.name_zh,
                UiLocale::EnUs => entry.name_en,
            };
            let cat = match locale {
                UiLocale::ZhCn => entry.category.label_zh(),
                UiLocale::EnUs => entry.category.label_en(),
            };
            let title = gtk4::Label::new(Some(name));
            title.add_css_class("nd-headline");
            title.set_halign(gtk4::Align::Start);
            preview_box.append(&title);

            let meta = gtk4::Label::new(Some(&match locale {
                UiLocale::ZhCn => format!("分类：{cat}\n提示：按回车立即复制到剪贴板"),
                UiLocale::EnUs => format!("Category: {cat}\nKeywords: {}", entry.keywords),
            }));
            meta.add_css_class("nd-code-preview");
            meta.set_xalign(0.0);
            meta.set_wrap(true);
            preview_box.append(&meta);

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let copy_btn =
                gtk4::Button::with_label(tr(locale, "复制符号 (Enter)", "Copy Glyph (Enter)"));
            let glyph = entry.glyph.to_string();
            let toast_lbl = match locale {
                UiLocale::ZhCn => format!("已复制 {glyph}"),
                UiLocale::EnUs => format!("Copied {glyph}"),
            };
            let tx_c = tx.clone();
            copy_btn.connect_clicked(move |_| {
                let _ = tx_c.send(UiEvent::CopyTextAndClose {
                    text: glyph.clone(),
                    label: toast_lbl.clone(),
                });
            });
            preview_box.append(&action_footer(&copy_btn, None));
        }
        OmniItem::Snippet(snip) => {
            let hdr = gtk4::Label::new(Some(&format!(";{}", snip.key)));
            hdr.add_css_class("nd-headline");
            hdr.add_css_class("nd-user-content");
            hdr.set_halign(gtk4::Align::Start);
            preview_box.append(&hdr);

            let body = gtk4::Label::new(Some(&snip.text));
            body.add_css_class("nd-code-preview");
            body.add_css_class("nd-user-content");
            body.set_xalign(0.0);
            body.set_wrap(true);
            body.set_vexpand(true);
            preview_box.append(&body);

            let hint = gtk4::Label::new(Some(tr(
                locale,
                "支持动态占位符：日期、时间、日期时间与剪贴板。新增请用 ;+ 键 = 内容，删除请用 ;- 键",
                "Placeholders: {{date}}, {{time}}, {{datetime}}, {{clipboard}}. Add: ;+ key = text · Remove: ;- key",
            )));
            hint.add_css_class("nd-caption");
            hint.set_wrap(true);
            hint.set_halign(gtk4::Align::Start);
            preview_box.append(&hint);

            let copy_btn = gtk4::Button::with_label(tr(
                locale,
                "展开并复制 (Enter)",
                "Expand & Copy (Enter)",
            ));
            let key_c = snip.key.clone();
            let text_c = snip.text.clone();
            let on_copy = Rc::clone(&ctx.on_snippet_copy);
            copy_btn.connect_clicked(move |_| {
                on_copy(key_c.clone(), text_c.clone());
            });
            preview_box.append(&action_footer(&copy_btn, None));
        }
        OmniItem::SnippetCmd(cmd) => {
            let (title_str, detail_str, btn_lbl) = match (cmd, locale) {
                (SnippetCommand::Add { key, text }, UiLocale::ZhCn) => (
                    format!("新增或更新片段：{key}"),
                    text.clone(),
                    "立即保存 (Enter)",
                ),
                (SnippetCommand::Add { key, text }, UiLocale::EnUs) => (
                    format!("Save Snippet: {key}"),
                    text.clone(),
                    "Save Snippet (Enter)",
                ),
                (SnippetCommand::Remove { key }, UiLocale::ZhCn) => (
                    format!("删除片段：{key}"),
                    "将从本地配置原子移除此片段条目".to_string(),
                    "确认删除 (Enter)",
                ),
                (SnippetCommand::Remove { key }, UiLocale::EnUs) => (
                    format!("Remove Snippet: {key}"),
                    "Atomically remove this entry from snippets.json".to_string(),
                    "Remove (Enter)",
                ),
            };
            let title = gtk4::Label::new(Some(&title_str));
            title.add_css_class("nd-headline");
            title.add_css_class("nd-user-content");
            title.set_halign(gtk4::Align::Start);
            preview_box.append(&title);

            let detail = gtk4::Label::new(Some(&detail_str));
            detail.add_css_class("nd-code-preview");
            detail.add_css_class("nd-user-content");
            detail.set_xalign(0.0);
            detail.set_wrap(true);
            preview_box.append(&detail);

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let run_btn = gtk4::Button::with_label(btn_lbl);
            if matches!(cmd, SnippetCommand::Remove { .. }) {
                run_btn.add_css_class("destructive");
            }
            let cmd_c = cmd.clone();
            let on_cmd = Rc::clone(&ctx.on_snippet_cmd);
            run_btn.connect_clicked(move |_| {
                on_cmd(cmd_c.clone());
            });
            preview_box.append(&action_footer(&run_btn, None));
        }
        OmniItem::File(file) => {
            let title = gtk4::Label::new(Some(&file.name));
            title.add_css_class("nd-headline");
            title.add_css_class("nd-user-content");
            title.set_halign(gtk4::Align::Start);
            title.set_ellipsize(pango::EllipsizeMode::End);
            preview_box.append(&title);

            let info_txt = match locale {
                UiLocale::ZhCn => {
                    if file.is_dir {
                        format!("类型：目录\n相对路径：{}", file.rel_display)
                    } else {
                        format!(
                            "类型：文件\n大小：{}\n相对路径：{}",
                            format_bytes_human(file.size_bytes as usize),
                            file.rel_display
                        )
                    }
                }
                UiLocale::EnUs => {
                    if file.is_dir {
                        format!("Type: Directory\nPath: ~/{}", file.rel_display)
                    } else {
                        format!(
                            "Type: File\nSize: {}\nPath: ~/{}",
                            format_bytes_human(file.size_bytes as usize),
                            file.rel_display
                        )
                    }
                }
            };
            let info = gtk4::Label::new(Some(&info_txt));
            info.add_css_class("nd-code-preview");
            info.add_css_class("nd-user-content");
            info.set_xalign(0.0);
            info.set_wrap(true);
            preview_box.append(&info);

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let open_btn =
                gtk4::Button::with_label(tr(locale, "打开 (Enter)", "Open (Enter)"));
            let path_open = file.path.clone();
            let tx_open = tx.clone();
            open_btn.connect_clicked(move |_| {
                let _ = tx_open.send(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close,
                });
                open_path_detached(path_open.clone());
            });

            let copy_btn = gtk4::Button::with_label(tr(
                locale,
                "复制路径 (Shift+Enter)",
                "Copy Path (Shift+Enter)",
            ));
            let path_str = file.path.to_string_lossy().into_owned();
            let toast_lbl = match locale {
                UiLocale::ZhCn => format!("已复制路径 {}", file.name),
                UiLocale::EnUs => format!("Copied path {}", file.name),
            };
            let tx_cp = tx.clone();
            copy_btn.connect_clicked(move |_| {
                let _ = tx_cp.send(UiEvent::CopyTextAndClose {
                    text: path_str.clone(),
                    label: toast_lbl.clone(),
                });
            });
            preview_box.append(&action_footer(&open_btn, Some(&copy_btn)));
        }
        OmniItem::Process(proc) => {
            let armed = ctx.sigkill_armed_pid == Some(proc.pid);
            let title = gtk4::Label::new(Some(&proc.name));
            title.add_css_class("nd-headline");
            title.add_css_class("nd-user-content");
            title.set_halign(gtk4::Align::Start);
            title.set_ellipsize(pango::EllipsizeMode::End);
            preview_box.append(&title);

            let rss_str = format_rss_human(proc.rss_kib);
            let info_txt = match locale {
                UiLocale::ZhCn => format!(
                    "进程号：{}\n常驻内存：{rss_str}\n运行状态：{}\n命令行：{}",
                    proc.pid,
                    proc.state,
                    if proc.cmdline.is_empty() {
                        "-"
                    } else {
                        &proc.cmdline
                    }
                ),
                UiLocale::EnUs => format!(
                    "PID: {}\nRSS: {rss_str}\nState: {}\nCommand: {}",
                    proc.pid,
                    proc.state,
                    if proc.cmdline.is_empty() {
                        "-"
                    } else {
                        &proc.cmdline
                    }
                ),
            };
            let info = gtk4::Label::new(Some(&info_txt));
            info.add_css_class("nd-code-preview");
            info.add_css_class("nd-user-content");
            info.set_xalign(0.0);
            info.set_wrap(true);
            info.set_wrap_mode(pango::WrapMode::WordChar);
            preview_box.append(&info);

            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_vexpand(true);
            preview_box.append(&spacer);

            let term_btn = gtk4::Button::with_label(tr(
                locale,
                "礼貌结束 (Enter)",
                "Terminate (Enter)",
            ));
            let pid_t = proc.pid;
            let name_t = proc.name.clone();
            let on_term = Rc::clone(&ctx.on_process_signal);
            term_btn.connect_clicked(move |_| {
                on_term(pid_t, name_t.clone(), false);
            });

            let kill_btn = gtk4::Button::with_label(if armed {
                tr(locale, "再次确认强制终止", "Confirm Force Kill")
            } else {
                tr(locale, "强制终止 (Shift+Enter)", "Force Kill (Shift+Enter)")
            });
            kill_btn.add_css_class("destructive");
            let pid_k = proc.pid;
            let name_k = proc.name.clone();
            let on_kill = Rc::clone(&ctx.on_process_signal);
            kill_btn.connect_clicked(move |_| {
                on_kill(pid_k, name_k.clone(), true);
            });
            preview_box.append(&action_footer(&term_btn, Some(&kill_btn)));
        }
    }
}
