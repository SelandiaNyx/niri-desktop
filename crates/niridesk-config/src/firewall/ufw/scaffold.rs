//! UFW rewrites the logging and limit chains even on a simple port edit.
//! Accept only the packaged empty template or known UFW-generated chains.
//! A custom rule that happens to use a logging chain stays read-only.

use std::collections::BTreeSet;

fn direction(name: &str) -> bool {
    matches!(name, "input" | "output" | "forward")
}

fn chain(name: &str) -> bool {
    matches!(
        name,
        "user-limit" | "user-limit-accept" | "logging-deny" | "logging-allow"
    ) || [
        "user-",
        "before-logging-",
        "user-logging-",
        "after-logging-",
    ]
    .iter()
    .any(|prefix| name.strip_prefix(prefix).is_some_and(direction))
}

fn logging(line: &str, prefix: &str) -> bool {
    let Some((op, line)) = line.split_once(' ') else {
        return false;
    };
    let Some((name, rule)) = line.strip_prefix(prefix).and_then(|s| s.split_once(' ')) else {
        return false;
    };
    const LIMIT: &str = " -m limit --limit 3/min --limit-burst 10";
    const NEW: &str = " -m conntrack --ctstate NEW";
    const INVALID: &str = "-m conntrack --ctstate INVALID ";
    const ALLOW: &str = "-j LOG --log-prefix \"[UFW ALLOW] \"";
    const BLOCK: &str = "-j LOG --log-prefix \"[UFW BLOCK] \"";
    let plain = rule.strip_suffix(LIMIT).unwrap_or(rule);
    let suffix = |group: &str| name.strip_prefix(group).is_some_and(direction);
    match (op, name) {
        ("-I", _) if suffix("user-logging-") => rule == "-j RETURN",
        ("-I", _) if suffix("before-logging-") => {
            plain.strip_suffix(NEW).unwrap_or(plain) == "-j LOG --log-prefix \"[UFW AUDIT] \""
        }
        ("-A", _) if suffix("after-logging-") => matches!(plain, ALLOW | BLOCK),
        ("-A", "logging-allow") => plain == ALLOW,
        ("-I", "logging-deny") => plain.strip_prefix(INVALID) == Some("-j RETURN"),
        ("-A", "logging-deny") => {
            plain == BLOCK
                || plain.strip_prefix(INVALID)
                    == Some("-j LOG --log-prefix \"[UFW AUDIT INVALID] \"")
        }
        _ => false,
    }
}

fn limits(lines: &[&str], prefix: &str) -> bool {
    let Some(tail) = lines.strip_suffix(&["COMMIT"]) else {
        return false;
    };
    let Some(tail) = tail.strip_prefix(&["### RATE LIMITING ###"]) else {
        return tail.is_empty();
    };
    let Some(rules) = tail.strip_suffix(&["### END RATE LIMITING ###"]) else {
        return false;
    };
    limit_rules(rules, prefix)
}

fn limit_rules(rules: &[&str], prefix: &str) -> bool {
    let start = format!("-A {prefix}user-limit");
    let rules = rules
        .iter()
        .map(|line| line.strip_prefix(&start))
        .collect::<Vec<_>>();
    let log = Some(" -m limit --limit 3/minute -j LOG --log-prefix \"[UFW LIMIT BLOCK] \"");
    let rules = rules.strip_prefix(&[log]).unwrap_or(&rules);
    rules == [Some(" -j REJECT"), Some("-accept -j ACCEPT")]
}

pub(super) fn header(head: &str, prefix: &str) -> bool {
    let expected = format!(":{prefix}");
    let mut names = BTreeSet::new();
    head.lines()
        .skip(1)
        .filter(|line| !line.is_empty())
        .all(|line| {
            let Some(name) = line
                .strip_prefix(&expected)
                .and_then(|s| s.strip_suffix(" - [0:0]"))
            else {
                return false;
            };
            chain(name) && names.insert(name)
        })
}

