//! Merge timestamped container stdout and stderr. Never append arbitrary CLI
//! diagnostics to application logs or store a log snapshot on disk. Obvious
//! credentials are masked as a courtesy, not as an assurance of secrecy.

use super::super::common::{MAX_CONTAINER_LOG_TAIL_LINES, sanitize_terminal_text};
use super::{
    ContainerIssue as Issue, sanitize_container_logs, timestamp::Moment, transport::Output,
};

fn sensitive(body: &str) -> bool {
    // Normalize whitespace and JSON delimiters after stripping ANSI escapes.
    // Redact the entire line, avoiding brittle guesses about where a value ends.
    let lower = body
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '"' | '\''))
        .map(|c| c.to_ascii_lowercase())
        .collect::<String>();
    [
        "authorization:",
        "password=",
        "password:",
        "passwd=",
        "passwd:",
        "access_token",
        "api_key",
        "api-key",
        "token=",
        "token:",
        "secret=",
        "secret:",
        "privatekey-----",
        "cookie:",
        "bearer",
    ]
    .iter()
    .any(|m| lower.contains(m))
        || (lower.contains("://") && lower.contains('@'))
}

pub(super) fn merge(output: Output, count: usize) -> Result<String, Issue> {
    let mut entries = Vec::new();
    for (diagnostics, stream) in [(false, &output.stdout), (true, &output.stderr)] {
        for line in stream.lines().filter(|s| !s.is_empty()) {
            let record = line.split_once(' ').and_then(|(ts, body)| {
                // Both CLIs zero-pad fractional seconds to nine places for
                // --timestamps. CLI warnings do not carry this record prefix.
                if !matches!(ts.len(), 30 | 35) || ts.as_bytes()[19] != b'.' {
                    return None;
                }
                Moment::parse(ts).map(|moment| (moment, body))
            });
            let Some((time, body)) = record else {
                if diagnostics {
                    continue;
                }
                return Err(Issue::Malformed);
            };
            if entries.len() >= 2 * MAX_CONTAINER_LOG_TAIL_LINES {
                return Err(Issue::TooLarge);
            }
            entries.push((time, body));
        }
    }
    // Sorting the instants, not text, also handles mixed UTC offsets across
    // a daylight-saving change. Preserve stream order when instants tie.
    entries.sort_by_key(|(ts, _)| *ts);
    let mut hidden_block = false;
    let mut lines = Vec::with_capacity(entries.len());
    for (_, body) in entries {
        let clean = sanitize_terminal_text(body);
        if clean.contains("-----BEGIN ") && clean.contains("PRIVATE KEY-----") {
            hidden_block = true;
        }
        let hide = hidden_block || sensitive(&clean);
        if clean.contains("-----END ") && clean.contains("PRIVATE KEY-----") {
            hidden_block = false;
        }
        lines.push(if hide { "•••".to_string() } else { clean });
    }
    Ok(sanitize_container_logs(&lines.join("\n"), count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chronological_tail_uses_both_streams_but_excludes_cli_warnings() {
        let out=Output{
            stdout:"2026-01-01T12:00:01.000000000+02:00 second\n2026-01-01T15:00:02.000000000+05:00 third\n".into(),
            stderr:"daemon warning\n2026-01-01T10:00:00.000000000Z first\n".into(),
        };
        assert_eq!(merge(out, 2).unwrap(), "second\nthird");
    }

    #[test]
    fn secrets_split_by_terminal_escapes_and_key_blocks_are_hidden() {
        let stdout = [
            "pass\x1b[33mword = demo",
            r#"{"token": "demo"}"#,
            "https://name:demo@host",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            "demo",
            "-----END OPENSSH PRIVATE KEY-----",
            "\u{202e}\x1b[32mvisible\x1b[0m",
        ]
        .into_iter()
        .map(|s| format!("2026-02-01T10:00:00.000000000Z {s}\n"))
        .collect::<String>();
        let text = merge(
            Output {
                stdout,
                stderr: String::new(),
            },
            80,
        )
        .unwrap();
        assert_eq!(text.lines().filter(|line| *line == "•••").count(), 6);
        assert!(text.ends_with("\nvisible"));
        assert!(!text.contains("demo"));
    }

    #[test]
    fn malformed_output_never_becomes_guest_logs() {
        for stdout in ["untagged data", "2026-32-00T20:00:00.000000000Z spoof"] {
            assert_eq!(
                merge(
                    Output {
                        stdout: stdout.into(),
                        stderr: String::new()
                    },
                    80
                ),
                Err(Issue::Malformed)
            );
        }
    }
}
