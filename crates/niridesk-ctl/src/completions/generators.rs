//! Bash, Fish, and Zsh completion script emitters driven by [`super::commands::COMMANDS`].

use super::commands::{COMMANDS, flag_tokens, resolve_arg_values};
use super::specs::{ArgValues, CompletionShell, GLOBAL_FLAGS};

/// Generate a complete, standalone completion script for `shell`.
pub fn generate_completion(shell: CompletionShell) -> String {
    match shell {
        CompletionShell::Bash => generate_bash_completion(),
        CompletionShell::Fish => generate_fish_completion(),
        CompletionShell::Zsh => generate_zsh_completion(),
    }
}

fn generate_bash_completion() -> String {
    let subcommands = COMMANDS
        .iter()
        .map(|c| c.name)
        .collect::<Vec<_>>()
        .join(" ");
    let global_flags = flag_tokens(GLOBAL_FLAGS).join(" ");

    let mut out = String::with_capacity(4096);
    out.push_str("# bash completion for niridesk-ctl\n");
    out.push_str("_niridesk_ctl_completions() {\n");
    out.push_str("    local cur prev words cword cmd=\"\" i tok\n");
    out.push_str("    cur=\"${COMP_WORDS[COMP_CWORD]}\"\n");
    out.push_str("    prev=\"\"\n");
    out.push_str("    if (( COMP_CWORD > 0 )); then\n");
    out.push_str("        prev=\"${COMP_WORDS[COMP_CWORD-1]}\"\n");
    out.push_str("    fi\n");
    out.push_str("    words=(\"${COMP_WORDS[@]}\")\n");
    out.push_str("    cword=\"$COMP_CWORD\"\n\n");
    out.push_str("    case \"$prev\" in\n");
    out.push_str("        --socket|-s|--report)\n");
    out.push_str("            COMPREPLY=( $(compgen -f -- \"$cur\") )\n");
    out.push_str("            return 0\n");
    out.push_str("            ;;\n");
    out.push_str("        --edge|--rail-edge)\n");
    out.push_str("            COMPREPLY=( $(compgen -W \"left right top bottom\" -- \"$cur\") )\n");
    out.push_str("            return 0\n");
    out.push_str("            ;;\n");
    out.push_str("        --eye-care)\n");
    out.push_str("            COMPREPLY=( $(compgen -W \"standard comfort night_warm\" -- \"$cur\") )\n");
    out.push_str("            return 0\n");
    out.push_str("            ;;\n");
    out.push_str("        --corner|--corner-profile)\n");
    out.push_str("            COMPREPLY=( $(compgen -W \"architectural_crisp soft_tactile technical_chamfer\" -- \"$cur\") )\n");
    out.push_str("            return 0\n");
    out.push_str("            ;;\n");
    out.push_str("        --locale)\n");
    out.push_str("            COMPREPLY=( $(compgen -W \"zh_CN en_US\" -- \"$cur\") )\n");
    out.push_str("            return 0\n");
    out.push_str("            ;;\n");
    out.push_str("        --format|-f)\n");
    out.push_str("            COMPREPLY=( $(compgen -W \"hex rgb hsl\" -- \"$cur\") )\n");
    out.push_str("            return 0\n");
    out.push_str("            ;;\n");
    out.push_str("        --tab|-t)\n");
    let tabs_joined = resolve_arg_values(ArgValues::StudioTabs).join(" ");
    out.push_str(&format!(
        "            COMPREPLY=( $(compgen -W \"{tabs_joined}\" -- \"$cur\") )\n"
    ));
    out.push_str("            return 0\n");
    out.push_str("            ;;\n");
    out.push_str("    esac\n\n");

    // Locate the first positional subcommand while skipping global flags and `--socket <path>`.
    out.push_str("    for (( i=1; i < cword; i++ )); do\n");
    out.push_str("        tok=\"${words[i]}\"\n");
    out.push_str("        case \"$tok\" in\n");
    out.push_str("            --socket|-s)\n");
    out.push_str("                (( i++ ))\n");
    out.push_str("                ;;\n");
    out.push_str("            --json|-j|--socket=*|--help|-h|--version|-V)\n");
    out.push_str("                ;;\n");
    out.push_str("            *)\n");
    out.push_str("                cmd=\"$tok\"\n");
    out.push_str("                break\n");
    out.push_str("                ;;\n");
    out.push_str("        esac\n");
    out.push_str("    done\n\n");

    out.push_str("    if [[ -z \"$cmd\" ]]; then\n");
    out.push_str(&format!(
        "        COMPREPLY=( $(compgen -W \"{subcommands} {global_flags}\" -- \"$cur\") )\n"
    ));
    out.push_str("        return 0\n");
    out.push_str("    fi\n\n");

    out.push_str("    case \"$cmd\" in\n");
    for spec in COMMANDS {
        let mut opts = resolve_arg_values(spec.args);
        opts.extend(flag_tokens(spec.flags));
        if opts.is_empty() {
            continue;
        }
        let joined = opts.join(" ");
        out.push_str(&format!("        {})\n", spec.name));
        out.push_str(&format!(
            "            COMPREPLY=( $(compgen -W \"{joined}\" -- \"$cur\") )\n"
        ));
        out.push_str("            ;;\n");
    }
    out.push_str("    esac\n");
    out.push_str("    return 0\n");
    out.push_str("}\n");
    out.push_str("complete -F _niridesk_ctl_completions niridesk-ctl\n");
    out
}

