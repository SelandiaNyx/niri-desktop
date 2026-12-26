//! Interactive Wallpaper Engine `<project_dir>/project.json -> general.properties` parser,
//! localization resolver, HTML markup sanitizer, and property validation helpers.
//!
//! - **What this file owns**:
//!   - Structured property definitions (`ScenePropertyDef`, `ScenePropertyKind`,
//!     `ScenePropertyOption`) for `bool`, `slider`, `combo`, `color`, and `textinput` controls.
//!   - `parse_scene_properties` with UTF-8 BOM stripping, `general.localization` key lookup,
//!     HTML/entity cleanup, banner/text separator filtering, and deterministic `order`/`index` sort.
//! - **Explicitly does NOT own**: Persisting overrides (`WallpaperStateFile::scene_properties_for`
//!   and `set_scene_property` live in `state.rs`) or building `--set-property` CLI arguments
//!   (`controller.rs`).
//! - **Fault-isolation & safety boundaries**: Uses `read_bounded_project_json` to reject symlinks
//!   and manifests >2 MiB; invalid or malformed property entries are individually skipped rather than
//!   failing the entire scene.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::read_bounded_project_json;

/// Option entry inside a Wallpaper Engine `combo` property.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScenePropertyOption {
    pub label: String,
    pub value: String,
}

/// Supported editable property kinds in Wallpaper Engine `project.json -> general.properties`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScenePropertyKind {
    Bool {
        default: bool,
    },
    Slider {
        default: f64,
        min: f64,
        max: f64,
        step: f64,
        precision: u8,
    },
    Combo {
        default: String,
        options: Vec<ScenePropertyOption>,
    },
    Color {
        default: String,
    },
    Text {
        default: String,
    },
}

/// Structured editable scene property parsed from `<project_dir>/project.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScenePropertyDef {
    pub key: String,
    pub label: String,
    pub order: i64,
    pub index: i64,
    pub kind: ScenePropertyKind,
}

/// Parse editable `general.properties` (`bool`, `combo`, `slider`, `color`, `textinput`) from a
/// Wallpaper Engine `project.json` directory (UTF-8 BOM safe, resolves localization keys, strips
/// inline HTML markup, and drops non-editable decorative image banners).
pub fn parse_scene_properties(project_dir: &Path) -> Vec<ScenePropertyDef> {
    let pj = project_dir.join("project.json");
    let Some((_, raw)) = read_bounded_project_json(&pj) else {
        return Vec::new();
    };
    let clean = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let Ok(json) = serde_json::from_str::<Value>(clean) else {
        return Vec::new();
    };
    let Some(general) = json.get("general").and_then(Value::as_object) else {
        return Vec::new();
    };
    let Some(raw_props) = general.get("properties").and_then(Value::as_object) else {
        return Vec::new();
    };

    let mut loc_map: HashMap<String, String> = HashMap::new();
    if let Some(loc_root) = general.get("localization").and_then(Value::as_object) {
        for lang in ["en-us", "en_us", "zh-chs", "zh-cn", "zh_cn"] {
            if let Some(block) = loc_root.get(lang).and_then(Value::as_object) {
                for (lk, lv) in block {
                    if let Some(s) = lv.as_str() {
                        loc_map.insert(lk.clone(), s.to_string());
                    }
                }
            }
        }
    }

    let mut defs = Vec::new();
    for (key, val) in raw_props {
        let Some(obj) = val.as_object() else {
            continue;
        };
        if key.trim().is_empty()
            || key.contains('=')
            || key.chars().any(|c| c.is_control() || is_bidi_format_char(c))
        {
            continue;
        }
        let raw_type = obj
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let raw_text = obj.get("text").and_then(Value::as_str).unwrap_or("");
        let (label, img_only) = clean_scene_prop_label(raw_text, key, &loc_map);

        let kind = match raw_type.as_str() {
            "bool" | "boolean" => {
                let default = match obj.get("value") {
                    Some(Value::Bool(b)) => *b,
                    Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
                    Some(Value::String(s)) => {
                        matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
                    }
                    _ => false,
                };
                ScenePropertyKind::Bool { default }
            }
            "slider" => {
                let mut min = json_to_finite_f64(obj.get("min")).unwrap_or(0.0);
                let mut max = json_to_finite_f64(obj.get("max")).unwrap_or(100.0);
                if max < min {
                    std::mem::swap(&mut min, &mut max);
                }
                if (max - min).abs() < f64::EPSILON {
                    max = min + 1.0;
                }
                let default = json_to_finite_f64(obj.get("value"))
                    .unwrap_or(min)
                    .clamp(min, max);
                let fraction = obj
                    .get("fraction")
                    .and_then(Value::as_bool)
                    .unwrap_or((max - min) <= 2.0);
                let precision = obj
                    .get("precision")
                    .and_then(Value::as_u64)
                    .map(|p| p.min(4) as u8)
                    .unwrap_or(if fraction { 2 } else { 0 });
                let raw_step = json_to_finite_f64(obj.get("step")).unwrap_or(0.0);
                let step = if raw_step > 0.0 {
                    raw_step
                } else if fraction {
                    10_f64.powi(-i32::from(precision.max(1)))
                } else {
                    1.0
                };
                ScenePropertyKind::Slider {
                    default,
                    min,
                    max,
                    step,
                    precision,
                }
            }
            "combo" => {
                let mut options = Vec::new();
                if let Some(arr) = obj.get("options").and_then(Value::as_array) {
                    for entry in arr {
                        let Some(opt_obj) = entry.as_object() else {
                            continue;
                        };
                        let opt_val = json_scalar_to_string(opt_obj.get("value"));
                        if opt_val.is_empty() {
                            continue;
                        }
                        let opt_raw_lbl = opt_obj
                            .get("label")
                            .and_then(Value::as_str)
                            .unwrap_or(&opt_val);
                        let (opt_lbl, _) = clean_scene_prop_label(opt_raw_lbl, &opt_val, &loc_map);
                        options.push(ScenePropertyOption {
                            label: if opt_lbl.is_empty() {
                                opt_val.clone()
                            } else {
                                opt_lbl
                            },
                            value: opt_val,
                        });
                    }
                }
                if options.is_empty() {
                    continue;
                }
                let default_raw = json_scalar_to_string(obj.get("value"));
                let default = if default_raw.is_empty() {
                    options[0].value.clone()
                } else {
                    default_raw
                };
                ScenePropertyKind::Combo { default, options }
            }
            "color" => {
                let default = obj
                    .get("value")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("1 1 1")
                    .to_string();
                ScenePropertyKind::Color { default }
            }
            "textinput" => {
                let default = json_scalar_to_string(obj.get("value"));
                ScenePropertyKind::Text { default }
            }
            // Skip non-editable visual headings/separators (`text`, `group`), texture pickers, and files.
            _ => continue,
        };

        if img_only && label.is_empty() {
            continue;
        }
        let order = json_to_finite_f64(obj.get("order"))
            .map(|n| n.round() as i64)
            .unwrap_or(9999);
        let index = json_to_finite_f64(obj.get("index"))
            .map(|n| n.round() as i64)
            .unwrap_or(9999);
        defs.push(ScenePropertyDef {
            key: key.clone(),
            label: if label.is_empty() { key.clone() } else { label },
            order,
            index,
            kind,
        });
    }

    defs.sort_by(|a, b| {
        a.order
            .cmp(&b.order)
            .then_with(|| a.index.cmp(&b.index))
            .then_with(|| a.key.cmp(&b.key))
    });
    defs
}

