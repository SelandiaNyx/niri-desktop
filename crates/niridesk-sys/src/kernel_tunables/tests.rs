//! Unit tests for `kernel_tunables`.

use std::env;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::time::{SystemTime, UNIX_EPOCH};

use super::polkit_apply::{SYSCTL_APPLY_PKEXEC_SCRIPT, THP_APPLY_PKEXEC_SCRIPT};
use super::*;
use crate::system_ops::{validate_ini_or_conf_text, write_staged_polkit_file};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

fn assert_err_contains<T: std::fmt::Debug>(
    res: Result<T, crate::system_ops::SystemOpsError>,
    needle: &str,
) {
    assert!(
        res.is_err(),
        "expected Err containing {needle:?}, got {res:?}"
    );
    if let Err(err) = res {
        let msg = err.to_string();
        assert!(
            msg.contains(needle),
            "expected error {msg:?} to contain {needle:?}"
        );
    }
}

fn unique_tmp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let p = env::temp_dir().join(format!("niridesk-{tag}-{}-{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn probes_thp_vm_and_pacman_options_gracefully() {
    let tmp = unique_tmp_dir("kt-probe");
    let thp = tmp.join("thp");
    let vm = tmp.join("vm");
    fs::create_dir_all(&thp).unwrap();
    fs::create_dir_all(&vm).unwrap();
    fs::write(thp.join("enabled"), "always [madvise] never\n").unwrap();
    fs::write(thp.join("defrag"), "always defer [defer+madvise] madvise never\n").unwrap();
    fs::write(vm.join("swappiness"), "60\n").unwrap();
    fs::write(vm.join("max_map_count"), "1048576\n").unwrap();
    fs::write(vm.join("vfs_cache_pressure"), "50\n").unwrap();

    let pac = tmp.join("pacman.conf");
    fs::write(
        &pac,
        "# Arch pacman\n[options]\n#Color\nParallelDownloads = 8\n\n[core]\nInclude = /etc/pacman.d/mirrorlist\n",
    )
    .unwrap();

    let snap = probe_kernel_tunables_at(&thp, &vm, &pac);
    assert_eq!(snap.thp_enabled, "madvise");
    assert_eq!(snap.thp_defrag, "defer+madvise");
    assert_eq!(snap.vm_swappiness, Some(60));
    assert_eq!(snap.vm_max_map_count, Some(1_048_576));
    assert_eq!(snap.vm_vfs_cache_pressure, Some(50));
    assert_eq!(snap.pacman_parallel_downloads, Some(8));
    assert!(!snap.pacman_color_enabled);

    let missing = probe_kernel_tunables_at(
        &tmp.join("missing1"),
        &tmp.join("missing2"),
        &tmp.join("missing3"),
    );
    assert_eq!(missing.thp_enabled, "unavailable");
    assert_eq!(missing.thp_defrag, "unavailable");
    assert_eq!(missing.vm_swappiness, None);
    assert_eq!(missing.pacman_parallel_downloads, None);
    assert!(!missing.pacman_color_enabled);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn thp_and_sysctl_render_and_validate_safe_ranges() {
    let madvise_conf = render_thp_tmpfiles_conf("madvise").unwrap();
    assert!(madvise_conf.contains("w- /sys/kernel/mm/transparent_hugepage/enabled - - - - madvise"));
    assert!(madvise_conf.contains("w- /sys/kernel/mm/transparent_hugepage/defrag - - - - defer+madvise"));

    let always_conf = render_thp_tmpfiles_conf("always").unwrap();
    assert!(always_conf.contains("w- /sys/kernel/mm/transparent_hugepage/enabled - - - - always"));
    let never_conf = render_thp_tmpfiles_conf("never").unwrap();
    assert!(never_conf.contains("w- /sys/kernel/mm/transparent_hugepage/enabled - - - - never"));
    assert!(render_thp_tmpfiles_conf("bogus").is_err());

    assert!(validate_vm_tunables(0, 1_048_576, 50).is_ok());
    assert!(validate_vm_tunables(60, 1_048_576, 50).is_ok());
    assert!(validate_vm_tunables(180, 1_048_576, 50).is_ok());
    assert!(validate_vm_tunables(200, 1_048_576, 50).is_ok());
    assert!(validate_vm_tunables(201, 1_048_576, 50).is_err());
    assert!(validate_vm_tunables(60, 1000, 50).is_err());
    assert!(validate_vm_tunables(60, 2_147_483_643, 50).is_err());
    assert!(validate_vm_tunables(60, 1_048_576, 9).is_err());
    assert!(validate_vm_tunables(60, 1_048_576, 201).is_err());

    let sysctl = render_sysctl_studio_conf(60, 1_048_576, 50);
    assert!(sysctl.contains("vm.swappiness = 60\n"));
    assert!(sysctl.contains("vm.max_map_count = 1048576\n"));
    assert!(sysctl.contains("vm.vfs_cache_pressure = 50\n"));
    validate_ini_or_conf_text(&sysctl).unwrap();
}

#[test]
fn patch_pacman_conf_preserves_comments_repos_and_handles_all_cases() {
    let sample = "\
# /etc/pacman.conf
[options]
# Keep my comments intact
HoldPkg     = pacman glibc
#Color
ILoveCandy
#ParallelDownloads = 5
SigLevel    = Required DatabaseOptional

[core]
Include = /etc/pacman.d/mirrorlist

[custom-local]
SigLevel = Optional TrustAll
Server = file:///srv/repo
";
    let enabled = patch_pacman_conf_options(sample, 10, true);
    assert!(enabled.contains("# Keep my comments intact\n"));
    assert!(enabled.contains("ILoveCandy\n"));
    assert!(enabled.contains("\nColor\n"));
    assert!(enabled.contains("\nParallelDownloads = 10\n"));
    assert!(enabled.contains("[custom-local]\nSigLevel = Optional TrustAll\n"));
    let (pd, col) = parse_pacman_conf_options(&enabled);
    assert_eq!(pd, Some(10));
    assert!(col);

    let disabled = patch_pacman_conf_options(&enabled, 5, false);
    assert!(disabled.contains("\n#Color\n"));
    assert!(disabled.contains("\nParallelDownloads = 5\n"));
    let (pd2, col2) = parse_pacman_conf_options(&disabled);
    assert_eq!(pd2, Some(5));
    assert!(!col2);

    let minimal = "[options]\nHoldPkg = pacman glibc\n\n[extra]\nInclude = /etc/pacman.d/mirrorlist\n";
    let added = patch_pacman_conf_options(minimal, 8, true);
    let (pd3, col3) = parse_pacman_conf_options(&added);
    assert_eq!(pd3, Some(8));
    assert!(col3);
    let opts_pos = added.find("ParallelDownloads = 8").unwrap();
    let extra_pos = added.find("[extra]").unwrap();
    assert!(opts_pos < extra_pos);

    let staged = write_staged_polkit_file(b"test\n").unwrap();
    let thp_args = build_thp_polkit_args(&staged.file_path).unwrap();
    assert!(thp_args.iter().any(|a| a.contains("systemd-tmpfiles --create")));
    assert_eq!(thp_args.last().map(String::as_str), Some(THP_TMPFILES_PATH));

    let sysctl_args = build_sysctl_polkit_args(&staged.file_path).unwrap();
    assert!(sysctl_args.iter().any(|a| a.contains("sysctl --load")));
    assert_eq!(sysctl_args.last().map(String::as_str), Some(SYSCTL_STUDIO_PATH));

    let pac_args = build_pacman_polkit_args(&staged.file_path).unwrap();
    assert_eq!(pac_args[0], "install");
    assert_eq!(pac_args[1], "-Dm0644");
    assert_eq!(pac_args[3], PACMAN_CONF_PATH);
}

#[test]
fn parse_thp_active_token_rejects_control_bidi_and_oversized_tokens() {
    assert_eq!(parse_thp_active_token("always [defer+madvise] never"), "defer+madvise");
    assert_eq!(parse_thp_active_token("[bad\u{202E}token]"), "unavailable");
    assert_eq!(parse_thp_active_token("[bad\x07tok]"), "unavailable");
    assert_eq!(parse_thp_active_token(&format!("[{}]", "a".repeat(33))), "unavailable");
    assert_eq!(parse_thp_active_token("[madvise;rm]"), "unavailable");
    assert!(validate_thp_mode("bad\u{202E}mode").unwrap_err().to_string().contains("badmode"));
}

#[test]
fn polkit_scripts_guard_against_symlinks_and_set_private_umask() {
    for script in [THP_APPLY_PKEXEC_SCRIPT, SYSCTL_APPLY_PKEXEC_SCRIPT] {
        assert!(script.starts_with("umask 077;"), "missing umask 077: {script}");
        assert!(script.contains("[ -L \"$2\" ]"), "missing symlink guard: {script}");
        assert!(script.contains("trap cleanup EXIT"), "missing EXIT trap: {script}");
        assert!(
            script.contains("if [ -n \"$orig\" ]; then rm -f -- \"$orig\"; fi;"),
            "missing empty-orig guard: {script}"
        );
    }
}

#[test]
fn parse_thp_active_token_handles_boundaries_whitespace_and_all_bidi() {
    let max_ok = "a".repeat(32);
    assert_eq!(parse_thp_active_token(&format!("[{max_ok}]")), max_ok);
    assert_eq!(
        parse_thp_active_token(&format!("[{}]", "a".repeat(33))),
        "unavailable"
    );
    assert_eq!(parse_thp_active_token("[A_z-0+9]"), "A_z-0+9");
    assert_eq!(
        parse_thp_active_token("  always\t[madvise]\r\nnever\u{00A0}"),
        "madvise"
    );
    // First valid bracketed token wins; malformed/empty preceding tokens are skipped.
    assert_eq!(parse_thp_active_token("[always] [madvise]"), "always");
    assert_eq!(parse_thp_active_token("[] [bad!tok] [never]"), "never");

    for invalid in [
        "",
        "   \t\r\n  ",
        "always madvise never",
        "[]",
        "[madvise",
        "madvise]",
        "[[madvise]]",
        "[mad vise]",
        "[a.b]",
        "[a:b]",
        "[../x]",
        "[a=b]",
        "[a\"b]",
        "[a'b]",
        "[a$b]",
        "[a`b]",
        "[a|b]",
        "[madviseé]",
        "[你好]",
    ] {
        assert_eq!(
            parse_thp_active_token(invalid),
            "unavailable",
            "expected unavailable for {invalid:?}"
        );
    }

    for ch in ALL_17_BIDI {
        let wrapped = format!("[mad{ch}vise]");
        assert_eq!(
            parse_thp_active_token(&wrapped),
            "unavailable",
            "bidi char {ch:?} must be rejected"
        );
    }
    for ctrl in ['\x00', '\x07', '\x0B', '\x0C', '\x1B', '\x7F', '\u{0085}', '\u{009F}'] {
        let wrapped = format!("[a{ctrl}b]");
        assert_eq!(
            parse_thp_active_token(&wrapped),
            "unavailable",
            "control char {ctrl:?} must be rejected"
        );
    }
}

#[test]
fn validate_and_render_thp_mode_sanitizes_bidi_controls_and_rejects_injections() {
    assert_eq!(validate_thp_mode("  madvise\r\n").ok(), Some("madvise"));
    assert_eq!(validate_thp_mode("\talways ").ok(), Some("always"));
    assert_eq!(validate_thp_mode("\nnever\t").ok(), Some("never"));

    for bad in [
        "",
        "   \r\n",
        "Madvise",
        "ALWAYS",
        "Never",
        "madvise\nw- /etc/passwd",
        "always; id",
        "never && reboot",
        "madvise\x00always",
        "madvise\u{202E}",
        "../madvise",
    ] {
        assert_err_contains(validate_thp_mode(bad), "invalid THP mode");
        assert_err_contains(render_thp_tmpfiles_conf(bad), "invalid THP mode");
    }

    for (mode, expected_defrag) in [
        ("madvise", "defer+madvise"),
        ("always", "madvise"),
        ("never", "never"),
    ] {
        let rendered_res = render_thp_tmpfiles_conf(mode);
        assert!(rendered_res.is_ok(), "failed to render THP mode {mode}");
        if let Ok(rendered) = rendered_res {
            assert!(rendered.ends_with('\n'));
            assert!(rendered.contains(&format!(
                "w- /sys/kernel/mm/transparent_hugepage/enabled - - - - {mode}\n"
            )));
            assert!(rendered.contains(&format!(
                "w- /sys/kernel/mm/transparent_hugepage/defrag - - - - {expected_defrag}\n"
            )));
            assert!(validate_ini_or_conf_text(&rendered).is_ok());
        }
    }

    for ch in ALL_17_BIDI {
        let raw = format!("x{ch}y");
        let res = validate_thp_mode(&raw);
        assert!(res.is_err());
        if let Err(err) = res {
            let msg = err.to_string();
            assert!(msg.contains("'xy'"), "missing stripped token for {ch:?}: {msg}");
            assert!(!msg.contains(ch), "bidi char {ch:?} leaked into {msg:?}");
        }
    }

    let ctrl_res = validate_thp_mode("bad\x1b[31m\n\r\t\x00\x07mode");
    assert!(ctrl_res.is_err());
    if let Err(err) = ctrl_res {
        let msg = err.to_string();
        assert!(msg.contains("'bad[31mmode'"), "unexpected sanitized msg: {msg}");
        for forbidden in ['\x1b', '\n', '\r', '\t', '\x00', '\x07'] {
            assert!(!msg.contains(forbidden), "control {forbidden:?} leaked");
        }
    }

    // Error display truncates at 32 Unicode scalar values AFTER stripping Bidi/controls.
    let bidi_prefix = "\u{202E}".repeat(5);
    let ascii_32 = "a".repeat(32);
    let padded_err = validate_thp_mode(&format!("{bidi_prefix}{ascii_32}Z"));
    assert_err_contains(padded_err, &format!("'{ascii_32}'"));
    let cjk_32 = "中".repeat(32);
    let cjk_res = validate_thp_mode(&"中".repeat(40));
    assert!(cjk_res.is_err());
    if let Err(err) = cjk_res {
        let msg = err.to_string();
        assert!(msg.contains(&format!("'{cjk_32}'")), "bad CJK cap: {msg}");
        assert!(!msg.contains(&"中".repeat(33)), "exceeded 32 scalar cap");
    }
}

#[test]
fn validate_sysctl_and_pacman_whitelists_enforce_exact_bounds() {
    assert!(validate_vm_tunables(0, 65_530, 10).is_ok());
    assert!(validate_vm_tunables(200, 2_147_483_642, 200).is_ok());

    assert_err_contains(validate_vm_tunables(201, 65_530, 10), "vm.swappiness");
    assert_err_contains(validate_vm_tunables(u32::MAX, 65_530, 10), "vm.swappiness");
    assert_err_contains(validate_vm_tunables(60, 0, 50), "vm.max_map_count");
    assert_err_contains(validate_vm_tunables(60, 65_529, 50), "vm.max_map_count");
    assert_err_contains(
        validate_vm_tunables(60, 2_147_483_643, 50),
        "vm.max_map_count",
    );
    assert_err_contains(validate_vm_tunables(60, u64::MAX, 50), "vm.max_map_count");
    assert_err_contains(
        validate_vm_tunables(60, 65_530, 0),
        "vm.vfs_cache_pressure",
    );
    assert_err_contains(
        validate_vm_tunables(60, 65_530, 9),
        "vm.vfs_cache_pressure",
    );
    assert_err_contains(
        validate_vm_tunables(60, 65_530, 201),
        "vm.vfs_cache_pressure",
    );
    assert_err_contains(
        validate_vm_tunables(60, 65_530, u32::MAX),
        "vm.vfs_cache_pressure",
    );

    let low_conf = render_sysctl_studio_conf(0, 65_530, 10);
    assert_eq!(
        low_conf,
        "# Managed by NiriDesk Studio · Virtual Memory & Gaming Mapping Tunables\n\
         vm.swappiness = 0\n\
         vm.max_map_count = 65530\n\
         vm.vfs_cache_pressure = 10\n"
    );
    assert!(validate_ini_or_conf_text(&low_conf).is_ok());

    let high_conf = render_sysctl_studio_conf(200, 2_147_483_642, 200);
    assert!(high_conf.contains("vm.swappiness = 200\n"));
    assert!(high_conf.contains("vm.max_map_count = 2147483642\n"));
    assert!(high_conf.contains("vm.vfs_cache_pressure = 200\n"));
    assert!(validate_ini_or_conf_text(&high_conf).is_ok());

    for ok_pd in [1, 5, 16, 32] {
        assert!(validate_pacman_parallel_downloads(ok_pd).is_ok());
    }
    for bad_pd in [0, 33, u32::MAX] {
        let res = validate_pacman_parallel_downloads(bad_pd);
        assert_err_contains(res, "ParallelDownloads");
        assert_err_contains(validate_pacman_parallel_downloads(bad_pd), "1..=32");
    }
}

#[test]
fn parse_pacman_conf_options_handles_sections_comments_crlf_and_bidi() {
    assert_eq!(parse_pacman_conf_options(""), (None, false));
    assert_eq!(
        parse_pacman_conf_options("# comment\n# Color\n# ParallelDownloads = 5\n"),
        (None, false)
    );

    // Keys outside `[options]` are ignored; CRLF and case-insensitive headers work.
    let before_and_crlf = "\
Color\r\n\
ParallelDownloads = 9\r\n\
[OPTIONS]\r\n\
Color\r\n\
ParallelDownloads=6\r\n\
[core]\r\n\
ParallelDownloads = 99\r\n";
    assert_eq!(parse_pacman_conf_options(before_and_crlf), (Some(6), true));

    // Inline comments, whitespace around header/assignment, and invalid subsequent values.
    let mixed = "\
[ options ] # main section\n\
Color # inline note\n\
ParallelDownloads   =   12 # fast\n\
ParallelDownloads = abc\n\
ParallelDownloads = -1\n\
ParallelDownloads = 99999999999999999999\n\
ParallelDownloads =\n\
ParallelDownloads = 5 = 6\n\
[]\n\
ParallelDownloads = 14\n\
[ ]\n\
ParallelDownloads = 20\n";
    // `[]` has len 2 so is not a section header; `[ ]` leaves `[options]` with empty section name.
    assert_eq!(parse_pacman_conf_options(mixed), (Some(14), true));

    // Parser does not clamp ParallelDownloads to 1..=32 (validation is separate).
    assert_eq!(
        parse_pacman_conf_options("[options]\nParallelDownloads = 0\n"),
        (Some(0), false)
    );
    assert_eq!(
        parse_pacman_conf_options("[options]\nParallelDownloads = 64\n"),
        (Some(64), false)
    );

    // Lookalike or Bidi-prefixed/suffixed tokens do not match.
    let spoofs = "\
[options]\n\
Color = 1\n\
color\n\
ColorX\n\
# Color\n\
\u{202E}Color\n\
\u{202E}ParallelDownloads = 5\n\
ParallelDownloads = 5\u{200B}\n";
    assert_eq!(parse_pacman_conf_options(spoofs), (None, false));

    // A later `[options]` block re-enters option parsing and keeps Color latched true.
    let repeated = "\
[options]\n\
Color\n\
ParallelDownloads = 4\n\
[core]\n\
Include = /etc/pacman.d/mirrorlist\n\
[options]\n\
ParallelDownloads = 9\n";
    assert_eq!(parse_pacman_conf_options(repeated), (Some(9), true));
}

#[test]
fn patch_pacman_conf_handles_duplicates_comments_and_section_isolation() {
    let dup_active = "\
[options]
  ParallelDownloads = 4 # fast
  ParallelDownloads = 7 # dup
  Color # pretty
  Color # dup

[custom]
Color
ParallelDownloads = 99
";
    let patched_on = patch_pacman_conf_options(dup_active, 10, true);
    assert_eq!(
        patched_on,
        "\
[options]
ParallelDownloads = 10
#ParallelDownloads = 7 # dup
Color
#Color # dup

[custom]
Color
ParallelDownloads = 99
"
    );
    assert_eq!(parse_pacman_conf_options(&patched_on), (Some(10), true));
    assert_eq!(patch_pacman_conf_options(&patched_on, 10, true), patched_on);

    let patched_off = patch_pacman_conf_options(dup_active, 3, false);
    assert_eq!(
        patched_off,
        "\
[options]
ParallelDownloads = 3
#ParallelDownloads = 7 # dup
#Color
#Color # dup

[custom]
Color
ParallelDownloads = 99
"
    );
    assert_eq!(parse_pacman_conf_options(&patched_off), (Some(3), false));

    // Commented duplicates: only first is uncommented; active takes precedence over commented.
    let commented_dups = "\
[options]
#ParallelDownloads = 3
#  ParallelDownloads = 5
#Color
# Color # alt
";
    let uncommented_first = patch_pacman_conf_options(commented_dups, 8, true);
    assert_eq!(
        uncommented_first,
        "\
[options]
ParallelDownloads = 8
#  ParallelDownloads = 5
Color
# Color # alt
"
    );
    let kept_commented = patch_pacman_conf_options(commented_dups, 8, false);
    assert!(kept_commented.contains("\n#Color\n"));
    assert!(kept_commented.contains("\n# Color # alt\n"));

    let active_plus_commented = "\
[options]
#ParallelDownloads = 2
ParallelDownloads = 4
";
    let updated = patch_pacman_conf_options(active_plus_commented, 6, false);
    assert_eq!(
        updated,
        "\
[options]
#ParallelDownloads = 2
ParallelDownloads = 6
"
    );

    // Lookalike comments are never hijacked; valid inline-commented keys are matched.
    let lookalikes = "\
[options]
#Colorful
#Color = yes
# Color note
#ParallelDownloadsX = 2
#ParallelDownloads
";
    let appended = patch_pacman_conf_options(lookalikes, 5, true);
    assert!(appended.contains("#Colorful\n"));
    assert!(appended.contains("#Color = yes\n"));
    assert!(appended.contains("# Color note\n"));
    assert!(appended.contains("#ParallelDownloadsX = 2\n"));
    assert!(appended.contains("#ParallelDownloads\n"));
    assert!(appended.contains("\nParallelDownloads = 5\nColor\n"));

    let inline_commented = "\
[options]
# ParallelDownloads = 4 # fast
# Color # note
";
    assert_eq!(
        patch_pacman_conf_options(inline_commented, 7, true),
        "[options]\nParallelDownloads = 7\nColor\n"
    );

    // Duplicate `[options]` section: only the first block is modified.
    let dup_sections = "\
[options]
Color
ParallelDownloads = 4

[options]
Color
ParallelDownloads = 9
";
    let first_only = patch_pacman_conf_options(dup_sections, 10, false);
    assert_eq!(
        first_only,
        "\
[options]
#Color
ParallelDownloads = 10

[options]
Color
ParallelDownloads = 9
"
    );
    // Exact prod parse behavior: parser re-enters the untouched second `[options]` block.
    assert_eq!(parse_pacman_conf_options(&first_only), (Some(9), true));
}

#[test]
fn patch_pacman_conf_handles_crlf_missing_options_blank_lines_and_bidi() {
    let crlf = "[options]\r\nHoldPkg = pacman glibc\r\n#Color\r\n\r\n[core]\r\nInclude = /etc/pacman.d/mirrorlist\r\n";
    let normalized = patch_pacman_conf_options(crlf, 8, true);
    assert!(!normalized.contains('\r'));
    assert_eq!(
        normalized,
        "[options]\nHoldPkg = pacman glibc\nColor\nParallelDownloads = 8\n\n[core]\nInclude = /etc/pacman.d/mirrorlist\n"
    );
    assert_eq!(parse_pacman_conf_options(&normalized), (Some(8), true));
    assert!(validate_ini_or_conf_text(&normalized).is_ok());

    assert_eq!(
        patch_pacman_conf_options("", 4, false),
        "[options]\nParallelDownloads = 4\n"
    );
    assert_eq!(
        patch_pacman_conf_options("", 4, true),
        "[options]\nParallelDownloads = 4\nColor\n"
    );

    let no_options = "# top\n[core]\nInclude = x";
    assert_eq!(
        patch_pacman_conf_options(no_options, 6, false),
        "[options]\nParallelDownloads = 6\n\n# top\n[core]\nInclude = x\n"
    );
    assert_eq!(
        patch_pacman_conf_options(no_options, 6, true),
        "[options]\nParallelDownloads = 6\nColor\n\n# top\n[core]\nInclude = x\n"
    );

    let empty_options = "[options]\n\n[core]\nInclude = x\n";
    assert_eq!(
        patch_pacman_conf_options(empty_options, 5, true),
        "[options]\nParallelDownloads = 5\nColor\n\n[core]\nInclude = x\n"
    );

    assert_eq!(
        patch_pacman_conf_options("[options]\nHoldPkg = pacman", 5, false),
        "[options]\nHoldPkg = pacman\nParallelDownloads = 5\n"
    );

    // Case-insensitive header and Bidi-spoofed lines stay intact while real options are added.
    let bidi_doc = "[OPTIONS]\n# note \u{202E}safe\n\u{202E}Color\n\n[extra]\nInclude = /etc/pacman.d/mirrorlist\n";
    let bidi_patched = patch_pacman_conf_options(bidi_doc, 6, true);
    assert!(bidi_patched.starts_with("[OPTIONS]\n# note \u{202E}safe\n\u{202E}Color\nParallelDownloads = 6\nColor\n\n[extra]\n"));
    assert_eq!(parse_pacman_conf_options(&bidi_patched), (Some(6), true));
}

#[test]
fn probe_kernel_tunables_degrades_on_invalid_utf8_oversized_and_bad_values() {
    let tmp = unique_tmp_dir("kt-degrade");
    let thp = tmp.join("thp");
    let vm = tmp.join("vm");
    assert!(fs::create_dir_all(&thp).is_ok());
    assert!(fs::create_dir_all(&vm).is_ok());

    assert!(fs::write(thp.join("enabled"), [0xFF_u8, 0xFE_u8]).is_ok());
    assert!(fs::write(thp.join("defrag"), "[madvise\u{202E}bad]\n").is_ok());
    assert!(fs::write(vm.join("swappiness"), "abc\n").is_ok());
    assert!(fs::write(vm.join("max_map_count"), "99999999999999999999999\n").is_ok());
    assert!(fs::write(vm.join("vfs_cache_pressure"), "-5\n").is_ok());
    let pac = tmp.join("pacman.conf");
    assert!(fs::write(&pac, [0x80_u8, 0x81_u8]).is_ok());

    let bad = probe_kernel_tunables_at(&thp, &vm, &pac);
    assert_eq!(bad.thp_enabled, "unavailable");
    assert_eq!(bad.thp_defrag, "unavailable");
    assert_eq!(bad.vm_swappiness, None);
    assert_eq!(bad.vm_max_map_count, None);
    assert_eq!(bad.vm_vfs_cache_pressure, None);
    assert_eq!(bad.pacman_parallel_downloads, None);
    assert!(!bad.pacman_color_enabled);

    // Oversized sysfs (> 4096 bytes) and pacman.conf (> 512 KiB) fail closed to defaults.
    let big_thp = format!("[madvise]{}", " ".repeat(4090));
    let big_pac = format!("[options]\nColor\nParallelDownloads = 8\n# {}\n", "x".repeat(512 * 1024));
    assert!(fs::write(thp.join("enabled"), big_thp).is_ok());
    assert!(fs::write(&pac, big_pac).is_ok());
    assert!(fs::write(vm.join("swappiness"), "180\r\n").is_ok());

    let capped = probe_kernel_tunables_at(&thp, &vm, &pac);
    assert_eq!(capped.thp_enabled, "unavailable");
    assert_eq!(capped.vm_swappiness, Some(180));
    assert_eq!(capped.pacman_parallel_downloads, None);
    assert!(!capped.pacman_color_enabled);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn polkit_arg_builders_reject_unsafe_staged_files_and_avoid_shell_for_pacman() {
    let tmp = unique_tmp_dir("kt-polkit");
    let missing = tmp.join("missing.conf");
    let dir = tmp.join("subdir");
    assert!(fs::create_dir_all(&dir).is_ok());

    let bad_perm = tmp.join("world-readable.conf");
    assert!(fs::write(&bad_perm, "ok\n").is_ok());
    assert!(fs::set_permissions(&bad_perm, fs::Permissions::from_mode(0o644)).is_ok());

    let good_target = tmp.join("target.conf");
    assert!(fs::write(&good_target, "ok\n").is_ok());
    assert!(fs::set_permissions(&good_target, fs::Permissions::from_mode(0o600)).is_ok());
    let link = tmp.join("link.conf");
    assert!(symlink(&good_target, &link).is_ok());

    for unsafe_path in [&missing, &dir, &bad_perm, &link] {
        assert!(build_thp_polkit_args(unsafe_path).is_err());
        assert!(build_sysctl_polkit_args(unsafe_path).is_err());
        assert!(build_pacman_polkit_args(unsafe_path).is_err());
    }

    let staged_res = write_staged_polkit_file(b"test\n");
    assert!(staged_res.is_ok());
    if let Ok(staged) = staged_res {
        let staged_str = staged.file_path.to_string_lossy().into_owned();
        assert_eq!(
            build_thp_polkit_args(&staged.file_path).ok(),
            Some(vec![
                "/usr/bin/sh".to_string(),
                "-euc".to_string(),
                THP_APPLY_PKEXEC_SCRIPT.to_string(),
                "niridesk-thp-apply".to_string(),
                staged_str.clone(),
                THP_TMPFILES_PATH.to_string(),
            ])
        );
        assert_eq!(
            build_sysctl_polkit_args(&staged.file_path).ok(),
            Some(vec![
                "/usr/bin/sh".to_string(),
                "-euc".to_string(),
                SYSCTL_APPLY_PKEXEC_SCRIPT.to_string(),
                "niridesk-sysctl-apply".to_string(),
                staged_str.clone(),
                SYSCTL_STUDIO_PATH.to_string(),
            ])
        );
        assert_eq!(
            build_pacman_polkit_args(&staged.file_path).ok(),
            Some(vec![
                "install".to_string(),
                "-Dm0644".to_string(),
                staged_str,
                PACMAN_CONF_PATH.to_string(),
            ])
        );
    }

    let _ = fs::remove_dir_all(&tmp);
}