pub(super) fn trailer(raw: &str, prefix: &str) -> bool {
    let lines = raw.lines().filter(|l| !l.is_empty()).collect::<Vec<_>>();
    let Some(section) = lines.strip_prefix(&["### LOGGING ###"]) else {
        return lines == ["COMMIT"];
    };
    let Some(end) = section.iter().position(|s| *s == "### END LOGGING ###") else {
        return false;
    };
    let mut seen = BTreeSet::new();
    section[..end]
        .iter()
        .all(|s| seen.insert(*s) && logging(s, prefix))
        && limits(&section[end + 1..], prefix)
}

/// The pristine distribution files can predate the END RULES marker.
/// Require their exact chain declarations and trailer, without tuples.
pub(super) fn pristine(head: &str, rest: &str, prefix: &str) -> bool {
    let mut expected = String::from("*filter\n");
    for name in ["input", "output", "forward"] {
        expected.push_str(&format!(":{prefix}user-{name} - [0:0]\n"));
    }
    if rest.trim_end() == "COMMIT" {
        return head == expected;
    }
    for suffix in ["", "-accept"] {
        expected.push_str(&format!(":{prefix}user-limit{suffix} - [0:0]\n"));
    }
    let lines = rest.lines().collect::<Vec<_>>();
    head == expected
        && lines
            .strip_suffix(&["COMMIT"])
            .is_some_and(|rules| limit_rules(rules, prefix))
}

#[cfg(test)]
mod tests {
    use super::super::tuples;
    #[test]
    fn support_clean_installs_and_reject_unrecognized_inserts() {
        let base = "*filter\n:ufw6-user-input - [0:0]\n:ufw6-user-output - [0:0]\n:ufw6-user-forward - [0:0]\n";
        let empty = format!("{base}### RULES ###\nCOMMIT\n");
        assert_eq!(tuples(true, &empty), Ok((vec![], true)));
        assert!(tuples(false, &empty).is_err());
        let ipv4 = base.replace("ufw6", "ufw");
        let template = format!(
            "{ipv4}:ufw-user-limit - [0:0]\n:ufw-user-limit-accept - [0:0]\n### RULES ###\n-A ufw-user-limit -m limit --limit 3/minute -j LOG --log-prefix \"[UFW LIMIT BLOCK] \"\n-A ufw-user-limit -j REJECT\n-A ufw-user-limit-accept -j ACCEPT\nCOMMIT\n"
        );
        assert_eq!(tuples(false, &template), Ok((vec![], true)));
        assert!(tuples(false, &template.replace("-j REJECT", "-j ACCEPT")).is_err());
    }
    #[test]
    fn custom_rule_tucked_into_logging_or_rate_limit_is_protected() {
        let generated = "*filter\n:ufw-logging-deny - [0:0]\n### RULES ###\n### END RULES ###\n### LOGGING ###\n-I ufw-logging-deny -m conntrack --ctstate INVALID -j RETURN -m limit --limit 3/min --limit-burst 10\n-A ufw-logging-deny -j LOG --log-prefix \"[UFW BLOCK] \" -m limit --limit 3/min --limit-burst 10\n### END LOGGING ###\n### RATE LIMITING ###\n-A ufw-user-limit -j REJECT\n-A ufw-user-limit-accept -j ACCEPT\n### END RATE LIMITING ###\nCOMMIT\n";
        assert_eq!(tuples(false, generated), Ok((vec![], true)));
        for (from, to) in [
            ("-j REJECT", "-j ACCEPT"),
            ("-j RETURN", "-j REJECT"),
            ("-j LOG", "-m mark --mark 1 -j LOG"),
            (
                "### END LOGGING ###",
                "-A ufw-user-logging-input -j DROP\n### END LOGGING ###",
            ),
            (":ufw-logging-deny", ":ufw-custom-logging-deny"),
        ] {
            assert_eq!(
                tuples(false, &generated.replace(from, to)),
                Ok((vec![], false))
            );
        }
    }
}
