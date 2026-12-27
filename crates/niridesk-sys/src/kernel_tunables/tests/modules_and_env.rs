//! Unit tests for `kernel_tunables` covering `pacman.conf` parsing/patching
//! and Polkit staging script / argument safety checks.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

use super::super::polkit_apply::{SYSCTL_APPLY_PKEXEC_SCRIPT, THP_APPLY_PKEXEC_SCRIPT};
use super::super::*;
use super::unique_tmp_dir;
use crate::system_ops::{validate_ini_or_conf_text, write_staged_polkit_file};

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
