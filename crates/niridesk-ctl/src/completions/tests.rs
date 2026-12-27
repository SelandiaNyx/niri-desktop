//! Unit tests covering `CompletionShell` parsing, registry integrity, subcommand coverage,
//! shell syntax checks, and adversarial escaping/Bidi/control/Unicode-whitespace matrices.

use std::collections::HashSet;
use std::io::Write;
use std::process::{Command, Stdio};

use niridesk_ipc::{DockEdge, PerfMode, RailStyle, StudioTab, UiLocale};

use super::commands::{COMMANDS, resolve_arg_values};
use super::generators::{
    escape_bash_dq, escape_fish_sq, escape_zsh_desc, escape_zsh_sq, escape_zsh_word,
};
use super::specs::{ArgValues, GLOBAL_FLAGS};
use super::{CompletionShell, generate_completion};

type EscaperEntry<'a> = (&'a str, fn(&str) -> String);

/// Canonical 17 invisible Unicode Bidi/format code points (`niridesk_design::tokens`).
const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

/// Non-ASCII Unicode whitespace code points (`char::is_whitespace`).
const UNICODE_WHITESPACE: [char; 17] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{3000}',
];

const C0_DEL_C1_COUNT: usize = 32 + 1 + 32;
const MAX_TERMINAL_DISPLAY_CHARS: usize = 4096;

const REQUIRED_SUBCOMMANDS: &[&str] = &[
    "ping",
    "status",
    "launcher",
    "clipboard",
    "windows",
    "commands",
    "deck",
    "island",
    "notifications",
    "notifications-clear",
    "dnd",
    "ai",
    "power",
    "theme-reload",
    "theme-toggle",
    "night-light-toggle",
    "mode",
    "rail-style",
    "dock-edge",
    "locale",
    "studio",
    "ocr",
    "record",
    "lock",
    "doctor",
    "monkey",
    "completions",
];

const _: () = {
    assert!(CompletionShell::ALL.len() == 3);
    assert!(CANONICAL_17_BIDI.len() == 17);
    assert!(C0_DEL_C1_COUNT == 65);
    assert!(UNICODE_WHITESPACE.len() == 17);
    assert!(!REQUIRED_SUBCOMMANDS.is_empty());
};

fn c0_del_c1_chars() -> Vec<char> {
    let mut out = Vec::with_capacity(C0_DEL_C1_COUNT);
    out.extend((0x00u8..=0x1Fu8).map(char::from));
    out.push('\u{007F}');
    out.extend((0x80u8..=0x9Fu8).map(char::from));
    out
}

fn all_escapers() -> [EscaperEntry<'static>; 5] {
    [
        ("bash_dq", escape_bash_dq),
        ("fish_sq", escape_fish_sq),
        ("zsh_sq", escape_zsh_sq),
        ("zsh_desc", escape_zsh_desc),
        ("zsh_word", escape_zsh_word),
    ]
}

#[test]
fn completion_shell_parsing_accepts_all_three_shells_only() {
    for shell in CompletionShell::ALL {
        assert_eq!(CompletionShell::from_slug(shell.as_slug()), Some(shell));
    }
    assert_eq!(CompletionShell::from_slug("BASH"), Some(CompletionShell::Bash));
    assert_eq!(CompletionShell::from_slug("Fish"), Some(CompletionShell::Fish));
    assert_eq!(CompletionShell::from_slug("zsh"), Some(CompletionShell::Zsh));
    assert_eq!(CompletionShell::from_slug("  bash  "), Some(CompletionShell::Bash));
    assert_eq!(CompletionShell::from_slug("\tFiSh\n"), Some(CompletionShell::Fish));
    assert_eq!(
        CompletionShell::from_slug("\u{00A0}zsh\u{3000}"),
        Some(CompletionShell::Zsh)
    );
    assert_eq!(CompletionShell::from_slug("powershell"), None);
    assert_eq!(CompletionShell::from_slug(""), None);
    assert_eq!(CompletionShell::from_slug("   \t\n  "), None);
    assert_eq!(CompletionShell::from_slug("bash\0"), None);
    assert_eq!(CompletionShell::from_slug("\u{202E}bash"), None);
    assert_eq!(CompletionShell::from_slug("bash\u{200B}"), None);
}

