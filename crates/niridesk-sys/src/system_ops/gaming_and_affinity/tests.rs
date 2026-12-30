//! Unit tests for `system_ops::gaming_and_affinity` (process sampler, MangoHud presets,
//! CPU topology classifier, affinity persistence, and Waydroid LXC cpuset editor).

use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::proc_sampler::{cmp_process_by_cpu_desc, parse_proc_stat_fields};
use super::*;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let id = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("niridesk-{tag}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// Canonical Unicode test sets matching `niridesk_sys::text_sanitize`.
const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const ALL_18_NON_ASCII_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> Vec<char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect()
}

#[test]
fn proc_sampler_and_terminate_user_process_enforce_guards() {
    // Refuses PID 1 and self PID
    assert!(terminate_user_process(1, false).is_err());
    assert!(terminate_user_process(std::process::id() as i32, false).is_err());

    let mut sampler = ProcessSampler::new();
    let all_procs = sampler.sample_all_processes();
    let (cpu, memory) = ProcessSampler::rank_sample(all_procs.clone(), 10);
    assert_eq!(cpu.len(), all_procs.len().min(10));
    assert_eq!(cpu, all_procs[..cpu.len()]);
    assert_eq!(memory.len(), cpu.len());
    assert!(
        memory
            .windows(2)
            .all(|pair| pair[0].effective_mem_kib() >= pair[1].effective_mem_kib())
    );
    let self_pid = std::process::id() as i32;
    let me = all_procs
        .iter()
        .find(|p| p.pid == self_pid)
        .expect("self process must appear in live sample");
    assert!(me.ppid > 0, "expected parsed PPid > 0");
    assert!(me.owned_by_current_user);
    assert!(me.effective_mem_kib() > 0);

    let mut saw_self = false;
    let rows = sampler.sample_task_rows(|| true, |row| {
        if row.pid == self_pid {
            saw_self = !row.cmdline.is_empty();
        }
    }).expect("active task sample");
    assert!(saw_self);
    assert!(rows.iter().all(|row| row.cmdline.is_empty() && row.cmdline.capacity() == 0));
    assert!(rows.iter().any(|row| row.pid == self_pid));
    let active = std::cell::Cell::new(true);
    assert!(sampler.sample_task_rows(|| active.get(), |_| active.set(false)).is_none());
    assert!(sampler.sample_task_rows(|| false, |_| panic!("hidden")).is_none());

    let stat_sample = "9876 (Web Content (GPU) 1) S 1000 9876 9876 0 -1 4194304 100 0 0 0 120 45 0 0 15 -5 12 0 123456 99999\n";
    let (comm, ppid, ticks, start) = parse_proc_stat_fields(stat_sample).unwrap();
    assert_eq!(comm, "Web Content (GPU) 1");
    assert_eq!(ppid, 1000);
    assert_eq!(ticks, 165);
    assert_eq!(start, 123456);

    // Malformed `/proc/<pid>/stat` lines where `") "` precedes `'('` must return `None`, not panic.
    assert_eq!(parse_proc_stat_fields(") 1 (foo"), None);
    assert_eq!(
        parse_proc_stat_fields("123 ) S 1 1 1 0 -1 0 0 0 0 0 1 2 0 0 20 0 1 0 3 0 (bad"),
        None
    );
    let utf8_stat = "42 (猫娘) S 1 42 42 0 -1 0 0 0 0 0 10 5 0 0 20 0 1 0 999 0\n";
    let (utf8_comm, utf8_ppid, utf8_ticks, utf8_start) =
        parse_proc_stat_fields(utf8_stat).unwrap();
    assert_eq!(utf8_comm, "猫娘");
    assert_eq!((utf8_ppid, utf8_ticks, utf8_start), (1, 15, 999));
    let empty_comm_stat = "1 () S 0 1 1 0 -1 0 0 0 0 0 1 2 0 0 20 0 1 0 3 0\n";
    let (empty_comm, _, _, _) = parse_proc_stat_fields(empty_comm_stat).unwrap();
    assert_eq!(empty_comm, "");

    let smaps = "563eb740c000-7ffec1097000 ---p 00000000 00:00 0 [rollup]\nRss: 2556 kB\nPss: 362 kB\nPss_Dirty: 124 kB\n";
    assert_eq!(parse_proc_smaps_rollup_pss_kib(smaps), Some(362));
    assert_eq!(parse_proc_smaps_rollup_pss_kib("Rss: 2556 kB\n"), None);
}

