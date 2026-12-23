//! Formatting helpers (`nice`, affinity presets, FD pills, socket state badges) and
//! async `/proc/<pid>` detail + Disk I/O + FD + TCP/UDP socket inspector loader.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    CpuTopologyInfo, OpenFdBreakdown, ProcessDetailInfo, ProcessFdAccess, ProcessIoAccess,
    ProcessResourceInspection, SocketState, inspect_process_detail, inspect_process_resources, parse_linux_cpulist,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, clear_box_children, configure_ellipsize, set_badge_state, set_pill_active,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

pub(super) struct PopoverInspectWidgets<'a> {
    pub(super) rt: &'a StudioRuntime,
    pub(super) coord: &'a DomainCoordinator,
    pub(super) root: &'a gtk4::Box,
    pub(super) detail_badge: &'a gtk4::Label,
    pub(super) sub_lbl: &'a gtk4::Label,
    pub(super) pid_val: &'a gtk4::Label,
    pub(super) ppid_val: &'a gtk4::Label,
    pub(super) threads_val: &'a gtk4::Label,
    pub(super) nice_val: &'a gtk4::Label,
    pub(super) state_val: &'a gtk4::Label,
    pub(super) rss_val: &'a gtk4::Label,
    pub(super) cpus_val: &'a gtk4::Label,
    pub(super) cgroup_val: &'a gtk4::Label,
    pub(super) io_fd_badge: &'a gtk4::Label,
    pub(super) disk_io_val: &'a gtk4::Label,
    pub(super) char_io_val: &'a gtk4::Label,
    pub(super) fd_flow: &'a gtk4::FlowBox,
    pub(super) dev_paths_lbl: &'a gtk4::Label,
    pub(super) io_fd_note_lbl: &'a gtk4::Label,
    pub(super) sock_badge: &'a gtk4::Label,
    pub(super) sock_list_box: &'a gtk4::Box,
    pub(super) prio_btns: &'a Rc<RefCell<Vec<(i32, gtk4::Button)>>>,
    pub(super) aff_btns: &'a AffinityPresetButtons,
    pub(super) pause_btn: &'a gtk4::Button,
    pub(super) resume_btn: &'a gtk4::Button,
    pub(super) target_pid: i32,
    pub(super) loc: UiLocale,
}

pub(super) fn format_nice_value(nice: i32) -> String {
    if nice > 0 {
        format!("+{nice}")
    } else {
        nice.to_string()
    }
}