#[test]
fn commands_registry_has_unique_clean_entries_and_complete_ipc_domains() {
    let mut names = HashSet::new();
    for spec in COMMANDS {
        assert!(!spec.name.is_empty());
        assert!(!spec.desc.is_empty());
        assert!(
            names.insert(spec.name),
            "duplicate subcommand '{}' in COMMANDS",
            spec.name
        );
        assert!(
            !spec.name.chars().any(|c| c.is_control() || CANONICAL_17_BIDI.contains(&c)),
            "control/Bidi char in command name '{}'",
            spec.name
        );
        assert!(
            !spec.desc.chars().any(|c| c.is_control() || CANONICAL_17_BIDI.contains(&c)),
            "control/Bidi char in command desc '{}'",
            spec.name
        );

        let mut longs = HashSet::new();
        for flag in spec.flags {
            assert!(flag.long.starts_with("--"), "bad long flag '{}'", flag.long);
            assert!(
                longs.insert(flag.long),
                "duplicate flag '{}' on '{}'",
                flag.long,
                spec.name
            );
            if let Some(short) = flag.short {
                assert!(short.starts_with('-') && short.len() == 2, "bad short flag '{short}'");
            }
            assert!(!flag.desc.is_empty());
        }
    }

    for flag in GLOBAL_FLAGS {
        assert!(flag.long.starts_with("--"));
        assert!(!flag.desc.is_empty());
    }

    let tabs = resolve_arg_values(ArgValues::StudioTabs);
    for tab in StudioTab::ALL {
        assert!(tabs.contains(&tab.as_slug()));
    }
    let edges = resolve_arg_values(ArgValues::DockEdges);
    for edge in DockEdge::ALL {
        assert!(edges.contains(&edge.as_slug()));
    }
    let styles = resolve_arg_values(ArgValues::RailStyles);
    for style in RailStyle::ALL {
        assert!(styles.contains(&style.as_slug()));
    }
    let locales = resolve_arg_values(ArgValues::Locales);
    for loc in UiLocale::ALL {
        assert!(locales.contains(&loc.as_code()));
    }
    assert!(locales.contains(&"toggle"));
    let modes = resolve_arg_values(ArgValues::PerfModes);
    for mode in PerfMode::ALL {
        assert!(modes.contains(&mode.as_slug()));
    }
    let shells = resolve_arg_values(ArgValues::Shells);
    for shell in CompletionShell::ALL {
        assert!(shells.contains(&shell.as_slug()));
    }
}

#[test]
fn all_shells_cover_every_required_subcommand_and_argument_domain() {
    for shell in CompletionShell::ALL {
        let script = generate_completion(shell);
        assert!(!script.trim().is_empty(), "{shell:?} script was empty");
        for cmd in REQUIRED_SUBCOMMANDS {
            assert!(
                script.contains(cmd),
                "{shell:?} completion missing subcommand '{cmd}'"
            );
        }
        for mode in ["focus", "gaming", "presentation", "eco", "undo"] {
            assert!(
                script.contains(mode),
                "{shell:?} completion missing mode '{mode}'"
            );
        }
        for edge in ["left", "right", "top", "bottom"] {
            assert!(
                script.contains(edge),
                "{shell:?} completion missing dock-edge '{edge}'"
            );
        }
        for loc in ["zh_CN", "en_US"] {
            assert!(
                script.contains(loc),
                "{shell:?} completion missing locale '{loc}'"
            );
        }
        for style in ["floating", "unified", "floating_islands", "unified_spine"] {
            assert!(
                script.contains(style),
                "{shell:?} completion missing rail-style '{style}'"
            );
        }
        for tab in StudioTab::ALL {
            assert!(
                script.contains(tab.as_slug()),
                "{shell:?} completion missing studio tab '{}'",
                tab.as_slug()
            );
        }
        for perf in PerfMode::ALL {
            assert!(
                script.contains(perf.as_slug()),
                "{shell:?} completion missing perf mode '{}'",
                perf.as_slug()
            );
        }
        let card_token = match shell {
            CompletionShell::Fish => "-l card",
            CompletionShell::Bash | CompletionShell::Zsh => "--card",
        };
        assert!(
            script.contains(card_token),
            "{shell:?} completion missing {card_token} flag"
        );
        for target_shell in ["bash", "fish", "zsh"] {
            assert!(
                script.contains(target_shell),
                "{shell:?} completion missing target shell '{target_shell}'"
            );
        }
    }
}