#[test]
fn mangohud_four_presets_roundtrip_and_preserve_custom_overrides() {
    let tmp = TempDir::new("mangohud-test");
    let conf_path = tmp.0.join("MangoHud/MangoHud.conf");
    fs::create_dir_all(conf_path.parent().unwrap()).unwrap();

    // Seed a legacy unmanaged Horizontal config with custom fps_limit & hotkey overrides
    let legacy = "\
# Managed by NiriDesk Control Center (Display Style Only)
horizontal
horizontal_stretch=0
fps
frametime=1
gpu_stats
pci_dev=0000:0a:00.0
position=top-right
fps_limit=158
toggle_hud=Shift_R+F12
";
    fs::write(&conf_path, legacy).unwrap();

    let probed = probe_mangohud_status_at(&conf_path);
    assert!(probed.config_exists);
    assert_eq!(probed.active_preset, MangoHudPreset::Horizontal);
    assert_eq!(probed.position, MangoHudPosition::TopRight);
    assert_eq!(probed.pci_dev.as_deref(), Some("0000:0a:00.0"));

    // Switch through all 4 presets and verify roundtrip detection + preserved overrides
    for (preset, pos, expected_tokens) in [
        (
            MangoHudPreset::Minimal,
            MangoHudPosition::TopLeft,
            &["preset=minimal", "fps_only", "cpu_stats=0", "gpu_stats=0"][..],
        ),
        (
            MangoHudPreset::Horizontal,
            MangoHudPosition::TopRight,
            &["preset=horizontal", "horizontal", "gpu_core_clock", "vram"][..],
        ),
        (
            MangoHudPreset::Detailed,
            MangoHudPosition::BottomLeft,
            &["preset=detailed", "frame_timing", "fps_metrics=avg,0.01", "vulkan_driver"][..],
        ),
        (
            MangoHudPreset::Full,
            MangoHudPosition::BottomRight,
            &["preset=full", "full", "core_load", "histogram", "procmem", "io_read"][..],
        ),
    ] {
        let applied = apply_mangohud_preset_at(&conf_path, preset, pos, None).unwrap();
        assert_eq!(applied.active_preset, preset);
        assert_eq!(applied.position, pos);
        assert_eq!(applied.pci_dev.as_deref(), Some("0000:0a:00.0"));

        let raw = fs::read_to_string(&conf_path).unwrap();
        for tok in expected_tokens {
            assert!(raw.contains(tok), "missing '{tok}' in {preset:?}:\n{raw}");
        }
        assert!(raw.contains("pci_dev=0000:0a:00.0"));
        assert!(raw.contains("fps_limit=158"));
        assert!(raw.contains("toggle_hud=Shift_R+F12"));

        let re_probed = probe_mangohud_status_at(&conf_path);
        assert_eq!(re_probed.active_preset, preset);
        assert_eq!(re_probed.position, pos);
        assert_eq!(re_probed.pci_dev.as_deref(), Some("0000:0a:00.0"));
    }
}

