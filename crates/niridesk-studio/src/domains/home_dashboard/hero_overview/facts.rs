//! Collect system and process-file metrics in one bounded worker task.
//! The GTK callback holds only weak tile references. A locale rebuild or
//! closing the window invalidates the task through the coordinator generation.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::probes::{
    format_uptime, parse_cpuinfo_model, parse_meminfo_total_available,
    parse_os_release_pretty_name, parse_uptime_secs, read_trimmed_bounded, usage_caption,
};
use super::sanitize::{
    format_cpu_model_display, format_hostname_caption, format_kernel_display,
    format_os_name_display,
};
use super::tiles::{StatTile, set_meter, set_raw_text};
use crate::domains::DomainCoordinator;
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::{StudioInitialData, StudioRuntime};

#[derive(Default)]
struct Facts {
    name: Option<String>,
    host: Option<String>,
    kernel: Option<String>,
    cpu: Option<String>,
    threads: Option<usize>,
    hybrid: Option<(usize, usize)>,
    memory: Option<(u64, u64)>,
    uptime: Option<u64>,
}

impl Facts {
    fn seed(initial: &StudioInitialData) -> Self {
        let topo = &initial.cpu_topology;
        let model = topo.model_name.trim();
        Self {
            cpu: (!model.is_empty()).then(|| model.to_owned()),
            threads: (!topo.all_online_ids.is_empty()).then_some(topo.all_online_ids.len()),
            hybrid: topo
                .is_hybrid
                .then_some((topo.p_core_ids.len(), topo.e_core_ids.len())),
            memory: initial
                .telemetry
                .as_ref()
                .map(|t| &t.memory)
                .filter(|m| m.total_bytes > 0)
                .map(|m| (m.total_bytes, m.available_bytes.min(m.total_bytes))),
            ..Self::default()
        }
    }

    // Prefer the sampled topology. The parallelism of a sandboxed task can
    // differ from the system-wide count, so never invent a count on failure.
    fn complete(
        mut self,
        read: impl Fn(&str) -> Option<String>,
        parallelism: impl FnOnce() -> Option<usize>,
    ) -> Self {
        self.name = read("/etc/os-release").and_then(|raw| parse_os_release_pretty_name(&raw));
        self.host = read("/proc/sys/kernel/hostname");
        self.kernel = read("/proc/sys/kernel/osrelease");
        self.uptime = read("/proc/uptime").and_then(|raw| parse_uptime_secs(&raw));
        if self.cpu.is_none() {
            self.cpu = read("/proc/cpuinfo").and_then(|raw| parse_cpuinfo_model(&raw));
        }
        if self.memory.is_none() {
            self.memory = read("/proc/meminfo").and_then(|raw| parse_meminfo_total_available(&raw));
        }
        self.threads = self.threads.or_else(parallelism);
        self
    }

    fn thread_count(&self, loc: UiLocale) -> String {
        let Some(threads) = self.threads else {
            return tr(loc, "线程数未知", "Thread count unknown").to_owned();
        };
        if let Some((p, e)) = self.hybrid {
            return format!(
                "{threads} {} {p} {} {e} {}",
                tr(loc, "线程，", "threads,"),
                tr(loc, "个性能核与", "performance +"),
                tr(loc, "个能效核", "efficiency cores")
            );
        }
        format!("{threads} {}", tr(loc, "线程", "threads"))
    }
}

struct Text {
    value: glib::WeakRef<gtk4::Label>,
    caption: glib::WeakRef<gtk4::Label>,
}

impl Text {
    fn bind(tile: &StatTile, loc: UiLocale) -> Self {
        tile.value.set_text(tr(loc, "正在读取…", "Reading…"));
        Self {
            value: tile.value.downgrade(),
            caption: tile.caption.downgrade(),
        }
    }

    fn set(&self, value: &str, caption: &str) {
        if let (Some(v), Some(c)) = (self.value.upgrade(), self.caption.upgrade()) {
            set_raw_text(&v, value);
            set_raw_text(&c, caption);
        }
    }
}

