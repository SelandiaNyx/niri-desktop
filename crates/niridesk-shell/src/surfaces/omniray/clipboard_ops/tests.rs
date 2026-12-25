//! Unit tests for Omni-Ray `clipboard_ops` transforms and sandboxed Tesseract OCR runner.

use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use super::ocr_runner::{
    InlineOcrError, MAX_OCR_IMAGE_BYTES, MAX_OCR_OUTPUT_BYTES, run_inline_tesseract_ocr,
    run_isolated_command,
};
use super::transforms::{
    MAX_JSON_TRANSFORM_BYTES, build_open_url_attempts, format_json_pretty,
    transform_to_plain_text, truncate_utf8_boundary,
};

fn os_path(s: &str) -> OsString {
    OsString::from(s)
}

#[test]
fn transform_to_plain_text_strips_html_entities_control_chars_and_collapses_whitespace() {
    let html = "  <div>Hello&nbsp;<b>World</b>!<br/>line\t\t2\n\n  </div> ";
    assert_eq!(transform_to_plain_text(html), "Hello World! line 2");

    let with_scripts = "<p>Keep</p><script>alert('xss')</script><style>.a{color:red}</style><p>This &amp; That &lt;ok&gt;</p>";
    assert_eq!(transform_to_plain_text(with_scripts), "Keep This & That <ok>");

    let with_ctrl = "中文\x00\x07  测试\r\n\t内容";
    assert_eq!(transform_to_plain_text(with_ctrl), "中文 测试 内容");

    let quoted_attr = "<a title=\"a > b\">Click</a>";
    assert_eq!(transform_to_plain_text(quoted_attr), "Click");

    assert_eq!(transform_to_plain_text("   \n\t  "), "");
}

#[test]
fn transform_to_plain_text_preserves_custom_style_tags_math_lt_and_numeric_entities() {
    assert_eq!(
        transform_to_plain_text("Before <StyledButton>Click</StyledButton> After"),
        "Before Click After"
    );
    assert_eq!(
        transform_to_plain_text("Before <ScriptRunner/> After"),
        "Before After"
    );
    assert_eq!(
        transform_to_plain_text("if a < b and x < 5"),
        "if a < b and x < 5"
    );
    assert_eq!(
        transform_to_plain_text("&#34;hi&#x27;&#60;1&#62;&#38;2"),
        "\"hi'<1>&2"
    );
}