fn json_to_finite_f64(v: Option<&Value>) -> Option<f64> {
    let val = v?;
    let num = match val {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    num.is_finite().then_some(num)
}

fn json_scalar_to_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => if *b { "1" } else { "0" }.to_string(),
        _ => String::new(),
    }
}

/// Canonical 17-char Unicode Bidi, zero-width, and BOM format filter matching workspace parity.
fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn clean_scene_prop_label(
    raw_text: &str,
    key: &str,
    loc_map: &HashMap<String, String>,
) -> (String, bool) {
    let mut text = raw_text.trim().to_string();
    if let Some(localized) = loc_map.get(&text) {
        text = localized.trim().to_string();
    }
    if text == "ui_browse_properties_scheme_color" || key == "schemecolor" {
        return ("Scheme Color".to_string(), false);
    }
    if text.starts_with("ui_browse_properties_") {
        text = key.to_string();
    }
    let lower = text.to_ascii_lowercase();
    let had_img = lower.contains("<img");
    let stripped = strip_simple_html_tags(&text);
    let unescaped = stripped
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");
    let collapsed = unescaped
        .split_whitespace()
        .map(|tok| {
            tok.chars()
                .filter(|&c| !c.is_control() && !is_bidi_format_char(c))
                .collect::<String>()
        })
        .filter(|tok| !tok.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.is_empty() {
        return (
            if had_img {
                String::new()
            } else {
                key.to_string()
            },
            had_img,
        );
    }
    let truncated: String = collapsed.chars().take(96).collect();
    (truncated, false)
}

fn strip_simple_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::super::state::WallpaperStateFile;
    use super::*;

    #[test]
    fn parse_scene_properties_and_state_round_trip_work() {
        let tmp = env::temp_dir().join(format!(
            "niridesk-wp-scene-props-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let scene_dir = tmp.join("scene_xray");
        fs::create_dir_all(&scene_dir).unwrap();
        let pj = "\u{feff}{
            \"title\": \"XRay Demo\",
            \"type\": \"scene\",
            \"general\": {
                \"properties\": {
                    \"schemecolor\": {\"order\": 0, \"text\": \"ui_browse_properties_scheme_color\", \"type\": \"color\", \"value\": \"0.5 0.6 0.7\"},
                    \"xray\": {\"order\": 100, \"index\": 1, \"text\": \"<b>X-ray</b> &amp; Peek\", \"type\": \"bool\", \"value\": true},
                    \"variant\": {\"order\": 101, \"index\": 2, \"text\": \"差分\", \"type\": \"combo\", \"value\": \"B1\", \"options\": [{\"label\": \"白丝\", \"value\": \"B1\"}, {\"label\": \"黑丝\", \"value\": \"A1\"}]},
                    \"radius\": {\"order\": 102, \"index\": 3, \"text\": \"\", \"type\": \"slider\", \"min\": 0, \"max\": 1, \"step\": 0.1, \"precision\": 2, \"fraction\": true, \"value\": 0.3},
                    \"banner\": {\"order\": 103, \"text\": \"<img src='spam.png'>\", \"type\": \"text\"}
                }
            }
        }";
        fs::write(scene_dir.join("project.json"), pj).unwrap();
        let props = parse_scene_properties(&scene_dir);
        assert_eq!(props.len(), 4);
        assert_eq!(props[0].key, "schemecolor");
        assert_eq!(props[1].key, "xray");
        assert_eq!(props[1].label, "X-ray & Peek");
        assert_eq!(props[2].key, "variant");
        assert_eq!(props[3].key, "radius");
        assert_eq!(props[3].label, "radius");

        let mut st = WallpaperStateFile::default();
        st.set_scene_property("/wp/3093693276", "xray", "1");
        st.set_scene_property("/wp/3093693276", "variant", "A1");
        assert_eq!(
            st.scene_properties_for("/wp/3093693276"),
            vec![
                ("variant".to_string(), "A1".to_string()),
                ("xray".to_string(), "1".to_string()),
            ]
        );
        assert!(st.reset_scene_properties("/wp/3093693276"));
        assert!(st.scene_properties_for("/wp/3093693276").is_empty());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn parse_scene_properties_rejects_oversized_and_symlinked_manifests() {
        use std::os::unix::fs::symlink;

        let tmp = env::temp_dir().join(format!(
            "niridesk-wp-scene-bounds-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);

        let big_dir = tmp.join("big_proj");
        fs::create_dir_all(&big_dir).unwrap();
        let padding = " ".repeat(2_050_000);
        fs::write(
            big_dir.join("project.json"),
            format!("{{\"title\":\"Huge\",{padding}\"type\":\"scene\"}}"),
        )
        .unwrap();
        assert!(parse_scene_properties(&big_dir).is_empty());

        let outside = tmp.join("outside.json");
        fs::write(&outside, r#"{"title":"Escape","type":"scene"}"#).unwrap();
        let sym_dir = tmp.join("sym_proj");
        fs::create_dir_all(&sym_dir).unwrap();
        symlink(&outside, sym_dir.join("project.json")).unwrap();
        assert!(parse_scene_properties(&sym_dir).is_empty());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn parse_scene_properties_strips_bidi_controls_and_rejects_non_finite_sliders() {
        let tmp = env::temp_dir().join(format!(
            "niridesk-wp-scene-bidi-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let bidi = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
        let pj = format!(
            r#"{{
                "general": {{
                    "properties": {{
                        "bad\u0007key": {{"order": 1, "type": "bool", "value": true}},
                        "bad\u202Ekey": {{"order": 2, "type": "bool", "value": true}},
                        "gain": {{"order": 3, "text": "  Gain{bidi}\u0007\tLevel  ", "type": "slider", "min": "NaN", "max": "1e309", "step": "Infinity", "value": "-Infinity"}},
                        "mode": {{"order": 4, "text": "Mode", "type": "combo", "value": "a", "options": [{{"label": "A{bidi}\u001B", "value": "a"}}]}}
                    }}
                }}
            }}"#
        );
        fs::write(tmp.join("project.json"), pj).unwrap();
        let props = parse_scene_properties(&tmp);
        assert_eq!(props.len(), 2);
        assert_eq!(props[0].key, "gain");
        assert_eq!(props[0].label, "Gain Level");
        match &props[0].kind {
            ScenePropertyKind::Slider { default, min, max, step, .. } => {
                assert!(default.is_finite() && min.is_finite() && max.is_finite() && step.is_finite());
                assert_eq!((*min, *max, *default, *step), (0.0, 100.0, 0.0, 1.0));
            }
            other => panic!("expected slider, got {other:?}"),
        }
        match &props[1].kind {
            ScenePropertyKind::Combo { options, .. } => assert_eq!(options[0].label, "A"),
            other => panic!("expected combo, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&tmp);
    }
}
