//! Pure-Rust regression tests for `app_index/` search ranking, wrapper stripping, and isolation.

use std::path::PathBuf;

use niridesk_ipc::UiLocale;
use niridesk_sys::{DesktopAppEntry, ProcessEntry};

use super::exec_parsing::{
    extract_desktop_exec_binary, extract_process_exec_and_script, extract_waydroid_subapp_package,
    is_cli_or_shell_utility, is_generic_app_token, is_interpreter_or_shell,
    strip_common_bin_suffix, strip_common_pkg_suffix,
};
use super::package_icons::semantic_process_icon;
use super::{DesktopAppIndex, score_search_match};

fn make_app(id: &str, name_en: &str, exec_argv: &[&str], icon: Option<&str>) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: id.to_string(),
        desktop_path: PathBuf::from(format!("/usr/share/applications/{id}")),
        name_en: name_en.to_string(),
        name_zh: None,
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: icon.map(str::to_string),
        exec_raw: exec_argv.join(" "),
        exec_argv: exec_argv.iter().map(|s| (*s).to_string()).collect(),
        working_dir: None,
        terminal: false,
        categories: Vec::new(),
        keywords: Vec::new(),
        startup_wm_class: None,
        prefers_dgpu: false,
    }
}

fn make_proc(pid: i32, name: &str, cmdline: &str) -> ProcessEntry {
    ProcessEntry {
        target: None,
        pid,
        ppid: 1,
        uid: 1000,
        owned_by_current_user: true,
        name: name.to_string(),
        cmdline: cmdline.to_string(),
        cpu_percent: 0.0,
        rss_kib: 0,
        pss_kib: None,
        cgroup_path: String::new(),
        uses_drm_gpu: false,
    }
}

#[test]
fn search_scoring_ranks_exact_prefix_boundary_substring_and_rejects_missing_tokens() {
    assert_eq!(score_search_match("   ", &["Chrome"], &[]), Some(0));

    let exact = score_search_match("chrome", &["chrome"], &[]).unwrap();
    let prefix = score_search_match("chrome", &["chromium"], &[]).unwrap_or(0);
    let prefix_real = score_search_match("chr", &["chrome"], &[]).unwrap();
    let boundary = score_search_match("chr", &["google-chrome"], &[]).unwrap();
    let substring = score_search_match("rom", &["google-chrome"], &[]).unwrap();
    let secondary = score_search_match("rom", &["browser"], &["google-chrome"]).unwrap();

    assert_eq!(exact, 120);
    assert_eq!(prefix, 0);
    assert!(prefix_real > boundary);
    assert!(boundary > substring);
    assert!(substring > secondary);
    assert_eq!(
        score_search_match("chrome missing", &["google-chrome"], &["browser"]),
        None
    );
}

#[test]
fn exec_parsing_strips_wrappers_and_cli_utilities_never_hijack_desktop_apps() {
    let argv = |parts: &[&str]| parts.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();

    assert_eq!(
        extract_desktop_exec_binary(&argv(&["gpu-run", "igpu", "--", "/usr/bin/alacritty"])),
        Some(("alacritty".to_string(), false))
    );
    assert_eq!(
        extract_desktop_exec_binary(&argv(&["gpu-run", "dgpu", "/usr/bin/steam"])),
        Some(("steam".to_string(), false))
    );
    assert_eq!(
        extract_desktop_exec_binary(&argv(&[
            "env",
            "FOO=bar",
            "gamemoderun",
            "libreoffice",
            "--writer",
            "%U"
        ])),
        Some(("libreoffice".to_string(), true))
    );

    let apps = vec![
        make_app("waydroid.desktop", "Waydroid", &["waydroid"], Some("waydroid")),
        make_app(
            "waydroid.com.android.chrome.desktop",
            "Android Chrome",
            &["waydroid", "app", "launch", "com.android.chrome"],
            Some("android-chrome"),
        ),
        make_app(
            "google-chrome.desktop",
            "Google Chrome",
            &["/usr/bin/google-chrome-stable"],
            Some("google-chrome"),
        ),
    ];
    let idx = DesktopAppIndex::from_apps(&apps);

    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(10, "waydroid", "/usr/bin/waydroid")),
        Some("waydroid.desktop")
    );
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(
            11,
            "google-chrome",
            "/opt/google/chrome/chrome"
        )),
        Some("google-chrome.desktop")
    );
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(
            12,
            "chrome",
            "com.android.chrome --flag"
        )),
        Some("waydroid.com.android.chrome.desktop")
    );
    // CLI utilities mentioning app paths in their arguments MUST NOT match desktop apps.
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(20, "rg", "rg waydroid /var/lib/waydroid")),
        None
    );
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(
            21,
            "nvim",
            "nvim /opt/google/chrome/chrome.conf"
        )),
        None
    );
}

