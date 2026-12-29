//! Evidence for a single module in one PAM management group. This is
//! deliberately not a PAM interpreter. A rule argument is not a module,
//! a nested stack is not expanded, and a local file is not an effective
//! authentication policy. Unrecognized syntax cannot become a green badge.

use super::{LIMIT, PamRuleState, Rule};

const LEGACY: &str = "auth sufficient pam_fprintd.so # niridesk-fprintd";

fn take_token(line: &str) -> Option<(&str, &str)> {
    let split = line.find([' ', '\t'])?;
    let (name, rest) = line.split_at(split);
    let rest = rest.trim_start_matches([' ', '\t']);
    (!name.is_empty() && !rest.is_empty()).then_some((name, rest))
}

/// Extract the module *after* the control field. Bracketed controls can
/// contain whitespace. Their success/failure branches are site policy.
fn control_and_module(rest: &str) -> Option<(&str, &str, &str)> {
    let (control, module_args) = if let Some(inner) = rest.strip_prefix('[') {
        let (control, tail) = inner.split_once(']')?;
        if !tail.starts_with([' ', '\t']) || control.trim().is_empty() || control.contains('[') {
            return None;
        }
        ("[]", tail.trim_start_matches([' ', '\t']))
    } else {
        take_token(rest)?
    };
    let (module, args) = take_token(module_args).unwrap_or((module_args, ""));
    (!module.is_empty()).then_some((control, module, args))
}

fn match_rule(raw: &str, control: &str, module: &str, args: &str, rule: Rule) -> PamRuleState {
    use PamRuleState::*;
    if rule == Rule::Fingerprint && raw == LEGACY {
        return LegacyFingerprint;
    }
    if rule == Rule::Fingerprint && control == "sufficient" {
        return EarlySuccess;
    }
    let standard =
        module == rule.module() || module.strip_prefix("/usr/lib/security/") == Some(rule.module());
    if !standard
        || control == "[]"
        || args
            .split_ascii_whitespace()
            .any(|a| a.starts_with("only_if="))
    {
        return Conditional;
    }
    if rule == Rule::SessionKeyring && !args.split_ascii_whitespace().any(|a| a == "auto_start") {
        return Conditional;
    }
    Direct
}

pub(super) fn classify(text: &str, rule: Rule) -> PamRuleState {
    use PamRuleState::*;
    if text.len() > LIMIT || text.contains('\0') {
        return Unsupported;
    }
    let mut any = false;
    let mut nested = false;
    let mut found = None;
    for line in text.lines() {
        let code = line
            .split('#')
            .next()
            .unwrap_or_default()
            .trim_matches([' ', '\t']);
        if code.is_empty() {
            continue;
        }
        // Reject continuation and non-ASCII syntax. Joining unknown
        // physical lines can turn a module argument into a false rule.
        if line.len() > 4096
            || code.contains('\\')
            || !code
                .bytes()
                .all(|b| b.is_ascii_graphic() || matches!(b, b' ' | b'\t'))
        {
            return Unsupported;
        }
        any = true;
        let Some((kind, rest)) = take_token(code) else {
            return Unsupported;
        };
        if kind == "@include" {
            nested = true;
            continue;
        }
        let kind = kind.strip_prefix('-').unwrap_or(kind);
        if !matches!(kind, "auth" | "account" | "password" | "session") {
            return Unsupported;
        }
        if kind != rule.phase() {
            continue;
        }
        let Some((control, module, args)) = control_and_module(rest) else {
            return Unsupported;
        };
        if matches!(control, "include" | "substack") {
            nested = true;
            continue;
        }
        if !matches!(
            control,
            "required" | "requisite" | "sufficient" | "optional" | "[]"
        ) {
            return Unsupported;
        }
        if module.rsplit('/').next() != Some(rule.module()) {
            continue;
        }
        let current = match_rule(line, control, module, args, rule);
        // Do not lose warnings about early completion when the file
        // contains multiple branches or another module declaration.
        found = Some(match (found, current) {
            (Some(LegacyFingerprint), _) | (_, LegacyFingerprint) => LegacyFingerprint,
            (Some(EarlySuccess), _) | (_, EarlySuccess) => EarlySuccess,
            (None, value) => value,
            _ => Conditional,
        });
    }
    found.unwrap_or(if !any {
        Empty
    } else if nested {
        Includes
    } else {
        NoDirectRule
    })
}