pub(super) fn process_priority_presets(locale: UiLocale) -> [(i32, &'static str); 4] {
    [
        (-5, tr(locale, "高优先 (-5)", "High (-5)")),
        (0, tr(locale, "标准 (0)", "Normal (0)")),
        (10, tr(locale, "后台 (+10)", "Background (+10)")),
        (19, tr(locale, "极低 (+19)", "Idle (+19)")),
    ]
}

pub(in crate::domains::performance_gaming) fn build_process_affinity_presets(
    topo: &CpuTopologyInfo,
    locale: UiLocale,
) -> Vec<(String, Vec<u32>)> {
    let mut presets = Vec::new();
    if !topo.all_online_ids.is_empty() {
        presets.push((
            tr(locale, "全部核心", "All Cores").to_string(),
            topo.all_online_ids.clone(),
        ));
    }
    if topo.is_hybrid && !topo.p_core_ids.is_empty() {
        presets.push((
            tr(locale, "仅 P 核", "P-Cores").to_string(),
            topo.p_core_ids.clone(),
        ));
    }
    if topo.is_hybrid && !topo.e_core_ids.is_empty() {
        presets.push((
            tr(locale, "仅 E 核", "E-Cores").to_string(),
            topo.e_core_ids.clone(),
        ));
    }
    if topo.has_smt {
        let phys = topo.physical_core_ids();
        if !phys.is_empty() && phys != topo.all_online_ids {
            presets.push((tr(locale, "物理核", "Physical").to_string(), phys));
        }
        if topo.is_hybrid && !topo.p_core_ids.is_empty() {
            let p_ht = topo.p_cores_with_ht_ids();
            if p_ht != topo.p_core_ids && p_ht != topo.all_online_ids {
                presets.push((tr(locale, "P 核 + 超线程", "P + HT").to_string(), p_ht));
            }
        }
    }
    presets
}

pub(super) fn make_detail_kv_labels(
    key_text: &str,
    value_tabular: bool,
    user_content: bool,
) -> (gtk4::Label, gtk4::Label) {
    let k = gtk4::Label::new(Some(key_text));
    k.add_css_class("nd-caption");
    k.set_halign(gtk4::Align::Start);

    let v = gtk4::Label::new(Some("—"));
    v.add_css_class("nd-caption");
    if value_tabular {
        v.add_css_class("nd-tabular");
    }
    if user_content {
        v.add_css_class("nd-user-content");
    }
    v.set_halign(gtk4::Align::Start);
    v.set_hexpand(true);
    (k, v)
}

pub(super) fn format_socket_state_badge(state: SocketState, locale: UiLocale) -> (&'static str, BadgeKind) {
    match state {
        SocketState::Listen => (tr(locale, "监听中", "LISTEN"), BadgeKind::Accent),
        SocketState::Bound => (tr(locale, "已绑定", "BOUND"), BadgeKind::Accent),
        SocketState::Established => (tr(locale, "已连接", "ESTABLISHED"), BadgeKind::Ok),
        SocketState::SynSent => (tr(locale, "请求中", "SYN_SENT"), BadgeKind::Warn),
        SocketState::SynRecv => (tr(locale, "握手中", "SYN_RECV"), BadgeKind::Warn),
        SocketState::TimeWait => (tr(locale, "等待释放", "TIME_WAIT"), BadgeKind::Neutral),
        SocketState::CloseWait => (tr(locale, "等待关闭", "CLOSE_WAIT"), BadgeKind::Warn),
        SocketState::FinWait1 | SocketState::FinWait2 | SocketState::Closing | SocketState::LastAck => {
            (tr(locale, "关闭中", "CLOSING"), BadgeKind::Neutral)
        }
        SocketState::Close | SocketState::Unknown(_) => {
            (tr(locale, "已关闭", "CLOSED"), BadgeKind::Neutral)
        }
    }
}

pub(super) fn format_fd_breakdown_pills(b: &OpenFdBreakdown, locale: UiLocale) -> Vec<String> {
    let mut pills = vec![
        format!("{}: {}", tr(locale, "常规文件", "Files"), b.regular_files),
        format!("{}: {}", tr(locale, "管道", "Pipes"), b.pipes),
        format!("{}: {}", tr(locale, "套接字", "Sockets"), b.sockets),
        if b.epoll_count > 0 || b.eventfd_count > 0 {
            match locale {
                UiLocale::ZhCn => format!(
                    "匿名句柄: {}（轮询 {} / 事件 {}）",
                    b.anon_inodes, b.epoll_count, b.eventfd_count
                ),
                UiLocale::EnUs => format!(
                    "Anon: {} (epoll {} / eventfd {})",
                    b.anon_inodes, b.epoll_count, b.eventfd_count
                ),
            }
        } else {
            format!("{}: {}", tr(locale, "匿名句柄", "Anon"), b.anon_inodes)
        },
        format!("{}: {}", tr(locale, "设备", "Devices"), b.devices),
    ];
    if b.other > 0 {
        pills.push(format!("{}: {}", tr(locale, "其他", "Other"), b.other));
    }
    pills
}

pub(super) type AffinityPresetButtons = Rc<RefCell<Vec<(String, Vec<u32>, gtk4::Button)>>>;

#[allow(clippy::too_many_arguments)]
pub(super) fn build_reload_detail_fn(w: PopoverInspectWidgets<'_>) -> Rc<dyn Fn()> {
    let rt_c = w.rt.clone();
    let coord_c = w.coord.clone();
    let root_w = w.root.downgrade();
    let badge_w = w.detail_badge.clone();
    let sub_w = w.sub_lbl.clone();
    let pid_w = w.pid_val.clone();
    let ppid_w = w.ppid_val.clone();
    let thr_w = w.threads_val.clone();
    let nice_w = w.nice_val.clone();
    let st_w = w.state_val.clone();
    let rss_w = w.rss_val.clone();
    let cpus_w = w.cpus_val.clone();
    let cg_w = w.cgroup_val.clone();
    let io_fd_badge_w = w.io_fd_badge.clone();
    let disk_io_w = w.disk_io_val.clone();
    let char_io_w = w.char_io_val.clone();
    let fd_flow_w = w.fd_flow.clone();
    let dev_paths_w = w.dev_paths_lbl.clone();
    let io_fd_note_w = w.io_fd_note_lbl.clone();
    let sock_cnt_w = w.sock_badge.clone();
    let sock_list_w = w.sock_list_box.clone();
    let prio_b = Rc::clone(w.prio_btns);
    let aff_b = Rc::clone(w.aff_btns);
    let pause_w = w.pause_btn.clone();
    let resume_w = w.resume_btn.clone();
    let target_pid = w.target_pid;
    let loc = w.loc;

    let reload_detail: Rc<dyn Fn()> = {
        Rc::new(move || {
            set_badge_state(&badge_w, BadgeKind::Neutral, tr(loc, "读取中…", "Loading..."));
            set_badge_state(
                &io_fd_badge_w,
                BadgeKind::Neutral,
                tr(loc, "读取中…", "Loading..."),
            );
            let root_chk = root_w.clone();
            let badge_fin = badge_w.clone();
            let sub_fin = sub_w.clone();
            let pid_fin = pid_w.clone();
            let ppid_fin = ppid_w.clone();
            let thr_fin = thr_w.clone();
            let nice_fin = nice_w.clone();
            let st_fin = st_w.clone();
            let rss_fin = rss_w.clone();
            let cpus_fin = cpus_w.clone();
            let cg_fin = cg_w.clone();
            let io_fd_badge_fin = io_fd_badge_w.clone();
            let disk_io_fin = disk_io_w.clone();
            let char_io_fin = char_io_w.clone();
            let fd_flow_fin = fd_flow_w.clone();
            let dev_paths_fin = dev_paths_w.clone();
            let io_fd_note_fin = io_fd_note_w.clone();
            let sock_cnt_fin = sock_cnt_w.clone();
            let sock_list_fin = sock_list_w.clone();
            let prio_fin = Rc::clone(&prio_b);
            let aff_fin = Rc::clone(&aff_b);
            let pause_fin = pause_w.clone();
            let resume_fin = resume_w.clone();

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::task::spawn_blocking(move || {
                        let detail =
                            inspect_process_detail(target_pid).map_err(|e| e.to_string());
                        let resources = inspect_process_resources(target_pid);
                        (detail, resources)
                    })
                    .await
                    .map_err(|e| e.to_string())
                },
                move |joined: Result<(Result<ProcessDetailInfo, String>, ProcessResourceInspection), String>| {
                    if root_chk.upgrade().is_none() {
                        return;
                    }
                    let (res, resources) = match joined {
                        Ok(pair) => pair,
                        Err(err) => (
                            Err(err),
                            ProcessResourceInspection {
                                pid: target_pid,
                                io: ProcessIoAccess::NotFound,
                                fds: ProcessFdAccess::NotFound,
                            },
                        ),
                    };

                    match res {
                        Ok(info) => {
                            let is_stopped = info.state.trim_start().starts_with(['T', 't']);
                            if is_stopped {
                                set_badge_state(
                                    &badge_fin,
                                    BadgeKind::Warn,
                                    tr(loc, "已暂停", "Paused"),
                                );
                            } else {
                                set_badge_state(
                                    &badge_fin,
                                    BadgeKind::Ok,
                                    tr(loc, "运行中", "Active"),
                                );
                            }
                            set_pill_active(&pause_fin, is_stopped);
                            set_pill_active(&resume_fin, false);

                            if let Some(ref exe) = info.exe_path
                                && !exe.trim().is_empty()
                            {
                                sub_fin.set_text(exe);
                                sub_fin.set_tooltip_text(Some(exe));
                            } else if !info.cmdline.trim().is_empty() {
                                sub_fin.set_text(&info.cmdline);
                                sub_fin.set_tooltip_text(Some(&info.cmdline));
                            }

                            pid_fin.set_text(&info.pid.to_string());
                            ppid_fin.set_text(&info.ppid.to_string());
                            thr_fin.set_text(&info.threads.to_string());
                            nice_fin.set_text(&format_nice_value(info.nice));
                            st_fin.set_text(&info.state);
                            rss_fin.set_text(&format_bytes_compact(info.vm_rss_kib * 1024));

                            let cpus_txt = if info.cpus_allowed_list.is_empty() {
                                "—"
                            } else {
                                &info.cpus_allowed_list
                            };
                            cpus_fin.set_text(cpus_txt);
                            cpus_fin.set_tooltip_text(Some(cpus_txt));

                            let cg_txt = if info.cgroup_path.is_empty() {
                                "—"
                            } else {
                                &info.cgroup_path
                            };
                            cg_fin.set_text(cg_txt);
                            cg_fin.set_tooltip_text(Some(cg_txt));

                            for (preset_nice, b) in prio_fin.borrow().iter() {
                                set_pill_active(b, *preset_nice == info.nice);
                            }
                            let cur_cpus = parse_linux_cpulist(&info.cpus_allowed_list);
                            for (_, preset_cpus, b) in aff_fin.borrow().iter() {
                                set_pill_active(b, !cur_cpus.is_empty() && cur_cpus == *preset_cpus);
                            }
                        }
                        Err(err) => {
                            set_badge_state(
                                &badge_fin,
                                BadgeKind::Err,
                                tr(loc, "不可用", "Unavailable"),
                            );
                            st_fin.set_text(&err);
                        }
                    }

                    // Populate Per-Process Disk I/O, Open FD Breakdown & Active TCP/UDP Sockets
                    match &resources.io {
                        ProcessIoAccess::Available(io) => {
                            disk_io_fin.set_text(&format!(
                                "{} / {}",
                                format_bytes_compact(io.read_bytes),
                                format_bytes_compact(io.write_bytes)
                            ));
                            char_io_fin.set_text(&format!(
                                "{} / {}",
                                format_bytes_compact(io.rchar),
                                format_bytes_compact(io.wchar)
                            ));
                        }
                        ProcessIoAccess::PermissionDenied => {
                            disk_io_fin.set_text(tr(loc, "权限受限", "Restricted"));
                            char_io_fin.set_text(tr(loc, "权限受限", "Restricted"));
                        }
                        ProcessIoAccess::NotFound => {
                            disk_io_fin.set_text("—");
                            char_io_fin.set_text("—");
                        }
                    }

                    while let Some(child) = fd_flow_fin.first_child() {
                        fd_flow_fin.remove(&child);
                    }
                    clear_box_children(&sock_list_fin);

                    match &resources.fds {
                        ProcessFdAccess::Available(breakdown) => {
                            let badge_txt = if breakdown.truncated {
                                match loc {
                                    UiLocale::ZhCn => format!("{}+ 项 FD", breakdown.scanned_total),
                                    UiLocale::EnUs => format!("{}+ FDs", breakdown.scanned_total),
                                }
                            } else {
                                match loc {
                                    UiLocale::ZhCn => format!("{} 项 FD", breakdown.scanned_total),
                                    UiLocale::EnUs => format!("{} FDs", breakdown.scanned_total),
                                }
                            };
                            set_badge_state(&io_fd_badge_fin, BadgeKind::Ok, &badge_txt);

                            for pill_txt in format_fd_breakdown_pills(breakdown, loc) {
                                let p = gtk4::Label::new(Some(&pill_txt));
                                p.add_css_class("nd-badge");
                                p.add_css_class("nd-tabular");
                                fd_flow_fin.insert(&p, -1);
                                if let Some(child) = fd_flow_fin.last_child() {
                                    child.set_focusable(false);
                                }
                            }

                            if breakdown.device_paths.is_empty() {
                                dev_paths_fin.set_visible(false);
                            } else {
                                let joined = breakdown
                                    .device_paths
                                    .iter()
                                    .take(6)
                                    .cloned()
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                dev_paths_fin.set_text(&joined);
                                dev_paths_fin.set_tooltip_text(Some(&breakdown.device_paths.join("\n")));
                                dev_paths_fin.set_visible(true);
                            }

                            if matches!(resources.io, ProcessIoAccess::PermissionDenied) {
                                io_fd_note_fin.set_text(tr(
                                    loc,
                                    "系统特权进程限制读取精确磁盘字节计数。",
                                    "Privilege boundary restricts exact disk byte counters.",
                                ));
                                io_fd_note_fin.set_visible(true);
                            } else {
                                io_fd_note_fin.set_visible(false);
                            }

                            sock_cnt_fin.set_text(&breakdown.resolved_sockets.len().to_string());
                            if breakdown.resolved_sockets.is_empty() {
                                let empty_txt = if breakdown.sockets > 0 {
                                    match loc {
                                        UiLocale::ZhCn => format!(
                                            "无活跃 TCP / UDP 套接字（含 {} 个本地进程间套接字）",
                                            breakdown.sockets
                                        ),
                                        UiLocale::EnUs => format!(
                                            "No active TCP / UDP sockets ({} local/Unix sockets)",
                                            breakdown.sockets
                                        ),
                                    }
                                } else {
                                    tr(
                                        loc,
                                        "无活跃 TCP / UDP 套接字",
                                        "No active TCP / UDP sockets",
                                    )
                                    .to_string()
                                };
                                let empty_lbl = gtk4::Label::new(Some(&empty_txt));
                                empty_lbl.add_css_class("nd-caption");
                                empty_lbl.set_halign(gtk4::Align::Start);
                                sock_list_fin.append(&empty_lbl);
                            } else {
                                for sock in &breakdown.resolved_sockets {
                                    let srow = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);

                                    let proto_b = gtk4::Label::new(Some(sock.protocol.as_badge()));
                                    proto_b.add_css_class("nd-badge");
                                    proto_b.add_css_class("nd-tabular");

                                    let (st_txt, st_kind) = format_socket_state_badge(sock.state, loc);
                                    let state_b = gtk4::Label::new(Some(st_txt));
                                    set_badge_state(&state_b, st_kind, st_txt);

                                    let endpoint_txt = if matches!(
                                        sock.state,
                                        SocketState::Listen | SocketState::Bound
                                    ) {
                                        sock.local_endpoint.clone()
                                    } else {
                                        format!("{} -> {}", sock.local_endpoint, sock.remote_endpoint)
                                    };
                                    let ep_lbl = gtk4::Label::new(Some(&endpoint_txt));
                                    ep_lbl.add_css_class("nd-caption");
                                    ep_lbl.add_css_class("nd-tabular");
                                    ep_lbl.add_css_class("nd-user-content");
                                    ep_lbl.set_halign(gtk4::Align::Start);
                                    ep_lbl.set_hexpand(true);
                                    configure_ellipsize(&ep_lbl, 40);
                                    ep_lbl.set_tooltip_text(Some(&endpoint_txt));

                                    srow.append(&proto_b);
                                    srow.append(&state_b);
                                    srow.append(&ep_lbl);
                                    sock_list_fin.append(&srow);
                                }
                            }
                        }
                        ProcessFdAccess::PermissionDenied => {
                            set_badge_state(
                                &io_fd_badge_fin,
                                BadgeKind::Neutral,
                                tr(loc, "权限边界", "Restricted"),
                            );
                            dev_paths_fin.set_visible(false);
                            io_fd_note_fin.set_text(tr(
                                loc,
                                "系统特权进程（非当前用户所有）：内核限制未提权读取磁盘读写计数与 FD 句柄，已安全降级。",
                                "Privileged process: kernel denies unprivileged access to /proc/<pid>/io and fd (graceful read-only boundary).",
                            ));
                            io_fd_note_fin.set_visible(true);

                            sock_cnt_fin.set_text("—");
                            let perm_lbl = gtk4::Label::new(Some(tr(
                                loc,
                                "需对应用户或管理员权限才可枚举该进程套接字句柄。",
                                "Owner or elevated privileges required to enumerate sockets for this process.",
                            )));
                            perm_lbl.add_css_class("nd-caption");
                            perm_lbl.set_halign(gtk4::Align::Start);
                            perm_lbl.set_xalign(0.0);
                            perm_lbl.set_wrap(true);
                            sock_list_fin.append(&perm_lbl);
                        }
                        ProcessFdAccess::NotFound => {
                            set_badge_state(
                                &io_fd_badge_fin,
                                BadgeKind::Neutral,
                                tr(loc, "不可用", "Unavailable"),
                            );
                            dev_paths_fin.set_visible(false);
                            io_fd_note_fin.set_visible(false);
                            sock_cnt_fin.set_text("0");
                        }
                    }
                },
            );
        })
    };

    reload_detail
}