#[test]
fn exec_parsing_gpu_run_wrapper_variants_and_nested_launchers() {
    let argv = |parts: &[&str]| parts.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();

    assert_eq!(
        extract_desktop_exec_binary(&argv(&["gpu-run", "auto", "--", "/usr/bin/mpv", "%U"])),
        Some(("mpv".to_string(), false))
    );
    assert_eq!(
        extract_desktop_exec_binary(&argv(&["gpu-run", "auto", "/usr/bin/firefox"])),
        Some(("firefox".to_string(), false))
    );
    assert_eq!(
        extract_desktop_exec_binary(&argv(&["gpu-run", "--", "/usr/bin/blender"])),
        Some(("blender".to_string(), false))
    );
    assert_eq!(
        extract_desktop_exec_binary(&argv(&["gpu-run", "custom-mode", "--", "/usr/bin/godot"])),
        Some(("godot".to_string(), false))
    );
    assert_eq!(
        extract_desktop_exec_binary(&argv(&["gpu-run", "igpu", "--verbose", "/usr/bin/mpv"])),
        Some(("mpv".to_string(), false))
    );
    assert_eq!(
        extract_desktop_exec_binary(&argv(&[
            "env",
            "FOO=1",
            "gpu-run",
            "dgpu",
            "--",
            "mangohud",
            "gamemoderun",
            "/usr/bin/gamescope",
            "--",
            "/usr/bin/lutris",
        ])),
        Some(("lutris".to_string(), false))
    );
    assert_eq!(
        extract_desktop_exec_binary(&argv(&["flatpak", "run", "org.gimp.GIMP", "%U"])),
        Some(("run".to_string(), false))
    );

    // Trailing/incomplete wrappers without a target binary must return None.
    let empty_cases: &[&[&str]] = &[
        &[],
        &["gpu-run"],
        &["gpu-run", "dgpu"],
        &["gpu-run", "igpu", "--"],
        &["env", "A=1", "--flag", "%f"],
    ];
    for empty_case in empty_cases {
        assert_eq!(extract_desktop_exec_binary(&argv(empty_case)), None);
    }

    // LibreOffice subcommand flags mark entries as subcommand variants.
    for flag in ["--base", "--calc", "--draw", "--impress", "--math", "--writer"] {
        assert_eq!(
            extract_desktop_exec_binary(&argv(&["libreoffice", flag])),
            Some(("libreoffice".to_string(), true))
        );
    }
    assert_eq!(
        extract_desktop_exec_binary(&argv(&["firefox", "--new-window"])),
        Some(("firefox".to_string(), false))
    );

    // Live process argv extraction skips wrappers and preserves non-generic interpreter scripts.
    assert_eq!(
        extract_process_exec_and_script(&argv(&["env", "FOO=1", "python3", "-u", "/usr/bin/waydroid"])),
        Some(("python3".to_string(), Some("waydroid".to_string())))
    );
    assert_eq!(
        extract_process_exec_and_script(&argv(&["python3", "/opt/foo/main"])),
        Some(("python3".to_string(), None))
    );
    assert_eq!(
        extract_process_exec_and_script(&argv(&["python3", "/opt/foo/main.py"])),
        Some(("python3".to_string(), Some("main.py".to_string())))
    );
    assert_eq!(
        extract_process_exec_and_script(&argv(&["gamemoderun", "setsid", "/usr/bin/steam", "-silent"])),
        Some(("steam".to_string(), None))
    );
    assert_eq!(extract_process_exec_and_script(&argv(&["env", "A=1"])), None);
    assert_eq!(extract_process_exec_and_script(&[]), None);

    // Suffix stripping must never produce empty stems.
    assert_eq!(strip_common_bin_suffix("google-chrome-stable"), Some("google-chrome"));
    assert_eq!(strip_common_bin_suffix("foo-bin"), Some("foo"));
    assert_eq!(strip_common_bin_suffix("zed-editor"), Some("zed"));
    assert_eq!(strip_common_bin_suffix("-bin"), None);
    assert_eq!(strip_common_bin_suffix("firefox"), None);

    assert_eq!(strip_common_pkg_suffix("antigravity-latest-bin"), "antigravity");
    assert_eq!(strip_common_pkg_suffix("wechat-bin"), "wechat");
    assert_eq!(strip_common_pkg_suffix("-bin"), "-bin");
    assert_eq!(strip_common_pkg_suffix("alacritty"), "alacritty");
}