#[test]
fn generated_bash_script_passes_bash_n_and_fish_zsh_have_valid_structure() {
    let bash_script = generate_completion(CompletionShell::Bash);
    assert!(bash_script.contains("_niridesk_ctl_completions"));
    assert!(bash_script.contains("complete -F _niridesk_ctl_completions niridesk-ctl"));
    let status = Command::new("bash")
        .arg("-n")
        .stdin(Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            child
                .stdin
                .as_mut()
                .expect("stdin piped")
                .write_all(bash_script.as_bytes())?;
            child.wait()
        })
        .expect("invoke bash -n");
    assert!(status.success(), "bash -n failed on generated completion script");

    let fish_script = generate_completion(CompletionShell::Fish);
    assert!(fish_script.starts_with("# fish completion for niridesk-ctl\n"));
    assert!(fish_script.contains("complete -c niridesk-ctl -f"));
    assert!(fish_script.contains("__fish_use_subcommand"));
    assert!(fish_script.contains("__fish_seen_subcommand_from studio"));
    if Command::new("fish")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok()
    {
        let fish_status = Command::new("fish")
            .arg("-n")
            .stdin(Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                child
                    .stdin
                    .as_mut()
                    .expect("stdin piped")
                    .write_all(fish_script.as_bytes())?;
                child.wait()
            })
            .expect("invoke fish -n");
        assert!(fish_status.success(), "fish -n failed on generated completion script");
    }

    let zsh_script = generate_completion(CompletionShell::Zsh);
    assert!(zsh_script.starts_with("#compdef niridesk-ctl\n"));
    assert!(zsh_script.contains("_niridesk_ctl() {"));
    assert!(zsh_script.contains("_arguments -C"));
    assert!(zsh_script.contains("_describe -t commands"));
    assert!(zsh_script.contains("_niridesk_ctl \"$@\""));
    assert_eq!(zsh_script.matches('\'').count() % 2, 0, "unbalanced single quotes in zsh");

    assert!(bash_script.contains("--socket|-s|--report|--bundle|-b"));
    assert!(bash_script.contains("--preset|-p)"));
    assert!(bash_script.contains("--card|-c)"));
    for flag in [
        "--seed",
        "--rounds",
        "--count",
        "-n",
        "--limit",
        "--opacity",
        "--font-scale",
        "--dbus-address",
        "--jitter-max-ms",
        "--journal-lines",
    ] {
        assert!(
            bash_script.contains(flag),
            "bash completion missing value-taking flag '{flag}'"
        );
    }
    for preset in niridesk_design::all_presets() {
        assert!(
            bash_script.contains(preset.id),
            "bash completion missing preset '{}' for --preset|-p",
            preset.id
        );
    }
}