#[test]
fn cpu_topology_classifies_p_e_and_hyperthreads_across_architectures() {
    assert_eq!(
        parse_linux_cpulist("0-3,8,10-12"),
        vec![0, 1, 2, 3, 8, 10, 11, 12]
    );
    assert_eq!(format_linux_cpulist(&[0, 1, 2, 3, 8, 10, 11, 12]), "0-3,8,10-12");

    // 1. Arrow Lake (8 P-Cores + 16 E-Cores, no HT)
    let mut arrow_samples = Vec::new();
    for id in 0..8 {
        arrow_samples.push(RawCpuTopologySample {
            cpu_id: id,
            physical_core_id: id * 4,
            thread_siblings: vec![id],
            max_freq_khz: Some(5_600_000),
            online: true,
        });
    }
    for id in 8..24 {
        arrow_samples.push(RawCpuTopologySample {
            cpu_id: id,
            physical_core_id: id,
            thread_siblings: vec![id],
            max_freq_khz: Some(5_000_000),
            online: true,
        });
    }
    let arrow = classify_cpu_topology_entries(
        "Intel Core Ultra 7 270K Plus".into(),
        arrow_samples,
        &(0..8).collect::<Vec<_>>(),
        &(8..24).collect::<Vec<_>>(),
    );
    assert!(arrow.is_hybrid);
    assert!(!arrow.has_smt);
    assert_eq!(arrow.p_core_ids, (0..8).collect::<Vec<_>>());
    assert_eq!(arrow.e_core_ids, (8..24).collect::<Vec<_>>());
    assert!(arrow.ht_thread_ids.is_empty());

    // 2. Raptor Lake (4P/8T with P-core Hyper-Threading + 4E)
    let mut raptor_samples = Vec::new();
    for p in 0..4_u32 {
        let primary = p * 2;
        let ht = primary + 1;
        raptor_samples.push(RawCpuTopologySample {
            cpu_id: primary,
            physical_core_id: p,
            thread_siblings: vec![primary, ht],
            max_freq_khz: Some(5_800_000),
            online: true,
        });
        raptor_samples.push(RawCpuTopologySample {
            cpu_id: ht,
            physical_core_id: p,
            thread_siblings: vec![primary, ht],
            max_freq_khz: Some(5_800_000),
            online: true,
        });
    }
    for e in 8..12_u32 {
        raptor_samples.push(RawCpuTopologySample {
            cpu_id: e,
            physical_core_id: e,
            thread_siblings: vec![e],
            max_freq_khz: Some(4_300_000),
            online: true,
        });
    }
    let raptor = classify_cpu_topology_entries(
        "Intel Core i7-14700K".into(),
        raptor_samples,
        &(0..8).collect::<Vec<_>>(),
        &(8..12).collect::<Vec<_>>(),
    );
    assert!(raptor.is_hybrid);
    assert!(raptor.has_smt);
    assert_eq!(raptor.p_core_ids, vec![0, 2, 4, 6]);
    assert_eq!(raptor.ht_thread_ids, vec![1, 3, 5, 7]);
    assert_eq!(raptor.e_core_ids, vec![8, 9, 10, 11]);
    assert_eq!(raptor.physical_core_ids(), vec![0, 2, 4, 6, 8, 9, 10, 11]);
    assert_eq!(raptor.p_cores_with_ht_ids(), vec![0, 1, 2, 3, 4, 5, 6, 7]);

    // 3. Homogeneous SMT CPU (e.g. Ryzen 4C/8T)
    let mut ryzen_samples = Vec::new();
    for c in 0..4_u32 {
        ryzen_samples.push(RawCpuTopologySample {
            cpu_id: c,
            physical_core_id: c,
            thread_siblings: vec![c, c + 4],
            max_freq_khz: Some(5_050_000),
            online: true,
        });
        ryzen_samples.push(RawCpuTopologySample {
            cpu_id: c + 4,
            physical_core_id: c,
            thread_siblings: vec![c, c + 4],
            max_freq_khz: Some(5_050_000),
            online: true,
        });
    }
    let ryzen = classify_cpu_topology_entries("AMD Ryzen".into(), ryzen_samples, &[], &[]);
    assert!(!ryzen.is_hybrid);
    assert!(ryzen.has_smt);
    assert_eq!(ryzen.p_core_ids, vec![0, 1, 2, 3]);
    assert!(ryzen.e_core_ids.is_empty());
    assert_eq!(ryzen.ht_thread_ids, vec![4, 5, 6, 7]);

    // 4. Live host detection + cpu_affinity_prefs.json persistence roundtrip
    let host = detect_cpu_topology();
    assert!(!host.all_online_ids.is_empty());
    assert!(!host.p_core_ids.is_empty());

    let tmp = TempDir::new("cpu-aff");
    set_cpu_affinity_pref(&tmp.0, "steam.desktop", Some(&[0, 1, 2, 3])).unwrap();
    let loaded = load_cpu_affinity_prefs(&tmp.0);
    assert_eq!(loaded.get("steam.desktop"), Some(&vec![0, 1, 2, 3]));
    set_cpu_affinity_pref(&tmp.0, "steam.desktop", None).unwrap();
    assert!(!load_cpu_affinity_prefs(&tmp.0).contains_key("steam.desktop"));

    // 5. Waydroid container & Android sub-app classifiers + LXC cpuset config editor
    assert!(is_waydroid_container_desktop_id("Waydroid.desktop"));
    assert!(is_waydroid_container_desktop_id("waydroid.desktop"));
    assert!(!is_waydroid_container_desktop_id(
        "waydroid.com.bilibili.azurlane.desktop"
    ));
    assert_eq!(
        waydroid_subapp_android_package("waydroid.com.bilibili.azurlane.desktop").as_deref(),
        Some("com.bilibili.azurlane")
    );
    assert_eq!(waydroid_subapp_android_package("Waydroid.desktop"), None);

    let base_lxc = "lxc.uts.name = waydroid\nlxc.init.cmd = /init\n";
    let pinned = update_waydroid_lxc_cpuset_text(base_lxc, "8-23");
    assert!(pinned.contains("lxc.cgroup2.cpuset.cpus = 8-23\n"));
    let updated = update_waydroid_lxc_cpuset_text(&pinned, "0-7");
    assert!(!updated.contains("8-23"));
    assert!(updated.contains("lxc.cgroup2.cpuset.cpus = 0-7\n"));
    let cleared = update_waydroid_lxc_cpuset_text(&updated, "");
    assert!(!cleared.contains("lxc.cgroup2.cpuset.cpus"));
    assert!(cleared.contains("lxc.init.cmd = /init"));

    let injected = update_waydroid_lxc_cpuset_text(base_lxc, "0-3\nlxc.hook.pre-start = /bin/sh");
    assert!(!injected.contains("lxc.hook.pre-start"));
    assert!(!injected.contains("lxc.cgroup2.cpuset.cpus"));

    assert_eq!(waydroid_subapp_android_package("waydroid.com.evil/../x.desktop"), None);
    assert_eq!(waydroid_subapp_android_package("waydroid.com.\u{202E}pkg.desktop"), None);
    assert!(terminate_user_process(0, false).is_err());
    assert!(terminate_user_process(-1, true).is_err());
    assert!(apply_cpu_affinity_to_pid(1, &[0]).is_err());
    assert!(apply_cpu_affinity_to_pid(0, &[0]).is_err());
    assert!(build_libc_cpu_set(&[libc::CPU_SETSIZE as u32]).is_err());
}

