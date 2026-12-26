//! Unit tests covering `CompletionShell` parsing, subcommand coverage, and syntax checks.

use std::process::{Command, Stdio};

use niridesk_ipc::StudioTab;

use super::{CompletionShell, generate_completion};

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

#[test]
fn completion_shell_parsing_accepts_all_three_shells_only() {
    for shell in CompletionShell::ALL {
        assert_eq!(CompletionShell::from_slug(shell.as_slug()), Some(shell));
    }
    assert_eq!(CompletionShell::from_slug("BASH"), Some(CompletionShell::Bash));
    assert_eq!(CompletionShell::from_slug("Fish"), Some(CompletionShell::Fish));
    assert_eq!(CompletionShell::from_slug("zsh"), Some(CompletionShell::Zsh));
    assert_eq!(CompletionShell::from_slug("powershell"), None);
    assert_eq!(CompletionShell::from_slug(""), None);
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
            use std::io::Write;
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
    if Command::new("fish").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok() {
        let fish_status = Command::new("fish")
            .arg("-n")
            .stdin(Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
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
}

#[test]
fn completion_escapers_neutralize_shell_metacharacters_and_bash_completes_bundle() {
    use super::generators::{
        escape_bash_dq, escape_fish_sq, escape_zsh_desc, escape_zsh_sq, escape_zsh_word,
    };

    let bash_script = generate_completion(CompletionShell::Bash);
    assert!(bash_script.contains("--socket|-s|--report|--bundle|-b"));

    assert_eq!(escape_bash_dq("a\"b$c`d\\e\n"), "a\\\"b\\$c\\`d\\\\e ");
    assert_eq!(escape_fish_sq("it's \\a\u{202E}test\n"), "it\\'s \\\\atest ");
    assert_eq!(escape_zsh_sq("it's\n\x07ok"), "it'\\''s ok");
    assert_eq!(escape_zsh_desc("a:b[c]d'e\\f"), "a\\:b\\[c\\]d'\\''e\\\\f");
    assert_eq!(escape_zsh_word("a(b)c:d e'f\\g"), "a\\(b\\)c\\:d\\ e'\\''f\\\\g");
}