#[test]
fn bash_completion_prev_case_handles_value_taking_flags_at_runtime() {
    let bash_script = generate_completion(CompletionShell::Bash);
    let probe = format!(
        "{bash_script}\n\
         check_empty() {{\n\
             local cmd=\"$1\" flag=\"$2\" cur=\"${{3:-}}\"\n\
             COMP_WORDS=(niridesk-ctl \"$cmd\" \"$flag\" \"$cur\")\n\
             COMP_CWORD=3\n\
             COMPREPLY=()\n\
             _niridesk_ctl_completions\n\
             if (( ${{#COMPREPLY[@]}} != 0 )); then\n\
                 echo \"expected empty COMPREPLY for $cmd $flag, got: ${{COMPREPLY[*]}}\" >&2\n\
                 exit 1\n\
             fi\n\
         }}\n\
         check_empty studio --card\n\
         check_empty studio -c\n\
         check_empty monkey --seed\n\
         check_empty monkey --rounds\n\
         check_empty monkey --dbus-address\n\
         check_empty monkey --jitter-max-ms\n\
         check_empty events --count\n\
         check_empty events -n\n\
         check_empty events --limit\n\
         check_empty theme-reload --opacity\n\
         check_empty theme-reload --font-scale\n\
         check_empty doctor --journal-lines\n\
         for flag in --preset -p; do\n\
             COMP_WORDS=(niridesk-ctl theme-reload \"$flag\" \"miku_\")\n\
             COMP_CWORD=3\n\
             COMPREPLY=()\n\
             _niridesk_ctl_completions\n\
             if (( ${{#COMPREPLY[@]}} == 0 )); then\n\
                 echo \"expected preset matches for $flag miku_\" >&2\n\
                 exit 1\n\
             fi\n\
             for item in \"${{COMPREPLY[@]}}\"; do\n\
                 case \"$item\" in\n\
                     miku_*) ;;\n\
                     *) echo \"unexpected preset match '$item' for $flag\" >&2; exit 1 ;;\n\
                 esac\n\
             done\n\
         done\n"
    );
    let output = Command::new("bash")
        .arg("-c")
        .arg(&probe)
        .output()
        .expect("invoke bash runtime completion check");
    assert!(
        output.status.success(),
        "bash completion runtime check failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn completion_escapers_neutralize_shell_metacharacters_and_bash_completes_bundle() {
    let bash_script = generate_completion(CompletionShell::Bash);
    assert!(bash_script.contains("--socket|-s|--report|--bundle|-b"));

    assert_eq!(escape_bash_dq("a\"b$c`d\\e\n"), "a\\\"b\\$c\\`d\\\\e ");
    assert_eq!(escape_fish_sq("it's \\a\u{202E}test\n"), "it\\'s \\\\atest ");
    assert_eq!(escape_zsh_sq("it's\n\x07ok"), "it'\\''s ok");
    assert_eq!(escape_zsh_desc("a:b[c]d'e\\f"), "a\\:b\\[c\\]d'\\''e\\\\f");
    assert_eq!(escape_zsh_word("a(b)c:d e'f\\g"), "a\\(b\\)c\\:d\\ e'\\''f\\\\g");

    // Shell-injection payloads must not leave unescaped metacharacters for each quoting context.
    assert_eq!(escape_bash_dq("$(id)`whoami`"), "\\$(id)\\`whoami\\`");
    assert_eq!(
        escape_fish_sq("'; rm -rf /; '"),
        "\\'; rm -rf /; \\'"
    );
    assert_eq!(
        escape_zsh_sq("'; $(id); '"),
        "'\\''; $(id); '\\''"
    );
    assert_eq!(
        escape_zsh_desc("cmd:evil[0]'\\x"),
        "cmd\\:evil\\[0\\]'\\''\\\\x"
    );
    assert_eq!(
        escape_zsh_word("a b:c(d)'\\e"),
        "a\\ b\\:c\\(d\\)'\\''\\\\e"
    );
}

#[test]
fn escapers_strip_all_17_bidi_handle_65_controls_preserve_unicode_ws_and_cap_length() {
    let controls = c0_del_c1_chars();
    assert_eq!(controls.len(), C0_DEL_C1_COUNT);

    for (name, escaper) in all_escapers() {
        // Canonical 17 Bidi/invisible format chars are always stripped.
        for ch in CANONICAL_17_BIDI {
            let input = format!("L{ch}R");
            assert_eq!(escaper(&input), "LR", "{name} failed to strip U+{:04X}", ch as u32);
        }

        // All 65 C0/DEL/C1 controls: \r, \n, \t, U+0085 collapse to single space (escaped as
        // `\ ` by `zsh_word`); remaining 61 controls are dropped.
        let space = if name == "zsh_word" { "\\ " } else { " " };
        for &ch in &controls {
            let input = format!("A{ch}B");
            let expected = if matches!(ch, '\r' | '\n' | '\t' | '\u{0085}') {
                format!("A{space}B")
            } else {
                "AB".to_string()
            };
            assert_eq!(
                escaper(&input),
                expected,
                "{name} mis-handled control U+{:04X}",
                ch as u32
            );
        }

        // Consecutive control whitespace runs collapse to one space.
        assert_eq!(
            escaper("X\r\n\t\u{0085}Y"),
            format!("X{space}Y"),
            "{name} failed collapse"
        );

        // Non-ASCII Unicode whitespace is preserved (not control, not Bidi).
        for ch in UNICODE_WHITESPACE {
            let input = format!("P{ch}Q");
            assert_eq!(
                escaper(&input),
                input,
                "{name} altered Unicode whitespace U+{:04X}",
                ch as u32
            );
        }

        // Truncation ceiling prevents flooding generated completion scripts.
        let oversized = "x".repeat(MAX_TERMINAL_DISPLAY_CHARS + 512);
        assert_eq!(
            escaper(&oversized).len(),
            MAX_TERMINAL_DISPLAY_CHARS,
            "{name} exceeded display char cap"
        );
    }
}
