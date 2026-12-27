//! Unit tests for Omni-Ray `clipboard_ops` transforms and sandboxed Tesseract OCR runner.

use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::ocr_runner::{
    InlineOcrError, MAX_OCR_IMAGE_BYTES, MAX_OCR_OUTPUT_BYTES, find_executable_in_path,
    run_inline_tesseract_ocr, run_isolated_command,
};
use super::transforms::{
    MAX_JSON_TRANSFORM_BYTES, build_open_url_attempts, format_json_pretty,
    transform_to_plain_text, truncate_utf8_boundary,
};

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory keyed by PID + monotonic `AtomicU64` so parallel tests never collide
/// or leave orphaned files on assertion failure.
struct TestTempDir {
    path: PathBuf,
}

impl TestTempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-clip-ops-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn write_script(&self, name: &str, body: &str) -> PathBuf {
        let p = self.path.join(name);
        std::fs::write(&p, body).expect("write stub script");
        let mut perms = std::fs::metadata(&p).expect("stat script").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&p, perms).expect("chmod script");
        p
    }
}

impl Drop for TestTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn os_path(s: &str) -> OsString {
    OsString::from(s)
}

/// All 17 canonical Unicode Bidi / ZWSP / BOM format characters stripped by `sanitize`.
const BIDI_17: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-control Unicode `White_Space` characters (plus ASCII `' '` = 19 total).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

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
fn transform_to_plain_text_strips_all_17_bidi_65_controls_and_collapses_18_unicode_ws() {
    // 1. All 17 Bidi/invisible format characters must vanish without adding spaces.
    for ch in BIDI_17 {
        let input = format!("A{ch}B");
        assert_eq!(
            transform_to_plain_text(&input),
            "AB",
            "failed to strip U+{:04X}",
            ch as u32
        );
    }

    // 2. All 65 C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F) controls.
    let mut all_controls = Vec::with_capacity(65);
    all_controls.extend((0x00u32..=0x1F).filter_map(char::from_u32));
    all_controls.push('\x7F');
    all_controls.extend((0x80u32..=0x9F).filter_map(char::from_u32));
    assert_eq!(all_controls.len(), 65);
    for ch in all_controls {
        let input = format!("L{ch}R");
        let got = transform_to_plain_text(&input);
        let expected = if ch.is_whitespace() { "L R" } else { "LR" };
        assert_eq!(
            got,
            expected,
            "unexpected handling for control U+{:04X}",
            ch as u32
        );
    }

    // 3. All 18 non-ASCII non-control Unicode whitespace chars collapse to single ASCII space.
    for ch in UNICODE_WS_18 {
        assert!(ch.is_whitespace() && !ch.is_control());
        let input = format!("{ch}X{ch}{ch}Y{ch}");
        assert_eq!(
            transform_to_plain_text(&input),
            "X Y",
            "failed to collapse U+{:04X}",
            ch as u32
        );
    }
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
fn transform_to_plain_text_handles_script_style_case_fake_close_and_self_close() {
    assert_eq!(
        transform_to_plain_text("A<SCRIPT type=\"text/js\">x()</ScRiPt>B<STYLE>y</StYlE>C"),
        "A B C"
    );
    assert_eq!(
        transform_to_plain_text("Lead<script>bad</scriptfoo>stillbad</script>Tail"),
        "Lead Tail"
    );
    assert_eq!(transform_to_plain_text("Lead<style>body{color:red}"), "Lead");
    assert_eq!(transform_to_plain_text("Lead<script"), "Lead");
    assert_eq!(
        transform_to_plain_text("中文<script>x</script>测试"),
        "中文 测试"
    );

    // Inline tags glue tokens while block tags insert a single separator space.
    assert_eq!(
        transform_to_plain_text("<span>a</span><b>b</b><div>c</div><div>d</div>"),
        "ab c d"
    );

    // Self-closing `<script/>`, `<style/>`, and attribute-bearing variants close immediately.
    assert_eq!(transform_to_plain_text("Before <script/> After"), "Before After");
    assert_eq!(transform_to_plain_text("Before <style/> After"), "Before After");
    assert_eq!(
        transform_to_plain_text("Before <script src=\"https://example.com/a.js\" /> After"),
        "Before After"
    );
    assert_eq!(
        transform_to_plain_text("Before <style media=\"all\"/> After"),
        "Before After"
    );
    // `/>` or `</script>` inside quoted attributes must not close the block prematurely.
    assert_eq!(
        transform_to_plain_text("A<script data-x=\"a/>b\">evil</script>B"),
        "A B"
    );
    assert_eq!(
        transform_to_plain_text("A<script data-x=\"</script>\">evil</script>B"),
        "A B"
    );
}

#[test]
fn transform_to_plain_text_strips_unclosed_script_and_decodes_entities() {
    assert_eq!(transform_to_plain_text("Lead<script>secret()"), "Lead");
    assert_eq!(
        transform_to_plain_text("a&quot;b&apos;c&#39;d&amp;e&lt;f&gt;g&#x22;h&#X22;i&#X27;j"),
        "a\"b'c'd&e<f>g\"h\"i'j"
    );
    assert_eq!(
        transform_to_plain_text("keep &unknown; token & bare &amp"),
        "keep &unknown; token & bare &amp"
    );
    // Single-pass decoding: `&amp;lt;` must NOT double-decode to `<`.
    assert_eq!(transform_to_plain_text("&amp;lt;"), "&lt;");
    // Entities exceeding the 10-byte window remain untouched.
    assert_eq!(transform_to_plain_text("&abcdefghijk;"), "&abcdefghijk;");
}

#[test]
fn transform_to_plain_text_truncates_oversized_multibyte_input_safely() {
    let unit = "空"; // 3 bytes UTF-8
    let input = unit.repeat((1024 * 1024 / 3) + 10);
    let out = transform_to_plain_text(&input);
    assert!(out.len() <= 1024 * 1024);
    assert!(out.len() % 3 == 0);
    assert!(out.chars().all(|c| c == '空'));
}

#[test]
fn format_json_pretty_handles_valid_invalid_prose_and_size_limit() {
    assert_eq!(
        format_json_pretty(r#"{"a":1,"b":[2,3]}"#),
        Some("{\n  \"a\": 1,\n  \"b\": [\n    2,\n    3\n  ]\n}".to_string())
    );
    assert_eq!(
        format_json_pretty(" \t\n[1, 2]\u{3000}"),
        Some("[\n  1,\n  2\n]".to_string())
    );
    assert_eq!(
        format_json_pretty(r#"{"名":"值"}"#),
        Some("{\n  \"名\": \"值\"\n}".to_string())
    );

    for rejected in [
        "{not json}",
        "plain text",
        "12345",
        "\"str\"",
        "true",
        "false",
        "null",
        "-3.14",
        "[1,]",
        "",
    ] {
        assert_eq!(format_json_pretty(rejected), None, "input={rejected:?}");
    }

    // Exact boundary: MAX_JSON_TRANSFORM_BYTES accepted, +1 rejected.
    let inner_exact = MAX_JSON_TRANSFORM_BYTES - 2; // quotes around string inside `["..."]` -> -4
    let exact_json = format!("[\"{}\"]", "x".repeat(inner_exact - 2));
    assert_eq!(exact_json.len(), MAX_JSON_TRANSFORM_BYTES);
    assert!(format_json_pretty(&exact_json).is_some());

    let huge = format!("\"{}\"", "x".repeat(MAX_JSON_TRANSFORM_BYTES + 16));
    assert_eq!(format_json_pretty(&huge), None);
    let over_by_one = format!("[\"{}\"]", "x".repeat(MAX_JSON_TRANSFORM_BYTES - 3));
    assert_eq!(over_by_one.len(), MAX_JSON_TRANSFORM_BYTES + 1);
    assert_eq!(format_json_pretty(&over_by_one), None);
}

#[test]
fn truncate_utf8_boundary_never_splits_multibyte_chars() {
    let sample = "空间NiriDesk";
    assert_eq!(truncate_utf8_boundary(sample, 100), sample);
    assert_eq!(truncate_utf8_boundary(sample, sample.len()), sample);
    assert_eq!(truncate_utf8_boundary(sample, 4), "空");
    assert_eq!(truncate_utf8_boundary(sample, 3), "空");
    assert_eq!(truncate_utf8_boundary(sample, 2), "");
    assert_eq!(truncate_utf8_boundary(sample, 0), "");
    assert_eq!(truncate_utf8_boundary("", 0), "");
    assert_eq!(truncate_utf8_boundary("", 8), "");

    let emoji = "😀a"; // 4-byte + 1-byte
    for b in 0..4 {
        assert_eq!(truncate_utf8_boundary(emoji, b), "");
    }
    assert_eq!(truncate_utf8_boundary(emoji, 4), "😀");
    assert_eq!(truncate_utf8_boundary(emoji, 5), "😀a");
}

#[test]
fn build_open_url_attempts_prefers_gio_and_guards_xdg_open_fallback() {
    let url = "https://example.org/docs?a=1&b=$(id)";
    let attempts = build_open_url_attempts(url);
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0].0, "gio");
    assert_eq!(attempts[0].1, vec!["open", "--", url]);
    assert_eq!(attempts[1].0, "xdg-open");
    assert_eq!(attempts[1].1, vec![url]);

    // Defensive guard: leading-dash strings must never be passed to `xdg-open` without `--`.
    for dash in ["--evil", "-x"] {
        let dash_attempts = build_open_url_attempts(dash);
        assert_eq!(dash_attempts.len(), 1);
        assert_eq!(dash_attempts[0].0, "gio");
        assert_eq!(dash_attempts[0].1, vec!["open", "--", dash]);
    }
}

#[test]
fn find_executable_in_path_rejects_unsafe_names_and_relative_dirs() {
    let dir = TestTempDir::new("find-exec");
    let exe = dir.write_script("tool", "#!/bin/sh\nexit 0\n");
    let non_exec = dir.path().join("plain");
    std::fs::write(&non_exec, "not exec").unwrap();
    let sub_dir = dir.path().join("adir");
    std::fs::create_dir_all(&sub_dir).unwrap();

    let path_val = format!("relative:.:{}/../{}:{}", dir.path().display(), "x", dir.path().display());
    let path_os = OsStr::new(&path_val);
    assert_eq!(find_executable_in_path("tool", path_os), Some(exe));
    assert_eq!(find_executable_in_path("plain", path_os), None);
    assert_eq!(find_executable_in_path("adir", path_os), None);

    for bad_name in ["", ".", "..", "a/b", "a\0b", "bad\nname"] {
        assert_eq!(find_executable_in_path(bad_name, path_os), None);
    }
    assert_eq!(find_executable_in_path("tool", OsStr::new("")), None);
    assert_eq!(find_executable_in_path("tool", OsStr::new("relative/dir")), None);
}

#[test]
fn inline_ocr_returns_missing_tool_and_validates_payload_size_before_spawning() {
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

    // Exact MAX_OCR_IMAGE_BYTES passes size check and fails only on MissingTool.
    let exact = vec![0_u8; MAX_OCR_IMAGE_BYTES];
    assert_eq!(
        run_inline_tesseract_ocr(&exact, Some("eng"), Some(&missing), Duration::from_secs(1)),
        Err(InlineOcrError::MissingTool)
    );

    let oversized = vec![0_u8; MAX_OCR_IMAGE_BYTES + 1];
    assert_eq!(
        run_inline_tesseract_ocr(
            &oversized,
            Some("eng"),
            Some(&missing),
            Duration::from_secs(1)
        ),
        Err(InlineOcrError::PayloadTooLarge)
    );
}

#[test]
fn isolated_command_enforces_timeout_output_cap_env_clear_and_path_guards() {
    let dir = TestTempDir::new("isolated");
    // Reject relative, non-executable, and nonexistent paths before spawning.
    let non_exec = dir.path().join("noexec.sh");
    std::fs::write(&non_exec, "#!/bin/sh\nexit 0\n").unwrap();
    for bad in [
        Path::new("sh"),
        non_exec.as_path(),
        Path::new("/nonexistent-niridesk-bin"),
    ] {
        assert!(matches!(
            run_isolated_command(
                bad,
                &[],
                None,
                OsStr::new("/usr/bin:/bin"),
                None,
                Duration::from_secs(1),
                MAX_OCR_OUTPUT_BYTES,
            ),
            Err(InlineOcrError::SpawnFailed(_))
        ));
    }

    // 1. Timeout + process-group kill
    let sleeper = dir.write_script("hang.sh", "#!/bin/sh\nsleep 10\n");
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
    assert!(matches!(res, Err(InlineOcrError::Timeout)));
    assert!(started.elapsed() < Duration::from_secs(2));

    // 2. Output cap strictly bounds stdout to MAX_OCR_OUTPUT_BYTES (64 KiB)
    let noisy = dir.write_script(
        "noisy.sh",
        "#!/bin/sh\nhead -c 200000 /dev/zero | tr '\\0' 'A'\n",
    );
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
    let env_check = dir.write_script("envcheck.sh", "#!/bin/sh\nenv | cut -d= -f1 | sort\n");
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

    // 4. Early-exit child ignoring large stdin must not deadlock writer thread.
    let early = dir.write_script("early.sh", "#!/bin/sh\nexit 0\n");
    let big_stdin = vec![b'Z'; 256 * 1024];
    let early_out = run_isolated_command(
        &early,
        &[],
        Some(&big_stdin),
        OsStr::new("/usr/bin:/bin"),
        None,
        Duration::from_secs(2),
        MAX_OCR_OUTPUT_BYTES,
    )
    .expect("early exit with large stdin should complete");
    assert!(early_out.success);
}

#[test]
fn inline_ocr_stub_runs_with_lang_fallback_failure_detail_and_truncation() {
    let dir = TestTempDir::new("stub");
    dir.write_script(
        "tesseract",
        "#!/bin/sh\nif [ \"$1\" = \"--list-langs\" ]; then\n  printf 'List of available languages (1):\\neng\\n'\n  exit 0\nfi\nprintf '  OCR:%s:%s  ' \"$4\" \"$(cat | wc -c | tr -d ' ')\"\n",
    );

    let path_val = format!("{}:/usr/bin:/bin", dir.path().display());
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

    // Non-zero exit with empty stderr reports `exit <code>`.
    dir.write_script(
        "tesseract",
        "#!/bin/sh\nif [ \"$1\" = \"--list-langs\" ]; then exit 0; fi\nexit 7\n",
    );
    assert_eq!(
        run_inline_tesseract_ocr(
            b"1234",
            Some("eng"),
            Some(OsStr::new(&path_val)),
            Duration::from_secs(2)
        ),
        Err(InlineOcrError::Failed("exit 7".to_string()))
    );

    // Non-zero exit with >240-byte stderr truncates cleanly at UTF-8 boundary.
    dir.write_script(
        "tesseract",
        "#!/bin/sh\nif [ \"$1\" = \"--list-langs\" ]; then exit 0; fi\nhead -c 400 /dev/zero | tr '\\0' 'E' >&2\nexit 1\n",
    );
    match run_inline_tesseract_ocr(
        b"1234",
        Some("eng"),
        Some(OsStr::new(&path_val)),
        Duration::from_secs(2),
    ) {
        Err(InlineOcrError::Failed(msg)) => assert_eq!(msg.len(), 240),
        other => panic!("expected truncated Failed error, got {other:?}"),
    }

    // Stdout exceeding MAX_OCR_OUTPUT_BYTES flags `truncated = true`.
    dir.write_script(
        "tesseract",
        "#!/bin/sh\nif [ \"$1\" = \"--list-langs\" ]; then exit 0; fi\nhead -c 100000 /dev/zero | tr '\\0' 'T'\n",
    );
    let trunc = run_inline_tesseract_ocr(
        b"1234",
        Some("eng"),
        Some(OsStr::new(&path_val)),
        Duration::from_secs(2),
    )
    .expect("large stdout should truncate cleanly");
    assert!(trunc.truncated);
    assert_eq!(trunc.text.len(), MAX_OCR_OUTPUT_BYTES);
}

#[test]
fn inline_ocr_shares_single_overall_timeout_budget_across_probe_and_run() {
    let dir = TestTempDir::new("budget");
    dir.write_script(
        "tesseract",
        "#!/bin/sh\nif [ \"$1\" = \"--list-langs\" ]; then\n  sleep 0.12\n  printf 'List of available languages (1):\\neng\\n'\n  exit 0\nfi\nsleep 0.25\nprintf 'late'\n",
    );

    let path_val = format!("{}:/usr/bin:/bin", dir.path().display());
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
}