#[test]
fn format_json_pretty_handles_valid_invalid_prose_and_size_limit() {
    assert_eq!(
        format_json_pretty(r#"{"a":1,"b":[2,3]}"#),
        Some("{\n  \"a\": 1,\n  \"b\": [\n    2,\n    3\n  ]\n}".to_string())
    );
    assert_eq!(format_json_pretty("[1, 2]"), Some("[\n  1,\n  2\n]".to_string()));
    assert_eq!(format_json_pretty("{not json}"), None);
    assert_eq!(format_json_pretty("plain text"), None);
    assert_eq!(format_json_pretty("12345"), None);
    assert_eq!(format_json_pretty(""), None);

    let huge = format!("\"{}\"", "x".repeat(MAX_JSON_TRANSFORM_BYTES + 16));
    assert_eq!(format_json_pretty(&huge), None);
}

#[test]
fn inline_ocr_returns_missing_tool_when_path_is_nonexistent() {
    let missing = os_path("/nonexistent");
    let res = run_inline_tesseract_ocr(
        b"\x89PNG\r\n\x1a\nfake",
        Some("chi_sim+eng"),
        Some(&missing),
        Duration::from_secs(2),
    );
    assert_eq!(res, Err(InlineOcrError::MissingTool));

    assert_eq!(
        run_inline_tesseract_ocr(b"", None, Some(&missing), Duration::from_secs(1)),
        Err(InlineOcrError::EmptyInput)
    );
}

#[test]
fn isolated_command_enforces_timeout_output_cap_and_env_clear() {
    let dir = std::env::temp_dir().join(format!(
        "niridesk-clip-ocr-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // 1. Timeout + process-group kill
    let sleeper = dir.join("hang.sh");
    std::fs::write(&sleeper, "#!/bin/sh\nsleep 10\n").unwrap();
    let mut perms = std::fs::metadata(&sleeper).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&sleeper, perms).unwrap();

    let started = Instant::now();
    let res = run_isolated_command(
        &sleeper,
        &[],
        None,
        OsStr::new("/usr/bin:/bin"),
        None,
        Duration::from_millis(120),
        MAX_OCR_OUTPUT_BYTES,
    );
    match res {
        Err(InlineOcrError::Timeout) => {}
        Err(other) => panic!("expected Timeout, got {other:?}"),
        Ok(out) => panic!(
            "expected Timeout, got Ok(exit={:?}, stdout_len={})",
            out.exit_code,
            out.stdout.len()
        ),
    }
    assert!(started.elapsed() < Duration::from_secs(2));

    // 2. Output cap strictly bounds stdout to MAX_OCR_OUTPUT_BYTES (64 KiB)
    let noisy = dir.join("noisy.sh");
    std::fs::write(&noisy, "#!/bin/sh\nhead -c 200000 /dev/zero | tr '\\0' 'A'\n").unwrap();
    let mut perms2 = std::fs::metadata(&noisy).unwrap().permissions();
    perms2.set_mode(0o755);
    std::fs::set_permissions(&noisy, perms2).unwrap();

    let out = run_isolated_command(
        &noisy,
        &[],
        None,
        OsStr::new("/usr/bin:/bin"),
        None,
        Duration::from_secs(2),
        MAX_OCR_OUTPUT_BYTES,
    )
    .expect("noisy command should return bounded capture");
    assert!(out.stdout_truncated);
    assert_eq!(out.stdout.len(), MAX_OCR_OUTPUT_BYTES);

    // 3. env_clear() strips ambient environment, leaving only PATH and LC_ALL
    let env_check = dir.join("envcheck.sh");
    std::fs::write(&env_check, "#!/bin/sh\nenv | cut -d= -f1 | sort\n").unwrap();
    let mut perms3 = std::fs::metadata(&env_check).unwrap().permissions();
    perms3.set_mode(0o755);
    std::fs::set_permissions(&env_check, perms3).unwrap();

    let env_out = run_isolated_command(
        &env_check,
        &[],
        None,
        OsStr::new("/usr/bin:/bin"),
        None,
        Duration::from_secs(2),
        MAX_OCR_OUTPUT_BYTES,
    )
    .expect("env check command should succeed");
    let vars: Vec<&str> = std::str::from_utf8(&env_out.stdout)
        .unwrap()
        .lines()
        .filter(|k| *k != "PWD" && *k != "SHLVL" && *k != "_")
        .collect();
    assert_eq!(vars, vec!["LC_ALL", "PATH"]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inline_ocr_stub_runs_with_lang_fallback_and_strips_env() {
    let dir = std::env::temp_dir().join(format!(
        "niridesk-clip-ocr-stub-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let fake_tess = dir.join("tesseract");
    std::fs::write(
        &fake_tess,
        "#!/bin/sh\nif [ \"$1\" = \"--list-langs\" ]; then\n  printf 'List of available languages (1):\\neng\\n'\n  exit 0\nfi\nprintf 'OCR:%s:%s' \"$4\" \"$(cat | wc -c | tr -d ' ')\"\n",
    )
    .unwrap();
    let mut perms = std::fs::metadata(&fake_tess).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fake_tess, perms).unwrap();

    let path_val = format!("{}:/usr/bin:/bin", dir.display());
    let outcome = run_inline_tesseract_ocr(
        b"12345678",
        Some("chi_sim+eng"),
        Some(OsStr::new(&path_val)),
        Duration::from_secs(2),
    )
    .expect("stub tesseract should succeed");
    assert_eq!(outcome.language_used, "eng");
    assert_eq!(outcome.text, "OCR:eng:8");
    assert!(!outcome.truncated);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn inline_ocr_shares_single_overall_timeout_budget_across_probe_and_run() {
    let dir = std::env::temp_dir().join(format!(
        "niridesk-clip-ocr-budget-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let fake_tess = dir.join("tesseract");
    std::fs::write(
        &fake_tess,
        "#!/bin/sh\nif [ \"$1\" = \"--list-langs\" ]; then\n  sleep 0.12\n  printf 'List of available languages (1):\\neng\\n'\n  exit 0\nfi\nsleep 0.25\nprintf 'late'\n",
    )
    .unwrap();
    let mut perms = std::fs::metadata(&fake_tess).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fake_tess, perms).unwrap();

    let path_val = format!("{}:/usr/bin:/bin", dir.display());
    let started = Instant::now();
    let err = run_inline_tesseract_ocr(
        b"12345678",
        Some("eng"),
        Some(OsStr::new(&path_val)),
        Duration::from_millis(220),
    )
    .unwrap_err();
    assert_eq!(err, InlineOcrError::Timeout);
    assert!(
        started.elapsed() < Duration::from_millis(600),
        "shared timeout budget exceeded: {:?}",
        started.elapsed()
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn transform_to_plain_text_strips_unclosed_script_and_decodes_entities() {
    assert_eq!(transform_to_plain_text("Lead<script>secret()"), "Lead");
    assert_eq!(
        transform_to_plain_text("a&quot;b&apos;c&#39;d&amp;e&lt;f&gt;g"),
        "a\"b'c'd&e<f>g"
    );
    assert_eq!(
        transform_to_plain_text("keep &unknown; token & bare"),
        "keep &unknown; token & bare"
    );
}

#[test]
fn inline_ocr_rejects_oversized_image_payload_before_spawning() {
    let missing = os_path("/nonexistent");
    let oversized = vec![0_u8; MAX_OCR_IMAGE_BYTES + 1];
    assert_eq!(
        run_inline_tesseract_ocr(&oversized, Some("eng"), Some(&missing), Duration::from_secs(1)),
        Err(InlineOcrError::PayloadTooLarge)
    );
}

#[test]
fn truncate_utf8_boundary_never_splits_multibyte_chars() {
    let sample = "空间NiriDesk";
    assert_eq!(truncate_utf8_boundary(sample, 100), sample);
    assert_eq!(truncate_utf8_boundary(sample, 4), "空");
    assert_eq!(truncate_utf8_boundary(sample, 3), "空");
    assert_eq!(truncate_utf8_boundary(sample, 2), "");
}

#[test]
fn build_open_url_attempts_prefers_gio_and_guards_xdg_open_fallback() {
    let url = "https://example.org/docs?a=1";
    let attempts = build_open_url_attempts(url);
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0].0, "gio");
    assert_eq!(attempts[0].1, vec!["open", "--", url]);
    assert_eq!(attempts[1].0, "xdg-open");
    assert_eq!(attempts[1].1, vec![url]);

    // Defensive guard: a leading-dash string must never be passed to `xdg-open` without `--`.
    let dash_attempts = build_open_url_attempts("--evil");
    assert_eq!(dash_attempts.len(), 1);
    assert_eq!(dash_attempts[0].0, "gio");
    assert_eq!(dash_attempts[0].1, vec!["open", "--", "--evil"]);
}