#[test]
fn waydroid_subapp_isolation_and_extract_package_edge_cases() {
    let sub_by_stem = make_app(
        "waydroid.com.example.game.desktop",
        "Chrome",
        &["waydroid", "app", "launch", "com.example.game"],
        Some("game-icon"),
    );
    assert_eq!(
        extract_waydroid_subapp_package(&sub_by_stem, "waydroid.com.example.game"),
        Some("com.example.game".to_string())
    );

    let sub_by_exec = make_app(
        "custom-game.desktop",
        "Android App",
        &["/usr/bin/waydroid", "app", "launch", "Com.Example.App"],
        Some("android-app"),
    );
    assert_eq!(
        extract_waydroid_subapp_package(&sub_by_exec, "custom-game"),
        Some("com.example.app".to_string())
    );

    let sub_without_pkg = make_app(
        "waydroid-list.desktop",
        "Waydroid List",
        &["waydroid", "app", "list"],
        None,
    );
    assert_eq!(
        extract_waydroid_subapp_package(&sub_without_pkg, "waydroid-list"),
        Some(String::new())
    );

    let bare_prefix = make_app("waydroid..desktop", "Bare", &["echo"], None);
    assert_eq!(extract_waydroid_subapp_package(&bare_prefix, "waydroid."), None);

    let host_waydroid = make_app(
        "waydroid.desktop",
        "Waydroid",
        &["waydroid", "session", "start"],
        Some("waydroid"),
    );
    assert_eq!(extract_waydroid_subapp_package(&host_waydroid, "waydroid"), None);

    let mut hijacking_sub = make_app(
        "waydroid.com.android.chrome.desktop",
        "Chrome",
        &["waydroid", "app", "launch", "com.android.chrome"],
        Some("android-chrome"),
    );
    hijacking_sub.startup_wm_class = Some("google-chrome".to_string());

    let host_chrome = make_app(
        "google-chrome.desktop",
        "Google Chrome",
        &["/usr/bin/google-chrome-stable"],
        Some("google-chrome"),
    );
    let idx = DesktopAppIndex::from_apps(&[hijacking_sub, host_chrome, host_waydroid, sub_without_pkg]);

    // Sub-app must never steal host waydroid or native Chrome keys.
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(1, "waydroid", "waydroid session start")),
        Some("waydroid.desktop")
    );
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(2, "python3", "python3 -u /usr/bin/waydroid")),
        Some("waydroid.desktop")
    );
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(
            3,
            "composer",
            "hwcomposer --desktop_file_hint=waydroid.desktop"
        )),
        Some("waydroid.desktop")
    );
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(
            4,
            "task",
            "vendor.waydroid.task@1.0-service"
        )),
        Some("waydroid.desktop")
    );
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(5, "chrome", "/opt/google/chrome/chrome")),
        Some("google-chrome.desktop")
    );
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(
            6,
            "chrome",
            "com.android.chrome --disable-fre"
        )),
        Some("waydroid.com.android.chrome.desktop")
    );
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(
            7,
            "surface",
            "app --desktop_file_hint=waydroid.com.android.chrome.desktop"
        )),
        Some("waydroid.com.android.chrome.desktop")
    );
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(
            8,
            "waydroid-list",
            "waydroid-list"
        )),
        Some("waydroid-list.desktop")
    );
}

