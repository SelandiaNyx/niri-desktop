//! Byte-for-byte temporary configurations only. Direct and included source
//! layouts exercise the same parser without launching a package manager.

use super::*;

const DIRECT: &str = "[extra]\nServer = https://one.example/Arch/$repo/os/$arch\n";
const INCLUDED: &str = "[extra]\nInclude = /etc/pacman.d/mirrorlist\n";

fn values(parallel_downloads: u32, color: bool) -> Values {
    Values {
        parallel_downloads,
        color,
    }
}

fn check(before: &str, after: &str, next: Values) {
    let parsed = parse(before).unwrap();
    let rendered = parsed.render(next).unwrap();
    assert_eq!(rendered, after);
    assert_eq!(parse(after).unwrap().values(), next);
    validate_change(Some(before), Some(after)).unwrap();
    validate_change(Some(after), Some(before)).unwrap();
}

#[test]
fn defaults_are_not_presets_and_empty_content_is_never_created() {
    let text = format!("[options]\n# ParallelDownloads = 5\n# Color example\n{DIRECT}");
    let parsed = parse(&text).unwrap();
    assert_eq!(parsed.values(), values(DEFAULT_DOWNLOADS, false));
    assert!(!parsed.explicit_downloads());
    assert!(!parsed.uses_mirrors());
    assert_eq!(parsed.render(values(1, false)).unwrap(), text);
    check(
        &text,
        &format!(
            "[options]\nColor\nParallelDownloads = 8\n# ParallelDownloads = 5\n# Color example\n{DIRECT}"
        ),
        values(8, true),
    );
    check(
        "[options]",
        "[options]\nColor\nParallelDownloads = 2",
        values(2, true),
    );
    assert!(parse("").is_err());
    assert!(validate_change(None, Some(&text)).is_err());
    assert!(validate_change(Some(&text), None).is_err());
}

#[test]
fn editing_numbers_and_flags_retains_all_custom_bytes() {
    let head = "# 说明\r\n[options]  \r\nArchitecture = auto\r\nSigLevel = Required DatabaseOptional\nHookDir = /etc/custom-hooks\n";
    let tail = "\t \r\n# Color is optional\n[core]\nInclude = /etc/pacman.d/mirrorlist";
    let before = format!("{head}\tColor  \n   ParallelDownloads\t=\t5{tail}");
    let after = format!("{head}#\tColor  \n   ParallelDownloads\t=\t32{tail}");
    let parsed = parse(&before).unwrap();
    assert!(parsed.explicit_downloads());
    assert!(parsed.uses_mirrors());
    check(&before, &after, values(32, false));
    check(&after, &before, values(5, true));
}

#[test]
fn edits_at_the_same_offset_are_ordered_and_preserve_line_endings() {
    check(
        "[options]\nColor\n",
        "[options]\nParallelDownloads = 3\n#Color\n",
        values(3, false),
    );
    check(
        "[options]\r\n# Color",
        "[options]\r\nParallelDownloads = 3\r\n Color",
        values(3, true),
    );
    check(
        "[options]\r\n# owner\n",
        "[options]\r\nColor\r\nParallelDownloads = 3\r\n# owner\n",
        values(3, true),
    );
    check(
        "[options]\n#Color\n#Color",
        "[options]\nColor\n#Color",
        values(1, true),
    );
}

#[test]
fn ambiguous_unsupported_or_redirected_layouts_are_not_writable() {
    for text in [
        "",
        "[OPTIONS]\nColor",
        "[options]\n[options]\nColor",
        "[options]\nColor\nColor",
        "[options]\nParallelDownloads=2\nParallelDownloads = 3",
        "[options]\nColor = true",
        "[options]\nColor #active",
        "[options]\nColor\n[extra]\nParallelDownloads=1",
        "[options]\nParallelDownloads=0",
        "[options]\nParallelDownloads = -1",
        "[options]\nParallelDownloads = 33",
        "[options]\nParallelDownloads = 05",
        "[options]\nParallelDownloads = +5",
        "[options]\nParallelDownloads = 1 #one",
        "[options]\nParallelDownloads = 5\rColor",
        "[options]\nInclude = /etc/pacman.conf",
        "[options]\nInclude = /etc/pacman.d/mirrorlist",
        "[options]\nArchitecture=auto\n[extra]\nInclude = /etc/pacman.d/*.conf",
        "[options]\nArchitecture=auto\n[extra]\nInclude = /etc/pacman.d/mirrorlist\nServer = https://x.example",
        "[options]\nSigLevel = Never",
        "[options]\nXferCommand = /bin/echo foo",
        "[options]\n#\u{202e}",
        "[options]\n#\0",
    ] {
        assert!(parse(text).is_err(), "{text:?}");
        assert!(validate_change(Some(text), Some("[options]\nColor")).is_err());
    }
    let file = parse("[options]\n").unwrap();
    for n in [0, 33, u32::MAX] {
        assert_eq!(file.render(values(n, false)), Err(Issue::UnsupportedValue));
    }
}

#[test]
fn raw_submissions_may_not_rewrite_a_source_hook_or_comments() {
    let before = format!(
        "[options]\nArchitecture = auto\nHookDir = /etc/hooks\n# local\nColor\nParallelDownloads=4\nSigLevel = Required\n{INCLUDED}"
    );
    let revised = parse(&before).unwrap().render(values(8, false)).unwrap();
    for bad in [
        revised.replace("Architecture = auto", "Architecture = x86_64"),
        revised.replace("HookDir = /etc/hooks", "HookDir = /unsafe"),
        revised.replace("# local", "# new"),
        revised.replace("SigLevel = Required", "SigLevel = Optional"),
        revised.replace(INCLUDED, DIRECT),
        revised.replace("extra", "core"),
        revised.replace(
            INCLUDED,
            &format!("{INCLUDED}[custom]\nServer = file:///repo\n"),
        ),
        revised.replace("Downloads=", "Downloads = "),
        revised.replace("#Color", "# Color"),
        revised.replace('\n', "\r\n"),
        revised.trim_end().to_owned(),
        format!("{revised}# append\n"),
        format!("{revised}XferCommand = /bin/true\n"),
    ] {
        assert!(validate_change(Some(&before), Some(&bad)).is_err(), "{bad}");
        assert!(validate_change(Some(&bad), Some(&before)).is_err());
    }
}

#[test]
fn all_valid_values_and_undo_preserve_exact_non_setting_text() {
    for nl in ["\n", "\r\n"] {
        for color in [
            "",
            "Color\n",
            "#Color\n",
            "\tColor  \n",
            "#  Color\n",
            " #Color\n",
        ] {
            for downloads in [
                "",
                "# ParallelDownloads = 9\n",
                "ParallelDownloads=1\n",
                "  ParallelDownloads = 5 \n",
            ] {
                let file =
                    format!("[options]\n{color}{downloads}Architecture = auto\n# note\n{INCLUDED}")
                        .replace('\n', nl);
                let parsed = parse(&file).unwrap();
                for limit in [1, 7, MAX_DOWNLOADS] {
                    for on in [false, true] {
                        let next = values(limit, on);
                        let after = parsed.render(next).unwrap();
                        assert!(after.ends_with(
                            &format!("Architecture = auto\n# note\n{INCLUDED}").replace('\n', nl)
                        ));
                        check(&file, &after, next);
                    }
                }
            }
        }
    }
}