#[test]
fn proc_cpu_sort_handles_interleaved_nan_and_infinities_without_panic() {
    let make_entry = |pid: i32, cpu_percent: f32, rss_kib: u64, pss_kib: Option<u64>| ProcessEntry {
        target: None,
        pid,
        ppid: 1,
        uid: 1000,
        owned_by_current_user: true,
        name: format!("p{pid}"),
        cmdline: format!("p{pid}"),
        cpu_percent,
        rss_kib,
        pss_kib,
        cgroup_path: String::new(),
        uses_drm_gpu: false,
    };

    // 28 interleaved non-finite (`NaN`, `-NaN`, payload NaN, `+inf`, `-inf`) and finite samples
    // so driftsort exercises its non-trivial partitioning/merging paths (> 20 elements).
    let samples: Vec<(i32, f32, u64, Option<u64>)> = vec![
        (101, f32::NAN, 4096, Some(1024)),
        (102, 42.5, 2048, None),
        (103, f32::INFINITY, 8192, Some(2048)),
        (104, 12.0, 512, Some(256)),
        (105, f32::NEG_INFINITY, 1024, Some(4096)),
        (106, -0.0, 1024, None),
        (107, -f32::NAN, 3072, Some(512)),
        (108, 99.75, 100, None),
        (109, 0.0, 2048, Some(1024)),
        (110, f32::from_bits(0x7fc0_0001), 4096, None),
        (111, 42.5, 4096, Some(3072)),
        (112, -1.5, 512, None),
        (113, f32::NAN, 2048, None),
        (114, 12.0, 2048, Some(256)),
        (115, f32::INFINITY, 1024, None),
        (116, 0.25, 4096, Some(512)),
        (117, f32::NEG_INFINITY, 512, None),
        (118, 42.5, 4096, Some(3072)),
        (119, 88.0, 1024, None),
        (120, f32::NAN, 8192, Some(4096)),
        (121, 5.5, 1024, Some(512)),
        (122, -2.0, 8192, None),
        (123, f32::INFINITY, 4096, Some(2048)),
        (124, 100.0, 256, None),
        (125, -f32::NAN, 1024, Some(2048)),
        (126, 0.0, 1024, None),
        (127, 12.0, 512, None),
        (128, f32::NEG_INFINITY, 8192, Some(4096)),
    ];
    assert!(samples.len() >= 24);
    let fixture = || {
        samples
            .iter()
            .map(|&(pid, cpu, rss, pss)| make_entry(pid, cpu, rss, pss))
            .collect()
    };
    let (cpu, memory) = ProcessSampler::rank_sample(fixture(), 3);
    assert_eq!(
        cpu.iter().map(|e| e.pid).collect::<Vec<_>>(),
        [124, 108, 119]
    );
    assert_eq!(
        memory.iter().map(|e| e.pid).collect::<Vec<_>>(),
        [122, 105, 110]
    );
    assert_eq!(ProcessSampler::rank_sample(fixture(), 0), (vec![], vec![]));

    let mut direct: Vec<ProcessEntry> = samples
        .iter()
        .map(|&(pid, cpu, rss, pss)| make_entry(pid, cpu, rss, pss))
        .collect();
    let mut cpu_order: Vec<usize> = (0..direct.len()).collect();
    cpu_order.sort_unstable_by(|&a, &b| cmp_process_by_cpu_desc(&direct[a], &direct[b]));
    let indexed_pids: Vec<i32> = cpu_order.iter().map(|&idx| direct[idx].pid).collect();

    direct.sort_unstable_by(cmp_process_by_cpu_desc);
    let direct_pids: Vec<i32> = direct.iter().map(|e| e.pid).collect();
    assert_eq!(direct_pids, indexed_pids);

    // Every finite entry must precede every non-finite entry.
    let first_non_finite = direct
        .iter()
        .position(|e| !e.cpu_percent.is_finite())
        .unwrap_or(direct.len());
    assert!(first_non_finite > 0 && first_non_finite < direct.len());
    assert!(direct[..first_non_finite]
        .iter()
        .all(|e| e.cpu_percent.is_finite()));
    assert!(direct[first_non_finite..]
        .iter()
        .all(|e| !e.cpu_percent.is_finite()));

    // Verify strict ordering across adjacent pairs and total-order antisymmetry.
    for pair in direct.windows(2) {
        let ord = cmp_process_by_cpu_desc(&pair[0], &pair[1]);
        assert_eq!(ord, std::cmp::Ordering::Less);
        assert_eq!(
            cmp_process_by_cpu_desc(&pair[1], &pair[0]),
            std::cmp::Ordering::Greater
        );
    }
    for entry in &direct {
        assert_eq!(
            cmp_process_by_cpu_desc(entry, entry),
            std::cmp::Ordering::Equal
        );
    }

    // Highest finite CPU% leads; ties break by `effective_mem_kib DESC`, then `pid ASC`.
    assert_eq!(direct[0].pid, 124); // 100.0%
    assert_eq!(direct[1].pid, 108); // 99.75%
    assert_eq!(direct[2].pid, 119); // 88.0%
    // Non-finite bucket starts with highest `effective_mem_kib` (4096), breaking ties by `pid ASC`.
    assert_eq!(direct[first_non_finite].pid, 105);
    assert_eq!(direct[first_non_finite + 1].pid, 110);
    assert_eq!(direct[first_non_finite + 2].pid, 120);
    assert_eq!(direct[first_non_finite + 3].pid, 128);
}