#[test]
fn cli_utility_and_interpreter_hijack_protection_and_identity_fallback() {
    for shell in ["sh", "bash", "fish", "zsh", "python3", "node", "env"] {
        assert!(is_interpreter_or_shell(shell));
        assert!(is_cli_or_shell_utility(shell));
    }
    for cli in ["rg", "grep", "find", "nvim", "git", "cargo", "systemctl", "btop"] {
        assert!(!is_interpreter_or_shell(cli));
        assert!(is_cli_or_shell_utility(cli));
    }
    for app in ["firefox", "alacritty", "steam", "waydroid"] {
        assert!(!is_interpreter_or_shell(app));
        assert!(!is_cli_or_shell_utility(app));
    }
    assert!(is_generic_app_token("browser"));
    assert!(is_generic_app_token("manager"));
    assert!(is_generic_app_token("desktop"));
    assert!(!is_generic_app_token("alacritty"));

    let mut chrome = make_app(
        "google-chrome.desktop",
        "Google Chrome",
        &["gpu-run", "igpu", "--", "/usr/bin/google-chrome-stable"],
        Some("google-chrome"),
    );
    chrome.name_zh = Some("谷歌浏览器".to_string());
    chrome.startup_wm_class = Some("browser".to_string());

    let mut generic_named = make_app(
        "org.example.Manager.desktop",
        "Manager",
        &["/usr/bin/custom-manager-bin"],
        Some("custom-mgr"),
    );
    generic_named.name_zh = Some("   ".to_string());

    let waydroid = make_app("waydroid.desktop", "Waydroid", &["waydroid"], Some("waydroid"));
    let steam = make_app("steam.desktop", "Steam", &["/usr/bin/steam"], Some("steam"));
    let discord = make_app("discord.desktop", "Discord", &["discord"], Some("discord"));

    let idx = DesktopAppIndex::from_apps(&[chrome, generic_named, waydroid, steam, discord]);

    // Generic StartupWMClass and single-word English name tokens must not hijack unrelated processes.
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(1, "browser", "browser")),
        None
    );
    assert_eq!(
        idx.resolve_desktop_id_for_process(&make_proc(2, "manager", "manager")),
        None
    );

    // CLI utilities and shells mentioning desktop apps/paths must never be mislabeled.
    for (pid, comm, cmd) in [
        (10, "rg", "rg steamapps /home/user/.local/share/Steam"),
        (11, "grep", "/usr/local/bin/helper /opt/google/chrome/chrome"),
        (12, "worker", "nvim /opt/google/chrome/chrome.conf"),
        (13, "bash", "bash -c /usr/bin/waydroid"),
        (14, "fish", "fish -c discord"),
        (15, "python3", "python3 script.py /var/lib/waydroid"),
        (16, "git", "git log --grep=waydroid"),
        (17, "systemctl", "systemctl status waydroid-container"),
        (18, "btop", "btop --filter chrome"),
    ] {
        assert_eq!(
            idx.resolve_desktop_id_for_process(&make_proc(pid, comm, cmd)),
            None,
            "CLI utility '{comm}' ({cmd}) must not hijack a desktop app"
        );
    }

    // Localized identity resolution and whitespace name_zh fallback to name_en.
    let chrome_proc = make_proc(30, "chrome", "/opt/google/chrome/chrome");
    let zh_id = idx
        .resolve_process_app_identity(&chrome_proc, UiLocale::ZhCn)
        .unwrap();
    assert_eq!(zh_id.app_key, "google-chrome");
    assert_eq!(zh_id.display_name, "谷歌浏览器");
    assert_eq!(zh_id.icon.as_deref(), Some("google-chrome"));
    assert!(zh_id.is_desktop_app);

    let en_id = idx
        .resolve_process_app_identity(&chrome_proc, UiLocale::EnUs)
        .unwrap();
    assert_eq!(en_id.display_name, "Google Chrome");
    assert_eq!(
        idx.resolve_for_process(&chrome_proc, UiLocale::ZhCn),
        (Some("google-chrome".to_string()), Some("谷歌浏览器".to_string()))
    );

    let mgr_proc = make_proc(31, "custom-manager-bin", "/usr/bin/custom-manager-bin");
    let mgr_zh = idx
        .resolve_process_app_identity(&mgr_proc, UiLocale::ZhCn)
        .unwrap();
    assert_eq!(mgr_zh.display_name, "Manager");

    // Unmatched system daemons fall back to semantic symbolic icons with is_desktop_app = false.
    let pw_proc = make_proc(40, "pipewire", "/usr/bin/pipewire");
    let pw_id = idx
        .resolve_process_app_identity(&pw_proc, UiLocale::EnUs)
        .unwrap();
    assert_eq!(pw_id.app_key, "");
    assert_eq!(pw_id.display_name, "pipewire");
    assert_eq!(pw_id.icon.as_deref(), Some("audio-speakers-symbolic"));
    assert!(!pw_id.is_desktop_app);
    assert_eq!(
        semantic_process_icon("pipewire", "/usr/bin/pipewire"),
        Some("audio-speakers-symbolic")
    );
    assert_eq!(
        idx.resolve_for_process(&pw_proc, UiLocale::EnUs),
        (Some("audio-speakers-symbolic".to_string()), None)
    );
}