pub(super) struct Tiles<'a> {
    pub system: &'a StatTile,
    pub kernel: &'a StatTile,
    pub processor: &'a StatTile,
    pub memory: &'a StatTile,
    pub uptime: &'a StatTile,
}

impl Tiles<'_> {
    pub(super) fn populate(
        &self,
        runtime: &StudioRuntime,
        initial: &StudioInitialData,
        coord: &DomainCoordinator,
        loc: UiLocale,
    ) {
        if runtime.gallery {
            return;
        }
        let os = Text::bind(self.system, loc);
        let kernel = Text::bind(self.kernel, loc);
        let cpu = Text::bind(self.processor, loc);
        let memory = Text::bind(self.memory, loc);
        let meter = self.memory.meter.as_ref().map(|bar| bar.downgrade());
        let uptime = Text::bind(self.uptime, loc);
        let seed = Facts::seed(initial);

        coord.spawn_scoped(
            runtime,
            async move {
                tokio::task::spawn_blocking(move || {
                    seed.complete(read_trimmed_bounded, || {
                        std::thread::available_parallelism().ok().map(usize::from)
                    })
                })
                .await
                .unwrap_or_default()
            },
            move |facts| {
                let host = facts
                    .host
                    .as_deref()
                    .and_then(|raw| format_hostname_caption(raw, loc));
                os.set(
                    &format_os_name_display(facts.name.as_deref()),
                    host.as_deref()
                        .unwrap_or_else(|| tr(loc, "主机名暂不可用", "Hostname unavailable")),
                );
                kernel.set(
                    &format_kernel_display(facts.kernel.as_deref()),
                    std::env::consts::ARCH,
                );
                cpu.set(
                    &format_cpu_model_display(facts.cpu.as_deref(), loc),
                    &facts.thread_count(loc),
                );
                let unavailable = tr(loc, "暂不可用", "Unavailable");
                let duration = facts.uptime.map(|seconds| format_uptime(seconds, loc));
                uptime.set(
                    duration.as_deref().unwrap_or(unavailable),
                    tr(loc, "自上次开机起计算", "Since the last boot"),
                );
                if let Some((total, available)) = facts.memory.filter(|(total, _)| *total > 0) {
                    let used = total.saturating_sub(available);
                    memory.set(
                        &format!(
                            "{} / {}",
                            format_bytes_compact(used),
                            format_bytes_compact(total)
                        ),
                        &usage_caption(used, total, loc),
                    );
                    let bar = meter.as_ref().and_then(|weak| weak.upgrade());
                    set_meter(bar.as_ref(), used as f64 / total as f64);
                } else {
                    memory.set(
                        unavailable,
                        tr(loc, "无法读取内存信息", "Memory info unavailable"),
                    );
                }
            },
        );
    }
}

#[test]
fn unavailable_files_do_not_override_sampled_fields_or_fabricate_counts() {
    let sampled = Facts {
        cpu: Some("fixture".to_owned()),
        threads: Some(4),
        memory: Some((8, 3)),
        ..Facts::default()
    };
    let mut parallelism_queries = 0;
    let result = sampled.complete(
        |name| {
            assert!(!matches!(name, "/proc/meminfo" | "/proc/cpuinfo"));
            (name == "/proc/uptime").then(|| "7245.3 6.0".into())
        },
        || {
            parallelism_queries += 1;
            Some(8)
        },
    );
    assert_eq!(parallelism_queries, 0);
    assert_eq!(result.threads, Some(4));
    assert_eq!(result.memory, Some((8, 3)));
    assert_eq!(result.uptime, Some(7245));
    assert_eq!(result.cpu.as_deref(), Some("fixture"));
    let empty = Facts::default().complete(|_| None, || None);
    assert!(empty.threads.is_none() && empty.memory.is_none());
    assert_eq!(empty.thread_count(UiLocale::EnUs), "Thread count unknown");
}