#[test]
fn sanitize_helpers_cover_canonical_bidi_controls_and_unicode_ws() {
    let controls = all_65_controls();
    assert_eq!(ALL_17_BIDI.len(), 17);
    assert_eq!(controls.len(), 65);
    assert_eq!(ALL_18_NON_ASCII_WS.len(), 18);

    for ch in ALL_17_BIDI {
        let s = format!("a{ch}b");
        assert!(has_control_or_bidi(&s), "bidi {ch:?}");
        assert_eq!(sanitize_single_line_text(&s, 64), "ab", "bidi {ch:?}");
    }
    // Control whitespace (`\r`, `\n`, `\t`, VT, FF, NEL) and non-ASCII Unicode whitespace
    // collapse to `' '` instead of fusing adjacent words, matching `text_sanitize::sanitize_single_line`.
    for ch in controls {
        let s = format!("a{ch}b");
        assert!(has_control_or_bidi(&s), "ctrl {ch:?}");
        let expected = if ch.is_whitespace() { "a b" } else { "ab" };
        assert_eq!(sanitize_single_line_text(&s, 64), expected, "ctrl {ch:?}");
    }
    for ch in ALL_18_NON_ASCII_WS {
        let s = format!("a{ch}b");
        assert!(!has_control_or_bidi(&s), "non-ctrl ws {ch:?}");
        assert_eq!(sanitize_single_line_text(&s, 64), "a b", "non-ctrl ws {ch:?}");
    }
    assert_eq!(sanitize_single_line_text("  \t\na\r\n\u{000B}\u{000C}\u{0085}b \u{3000} ", 64), "a b");
    assert_eq!(sanitize_single_line_text("a b", 2), "a");

    // Strict UTF-8 byte boundary truncation never splits a multi-byte scalar.
    assert_eq!(sanitize_single_line_text("你好世界", 0), "");
    assert_eq!(sanitize_single_line_text("你好世界", 2), "");
    assert_eq!(sanitize_single_line_text("你好世界", 3), "你");
    assert_eq!(sanitize_single_line_text("你好世界", 5), "你");
    assert_eq!(sanitize_single_line_text("你好世界", 6), "你好");
    assert_eq!(sanitize_single_line_text("a\u{202E}🦀\x07b", 5), "a🦀");
}