#[test]
fn token_boundary_scoring_edge_cases() {
    // Empty query always returns Some(0) even with empty fields.
    assert_eq!(score_search_match("", &[], &[]), Some(0));
    assert_eq!(score_search_match("  \t\n ", &["", ""], &[""]), Some(0));

    // All 8 supported token boundary delimiters score 65 on primary fields.
    for delim in [' ', '-', '_', '.', '/', ':', '(', '['] {
        let hay = format!("foo{delim}bar");
        assert_eq!(
            score_search_match("bar", &[hay.as_str()], &[]),
            Some(65),
            "delimiter {delim:?} should qualify as a token boundary"
        );
    }

    // Non-delimiter predecessors score substring (45), unless a later match sits on a boundary.
    assert_eq!(score_search_match("bar", &["foobar"], &[]), Some(45));
    assert_eq!(score_search_match("bar", &["foo,bar"], &[]), Some(45));
    assert_eq!(score_search_match("bar", &["foobar foo-bar"], &[]), Some(65));

    // Secondary field weights: exact 35 > boundary 25 > substring 15.
    assert_eq!(score_search_match("term", &["other"], &["term"]), Some(35));
    assert_eq!(score_search_match("term", &["other"], &["my-term"]), Some(25));
    assert_eq!(score_search_match("term", &["other"], &["myterm"]), Some(15));

    // Multi-token scoring is order-independent, sums per-token bests, and rejects any miss.
    assert_eq!(
        score_search_match("chr term", &["chrome"], &["my-term"]),
        Some(85 + 25)
    );
    assert_eq!(
        score_search_match("term chr", &["chrome"], &["my-term"]),
        Some(85 + 25)
    );
    assert_eq!(score_search_match("chrome chrome", &["chrome"], &[]), Some(240));
    assert_eq!(score_search_match("chrome nope", &["chrome"], &["term"]), None);

    // Multi-byte UTF-8 / CJK slicing must never panic when checking boundary characters.
    assert_eq!(score_search_match("壁纸", &["壁纸"], &[]), Some(120));
    assert_eq!(score_search_match("壁纸", &["壁纸引擎"], &[]), Some(85));
    assert_eq!(score_search_match("引擎", &["壁纸 引擎"], &[]), Some(65));
    assert_eq!(score_search_match("引擎", &["壁纸引擎"], &[]), Some(45));
}
