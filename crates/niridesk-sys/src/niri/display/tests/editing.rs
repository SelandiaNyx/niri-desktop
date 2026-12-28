//! Verify that the span editor never pretty-prints an unrelated byte.
use super::*;
use crate::niri::OutputIdentityMode;
use crate::niri::display::{OutputTransform, document, patch};

#[test]
fn patch_only_the_selected_value_even_with_comments_crlf_and_nested_rules() {
    let source = concat!(
        "// 屏幕 📺\r\noutput \"out-a\" {\r\n",
        "    // scale 2.0\r\n    scale /* custom */ 1.25  // preserve\r\n",
        "    background-color \"#010203\"\r\n",
        "    layout { gaps 8; }\r\n}\r\n",
        "output \"unplugged\" { off; }\r\n// my notes\r\n"
    );
    let draft = plan(source, sample(), |t| t.scale = 1.5).unwrap();
    let edited = patch::merge(source, &draft).unwrap();
    assert_eq!(edited, source.replace("1.25", "1.5"));
}

#[test]
fn mode_rotation_position_and_vrr_merge_without_reordering_other_properties() {
    let source = "output \"out-a\" { mode \"1600x900@60\"; position y=0 x=0; variable-refresh-rate on-demand=true; }\n";
    let draft = plan(source, sample(), |t| {
        t.mode_index = 1;
        t.position = (-75, 300);
        t.transform = OutputTransform::Rotate90;
        t.refresh = RefreshPolicy::Always;
    })
    .unwrap();
    let edited = patch::merge(source, &draft).unwrap();
    for needle in [
        "mode \"1280x720@59.940\"",
        "position y=300 x=-75",
        "transform \"90\"",
        "on-demand=false",
    ] {
        assert!(edited.contains(needle), "{needle}: {edited}");
    }
    let draft = plan(source, sample(), |t| t.refresh = RefreshPolicy::Off).unwrap();
    let no_vrr = patch::merge(source, &draft).unwrap();
    assert!(!no_vrr.contains("variable-refresh-rate"));
}

#[test]
fn migrate_legacy_matching_only_when_unambiguous_and_preserve_unrelated_manual_blocks() {
    let body = "output \"Panel Wide\" {\n    scale 1.25\n}\n";
    let source =
        format!("// Managed by NiriDesk Studio — validated via `niri validate -c`\n{body}");
    let draft = plan(&source, sample(), |t| t.scale = 1.0).unwrap();
    let edited = patch::merge(&source, &draft).unwrap();
    assert_eq!(edited.matches("output \"").count(), 1);
    assert!(edited.contains("\"Panel Wide Unknown\""));
    let draft = plan(body, sample(), |t| t.scale = 1.0).unwrap();
    assert!(patch::merge(body, &draft).unwrap().starts_with(body));
    let custom = "output \"Panel Wide Unknown\" { scale 1.25; }\n";
    let pin = plan(custom, sample(), |t| {
        t.identity = OutputIdentityMode::Connector
    })
    .unwrap();
    assert_eq!(
        patch::merge(custom, &pin).unwrap(),
        custom.replace("Panel Wide Unknown", "out-a")
    );
}

#[test]
fn refuse_damaged_or_ambiguous_input_before_preview() {
    for source in [
        "output \"out-a\" {",
        "include \"elsewhere\"\n",
        "output \"out-a\" { off; }\noutput \"Panel Wide Unknown\" { scale 2; }\n",
    ] {
        assert!(plan(source, sample(), |t| t.scale = 1.0).is_err());
    }
    let duplicate = "output \"out-a\" { scale 1.25; scale 1.5; }\n";
    let draft = plan(duplicate, sample(), |t| t.scale = 1.75).unwrap();
    assert!(matches!(
        patch::merge(duplicate, &draft),
        Err(DisplayError::Conflict)
    ));
    for malformed in [
        "{".repeat(130),
        "/*".repeat(34),
        "/-".repeat(66),
        " ".repeat(document::MAX_BYTES + 1),
    ] {
        assert!(Rules::parse(&malformed).is_err());
    }
}

#[test]
fn root_must_include_the_file_before_other_output_sources() {
    let line = "include optional=true \"conf/display-settings.kdl\"\n";
    document::check_root(&format!("// setup\n{line}include \"monitor.kdl\"\n")).unwrap();
    for source in [
        format!("include \"other.kdl\"\n{line}"),
        format!("//{line}"),
        format!("/- {line}"),
    ] {
        assert!(document::check_root(&source).is_err());
    }
}

#[test]
fn comment_punctuation_is_bounded_even_without_nested_openers() {
    let noisy = format!("/*{}*/", "*".repeat(1024));
    assert!(Rules::parse(&noisy).is_err());
    let many = format!("/*{}*/", "*".repeat(252));
    Rules::parse(&many).unwrap();
    let deep = format!("{}{}", "example {\n".repeat(128), "}\n".repeat(128));
    Rules::parse(&deep).unwrap();
}

#[test]
fn new_rule_preserves_a_fraction_instead_of_rounding_to_two_places() {
    let draft = plan("", sample(), |t| t.scale = 4.0 / 3.0).unwrap();
    let edited = patch::merge("", &draft).unwrap();
    assert!(edited.contains(&format!("scale {}", 4.0 / 3.0)));
}