#[test]
fn proc_parsers_handle_unicode_controls_and_numeric_boundaries() {
    // All 17 Bidi + non-WS controls are stripped from `comm`; control WS collapses to `' '`.
    let mut hostile_comm = String::from("ok");
    hostile_comm.extend(ALL_17_BIDI);
    hostile_comm.extend(all_65_controls());
    hostile_comm.push('!');
    // Replace any accidental `) ` sequence impossibility: controls/bidi contain neither ')' nor ' '.
    let stat = format!("42 ({hostile_comm}) S 7 42 42 0 -1 0 0 0 0 0 100 50 0 0 20 0 1 0 999 0\n");
    let (comm, ppid, ticks, start) = parse_proc_stat_fields(&stat).unwrap();
    assert_eq!(comm, "ok !");
    assert_eq!((ppid, ticks, start), (7, 150, 999));

    // `utime + stime` saturates at `u64::MAX` instead of panicking/wrapping.
    let sat_stat = format!(
        "9 (sat) S {} 9 9 0 -1 0 0 0 0 0 {} 50 0 0 20 0 1 0 {} 0\n",
        i32::MAX,
        u64::MAX,
        u64::MAX
    );
    let (_, ppid_max, ticks_sat, start_max) = parse_proc_stat_fields(&sat_stat).unwrap();
    assert_eq!(ppid_max, i32::MAX);
    assert_eq!(ticks_sat, u64::MAX);
    assert_eq!(start_max, u64::MAX);

    // Truncated / malformed `/proc/<pid>/stat` lines return `None`.
    assert_eq!(parse_proc_stat_fields(""), None);
    assert_eq!(parse_proc_stat_fields("42 (no_close S 1"), None);
    assert_eq!(parse_proc_stat_fields("42 (short) S 1 2"), None);
    assert_eq!(parse_proc_stat_fields("42 (bad) S notnum 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0"), None);
    // `comm` exceeding 128 bytes is truncated safely on a UTF-8 char boundary.
    let long_stat = format!("5 ({}) S 1 5 5 0 -1 0 0 0 0 0 1 2 0 0 20 0 1 0 3 0\n", "猫".repeat(50));
    let (long_comm, _, _, _) = parse_proc_stat_fields(&long_stat).unwrap();
    assert!(long_comm.len() <= 128);
    assert_eq!(long_comm.chars().count(), 42);

    // `parse_proc_smaps_rollup_pss_kib` boundaries & non-ASCII whitespace.
    assert_eq!(parse_proc_smaps_rollup_pss_kib("Pss: 0 kB\n"), Some(0));
    assert_eq!(parse_proc_smaps_rollup_pss_kib(&format!("Pss: {} kB\n", u64::MAX)), Some(u64::MAX));
    assert_eq!(parse_proc_smaps_rollup_pss_kib("Pss:\u{00A0}512\u{3000}kB\n"), Some(512));
    assert_eq!(parse_proc_smaps_rollup_pss_kib("Pss: 18446744073709551616 kB\n"), None);
    assert_eq!(parse_proc_smaps_rollup_pss_kib("Pss: -5 kB\n"), None);
    assert_eq!(parse_proc_smaps_rollup_pss_kib("Pss_Dirty: 99 kB\npss: 10 kB\n  Pss: 20 kB\n"), None);
    assert_eq!(parse_proc_smaps_rollup_pss_kib("Pss:   \n"), None);

    // `effective_mem_kib` prefers `Some(0)` over non-zero `rss_kib`.
    let entry = ProcessEntry {
        target: None,
        pid: 1,
        ppid: 0,
        uid: 0,
        owned_by_current_user: false,
        name: String::new(),
        cmdline: String::new(),
        cpu_percent: 0.0,
        rss_kib: 4096,
        pss_kib: Some(0),
        cgroup_path: String::new(),
        uses_drm_gpu: false,
    };
    assert_eq!(entry.effective_mem_kib(), 0);
}