fn generate_fish_completion() -> String {
    let mut out = String::with_capacity(4096);
    out.push_str("# fish completion for niridesk-ctl\n");
    out.push_str("complete -c niridesk-ctl -f\n\n");

    for flag in GLOBAL_FLAGS {
        let short_part = flag
            .short
            .and_then(|s| s.strip_prefix('-'))
            .map(|c| format!(" -s {c}"))
            .unwrap_or_default();
        let long_name = flag.long.trim_start_matches('-');
        let req_arg = if flag.takes_value { " -r" } else { "" };
        out.push_str(&format!(
            "complete -c niridesk-ctl{short_part} -l {long_name}{req_arg} -d '{}'\n",
            flag.desc
        ));
    }
    out.push('\n');

    for spec in COMMANDS {
        out.push_str(&format!(
            "complete -c niridesk-ctl -n '__fish_use_subcommand' -a '{}' -d '{}'\n",
            spec.name, spec.desc
        ));
    }
    out.push('\n');

    for spec in COMMANDS {
        let args = resolve_arg_values(spec.args);
        if !args.is_empty() {
            let joined = args.join(" ");
            out.push_str(&format!(
                "complete -c niridesk-ctl -n '__fish_seen_subcommand_from {}' -a '{}'\n",
                spec.name, joined
            ));
        }
        for flag in spec.flags {
            let short_part = flag
                .short
                .and_then(|s| s.strip_prefix('-'))
                .map(|c| format!(" -s {c}"))
                .unwrap_or_default();
            let long_name = flag.long.trim_start_matches('-');
            let value_part = if !flag.values.is_empty() {
                format!(" -r -a '{}'", flag.values.join(" "))
            } else if flag.takes_value {
                " -r".to_string()
            } else {
                String::new()
            };
            out.push_str(&format!(
                "complete -c niridesk-ctl -n '__fish_seen_subcommand_from {}'{short_part} -l {long_name}{value_part} -d '{}'\n",
                spec.name, flag.desc
            ));
        }
    }
    out
}

fn generate_zsh_completion() -> String {
    let mut out = String::with_capacity(4096);
    out.push_str("#compdef niridesk-ctl\n\n");
    out.push_str("_niridesk_ctl() {\n");
    out.push_str("    local -a commands\n");
    out.push_str("    commands=(\n");
    for spec in COMMANDS {
        out.push_str(&format!("        '{}:{}'\n", spec.name, spec.desc));
    }
    out.push_str("    )\n\n");

    out.push_str("    _arguments -C \\\n");
    for flag in GLOBAL_FLAGS {
        let spec_str = if let Some(short) = flag.short {
            if flag.takes_value {
                format!("'({short} {long})'{{{short},{long}}}'[{desc}:value:_files]'", long = flag.long, desc = flag.desc)
            } else {
                format!("'({short} {long})'{{{short},{long}}}'[{desc}]'", long = flag.long, desc = flag.desc)
            }
        } else {
            format!("'{}[{}]'", flag.long, flag.desc)
        };
        out.push_str(&format!("        {spec_str} \\\n"));
    }
    out.push_str("        '1:subcommand:->command' \\\n");
    out.push_str("        '*::arg:->args'\n\n");

    out.push_str("    case $state in\n");
    out.push_str("        command)\n");
    out.push_str("            _describe -t commands 'niridesk-ctl subcommand' commands\n");
    out.push_str("            ;;\n");
    out.push_str("        args)\n");
    out.push_str("            case $words[1] in\n");
    for spec in COMMANDS {
        let args = resolve_arg_values(spec.args);
        if args.is_empty() && spec.flags.is_empty() {
            continue;
        }
        out.push_str(&format!("                {})\n", spec.name));
        if !spec.flags.is_empty() {
            out.push_str("                    _arguments \\\n");
            for flag in spec.flags {
                let value_spec = if !flag.values.is_empty() {
                    format!(":value:({})", flag.values.join(" "))
                } else if flag.takes_value {
                    ":value:".to_string()
                } else {
                    String::new()
                };
                if let Some(short) = flag.short {
                    out.push_str(&format!(
                        "                        '({short} {long})'{{{short},{long}}}'[{desc}{value_spec}]' \\\n",
                        long = flag.long,
                        desc = flag.desc,
                    ));
                } else {
                    out.push_str(&format!(
                        "                        '{long}[{desc}{value_spec}]' \\\n",
                        long = flag.long,
                        desc = flag.desc,
                    ));
                }
            }
            if !args.is_empty() {
                out.push_str(&format!(
                    "                        '1:value:({})'\n",
                    args.join(" ")
                ));
            } else {
                out.push_str("                        '*:arg:'\n");
            }
        } else {
            out.push_str(&format!(
                "                    _values '{}' {}\n",
                spec.name,
                args.join(" ")
            ));
        }
        out.push_str("                    ;;\n");
    }
    out.push_str("            esac\n");
    out.push_str("            ;;\n");
    out.push_str("    esac\n");
    out.push_str("}\n\n");
    out.push_str("_niridesk_ctl \"$@\"\n");
    out
}
