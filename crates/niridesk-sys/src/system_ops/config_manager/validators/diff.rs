//! Pure-Rust LCS unified diff generator with bounded fallback and trailing-newline reporting.
//!
//! - **What this file owns**: `generate_unified_diff` producing `--- a/<label>` / `+++ b/<label>`
//!   standard unified hunks.
//! - **Explicitly does NOT touch**: Filesystem I/O or syntax validation.
//! - **Safety invariants**: Caps DP memory to `250,000` cells and fallback lines to `2,000` per side;
//!   emits explicit `\ No newline at end of file` markers when only trailing newlines differ.

/// Pure-Rust LCS unified diff generator producing standard `--- a/<name>` / `+++ b/<name>` / `@@ ... @@` hunks.
pub fn generate_unified_diff(old_text: &str, new_text: &str, label: &str) -> String {
    if old_text == new_text {
        return String::new();
    }
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();
    let old_has_nl = old_text.ends_with('\n');
    let new_has_nl = new_text.ends_with('\n');

    // Trim shared prefix and suffix so LCS matrix stays compact even on large configs.
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut old_end = old_lines.len();
    let mut new_end = new_lines.len();
    while old_end > prefix
        && new_end > prefix
        && old_lines[old_end - 1] == new_lines[new_end - 1]
    {
        old_end -= 1;
        new_end -= 1;
    }

    let a = &old_lines[prefix..old_end];
    let b = &new_lines[prefix..new_end];

    // If every line matches identically, the difference is strictly a trailing newline.
    if a.is_empty() && b.is_empty() && !old_lines.is_empty() {
        let last_idx = old_lines.len() - 1;
        let ctx_start = last_idx.saturating_sub(2);
        let mut out = format!("--- a/{label}\n+++ b/{label}\n");
        out.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            ctx_start + 1,
            old_lines.len() - ctx_start,
            ctx_start + 1,
            new_lines.len() - ctx_start
        ));
        for line in &old_lines[ctx_start..last_idx] {
            out.push(' ');
            out.push_str(line);
            out.push('\n');
        }
        let last = old_lines[last_idx];
        out.push('-');
        out.push_str(last);
        out.push('\n');
        if !old_has_nl {
            out.push_str("\\ No newline at end of file\n");
        }
        out.push('+');
        out.push_str(last);
        out.push('\n');
        if !new_has_nl {
            out.push_str("\\ No newline at end of file\n");
        }
        return out;
    }

    let mut out = format!("--- a/{label}\n+++ b/{label}\n");
    let ctx_start = prefix.saturating_sub(2);
    let old_ctx_end = (old_end + 2).min(old_lines.len());
    let new_ctx_end = (new_end + 2).min(new_lines.len());
    out.push_str(&format!(
        "@@ -{},{} +{},{} @@\n",
        ctx_start + 1,
        old_ctx_end - ctx_start,
        ctx_start + 1,
        new_ctx_end - ctx_start
    ));

    for line in &old_lines[ctx_start..prefix] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }

    if a.len().saturating_mul(b.len()) <= 250_000 {
        let rows = a.len() + 1;
        let cols = b.len() + 1;
        let mut dp = vec![0_u32; rows * cols];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                dp[i * cols + j] = if a[i] == b[j] {
                    dp[(i + 1) * cols + j + 1] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + j + 1])
                };
            }
        }
        let mut i = 0;
        let mut j = 0;
        while i < a.len() && j < b.len() {
            if a[i] == b[j] {
                out.push(' ');
                out.push_str(a[i]);
                out.push('\n');
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + j + 1] {
                out.push('-');
                out.push_str(a[i]);
                out.push('\n');
                i += 1;
            } else {
                out.push('+');
                out.push_str(b[j]);
                out.push('\n');
                j += 1;
            }
        }
        while i < a.len() {
            out.push('-');
            out.push_str(a[i]);
            out.push('\n');
            i += 1;
        }
        while j < b.len() {
            out.push('+');
            out.push_str(b[j]);
            out.push('\n');
            j += 1;
        }
    } else {
        const MAX_DIFF_FALLBACK_LINES: usize = 2_000;
        let cap_a = a.len().min(MAX_DIFF_FALLBACK_LINES);
        for line in &a[..cap_a] {
            out.push('-');
            out.push_str(line);
            out.push('\n');
        }
        if a.len() > cap_a {
            out.push_str(&format!(
                "-... ({} more removed lines truncated)\n",
                a.len() - cap_a
            ));
        }
        let cap_b = b.len().min(MAX_DIFF_FALLBACK_LINES);
        for line in &b[..cap_b] {
            out.push('+');
            out.push_str(line);
            out.push('\n');
        }
        if b.len() > cap_b {
            out.push_str(&format!(
                "+... ({} more added lines truncated)\n",
                b.len() - cap_b
            ));
        }
    }

    for line in &old_lines[old_end..old_ctx_end] {
        out.push(' ');
        out.push_str(line);
        out.push('\n');
    }

    out
}