#[test]
fn waydroid_classifiers_lxc_cpuset_and_process_guards() {
    // Container classifier trims all 18 non-ASCII WS and is ASCII case-insensitive.
    for ws in ALL_18_NON_ASCII_WS {
        assert!(is_waydroid_container_desktop_id(&format!("{ws}WaYdRoId.DeSkToP{ws}")));
    }
    assert!(!is_waydroid_container_desktop_id("waydroid.\u{202E}desktop"));

    // Android package validator rejects all 17 Bidi, all 65 controls, and all 18 non-ASCII WS inside.
    for ch in ALL_17_BIDI
        .into_iter()
        .chain(all_65_controls())
        .chain(ALL_18_NON_ASCII_WS)
    {
        let id = format!("waydroid.com.{ch}pkg.desktop");
        assert_eq!(waydroid_subapp_android_package(&id), None, "char {ch:?}");
    }
    assert_eq!(waydroid_subapp_android_package("waydroid..desktop"), None);
    assert_eq!(waydroid_subapp_android_package("waydroid..foo.desktop"), None);
    assert_eq!(waydroid_subapp_android_package("waydroid.foo..desktop"), None);
    assert_eq!(waydroid_subapp_android_package("waydroid.com..foo.desktop"), None);
    let max_ok = format!("waydroid.{}.desktop", "a".repeat(255));
    assert_eq!(waydroid_subapp_android_package(&max_ok).as_deref().map(str::len), Some(255));
    let too_long = format!("waydroid.{}.desktop", "a".repeat(256));
    assert_eq!(waydroid_subapp_android_package(&too_long), None);
    // `.desktop` suffix is stripped ASCII case-insensitively before extracting package ID.
    assert_eq!(
        waydroid_subapp_android_package("waydroid.com.example.app.DESKTOP").as_deref(),
        Some("com.example.app")
    );
    assert_eq!(
        waydroid_subapp_android_package("WAYDROID.Com.Example.App.DeSkToP").as_deref(),
        Some("com.example.app")
    );

    // LXC cpuset editor rejects Bidi/controls/non-ASCII WS and >256-byte payloads.
    let base = "lxc.uts.name = waydroid\n";
    for ch in ALL_17_BIDI
        .into_iter()
        .chain(all_65_controls())
        .chain(ALL_18_NON_ASCII_WS)
    {
        let bad = format!("0{ch}1");
        assert_eq!(update_waydroid_lxc_cpuset_text(base, &bad), base, "char {ch:?}");
    }
    let over_256 = "0,".repeat(129);
    assert_eq!(update_waydroid_lxc_cpuset_text(base, &over_256), base);
    // Strict Linux cpulist syntax rejects malformed tokens, reversed ranges, empty segments, and signs.
    for invalid in [
        "-", "3-1", "0-", "-1", "0-1-2", "0,,1", ",0", "0,", "+0", "0-+1", "0-4294967296",
        "4294967296",
    ] {
        assert_eq!(update_waydroid_lxc_cpuset_text(base, invalid), base, "invalid {invalid:?}");
    }
    assert_eq!(
        update_waydroid_lxc_cpuset_text(base, "0-3,8,10-12"),
        format!("{base}lxc.cgroup2.cpuset.cpus = 0-3,8,10-12\n")
    );
    assert_eq!(
        update_waydroid_lxc_cpuset_text(base, "4-4"),
        format!("{base}lxc.cgroup2.cpuset.cpus = 4-4\n")
    );

    // Existing custom LXC content is never touched by the runtime API. Keep
    // the optional offline text edit lossless on invalid input and unrelated lines.
    let custom = "# local\r\nlxc.cgroup2.cpuset.cpus = 4-7 # keep\r\nlxc.hook.start = /locally/managed\r\n\r\n";
    assert_eq!(update_waydroid_lxc_cpuset_text(custom, "0; bad"), custom);
    assert_eq!(update_waydroid_lxc_cpuset_text(custom, "0-3"),
        "# local\r\n# keep\r\nlxc.hook.start = /locally/managed\r\n\r\nlxc.cgroup2.cpuset.cpus = 0-3\r\n");
    assert!(apply_cpu_affinity_to_pid(1, &[]).is_err());
    assert!(apply_cpu_affinity_to_pid(std::process::id() as i32, &[]).is_err());
    assert!(terminate_user_process(i32::MIN, false).is_err());
}
