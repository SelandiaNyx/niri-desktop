//! Private file and recipient tests. No user workspace, credential or DNS dependency.

use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};

use super::super::{AiConnectionSettings, AiProviderPreset, AiWorkspaceConfig};
use crate::fs_safe::sockets::SocketWorkspace;

const RAW: &str = r#"{
 "profiles": [
    {"name":"Local", "id":"custom", "opaque": 0.00100,
       "settings":{"provider":"openai-compatible","endpoint":"https://service.invalid/v1",
       "model": "old","api_key":"fixture-secret","system_prompt":"private","other": 1.234567890123456789}},
    {"name":"B","id":"other","settings":{"model":"unused","extension":[1,2, 4]}}
 ], "active_profile":"custom", "future":{"n":123456789012345678901234567890}
}
"#;

#[test]
fn same_destination_round_trips_raw_extension_fields_and_exact_undo() {
    let w = SocketWorkspace::new().unwrap();
    let file = w.path().join("ai-workspace.json");
    fs::write(&file, RAW).unwrap();
    let expected = AiWorkspaceConfig::load_from(&file).unwrap();
    let mut next = expected.clone();
    next.profiles[0].settings.model = "new".into();
    assert_eq!(expected.change_profile(&file, Some(&next)).unwrap(), next);
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        RAW.replace("\"old\"", "\"new\"")
    );
    for p in [&file, &w.path().join(".ai-workspace.json.undo")] {
        assert_eq!(fs::metadata(p).unwrap().mode() & 0o777, 0o600);
    }
    assert!(expected.change_profile(&file, Some(&next)).is_err());
    assert_eq!(next.change_profile(&file, None).unwrap(), expected);
    assert_eq!(fs::read_to_string(&file).unwrap(), RAW);
    fs::write(&file, format!("{RAW}  ")).unwrap();
    assert!(expected.change_profile(&file, None).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), format!("{RAW}  "));
}

#[test]
fn a_different_recipient_never_inherits_a_hidden_key_or_prompt() {
    let w = SocketWorkspace::new().unwrap();
    let path = w.path().join("ai-workspace.json");
    fs::write(&path, RAW).unwrap();
    let current = AiWorkspaceConfig::load_from(&path).unwrap();
    let mut next = current.clone();
    next.profiles[0].settings.endpoint = "https://other.invalid/v1".to_owned();
    assert!(current.change_profile(&path, Some(&next)).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), RAW);
    next.profiles[0]
        .settings
        .inherit_private_fields(&current.profiles[0].settings);
    current.change_profile(&path, Some(&next)).unwrap();
    let raw = fs::read_to_string(&path).unwrap();
    assert!(!raw.contains("fixture-secret"));
    assert!(!raw.contains("system_prompt"));
    assert!(raw.contains("1.234567890123456789"));
    assert!(!format!("{current:?}").contains("fixture-secret"));
    let mut explicit = current.profiles[0].settings.clone();
    explicit.api_key_env = "OTHER_TOKEN".into();
    explicit.inherit_private_fields(&current.profiles[0].settings);
    assert_eq!(explicit.api_key, None);
    assert_eq!(explicit.system_prompt, "private");
}

#[test]
fn missing_file_and_duplicate_profiles_have_distinct_write_semantics() {
    let w = SocketWorkspace::new().unwrap();
    let path = w.path().join("ai-workspace.json");
    let current = AiWorkspaceConfig::default();
    let mut next = current.clone();
    next.profiles[0].settings.model = "different".into();
    current.change_profile(&path, Some(&next)).unwrap();
    next.change_profile(&path, None).unwrap();
    assert!(!path.exists());
    for broken in [
        "{".to_owned(),
        RAW.replace("\"id\":\"other\"", "\"id\":\"custom\""),
        RAW.replace(
            "\"model\": \"old\"",
            "\"model\": \"old\", \"model\": \"shadow\"",
        ),
    ] {
        fs::write(&path, &broken).unwrap();
        assert!(current.change_profile(&path, Some(&next)).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);
    }
    fs::remove_file(&path).unwrap();
    symlink(w.path().join("missing"), &path).unwrap();
    assert!(current.change_profile(&path, Some(&next)).is_err());
    assert!(!w.path().join("missing").exists());
}

#[test]
fn provider_display_uses_verified_origin_not_substrings_or_provider_id() {
    let mut s = AiConnectionSettings::from_preset(AiProviderPreset::Ollama);
    for endpoint in [
        "https://api.openai.com.example.org/v1",
        "https://service.invalid/api.openai.com",
        "https://example.org:11434/v1",
        "https://notdeepseek.com",
        "https://api.openai.com:9443/v1",
    ] {
        s.endpoint = endpoint.to_owned();
        assert_eq!(s.inferred_preset(), AiProviderPreset::Custom);
    }
    s.endpoint = "https://api.openai.com/v1".into();
    assert_eq!(s.inferred_preset(), AiProviderPreset::OpenAiCompatible);
    assert_eq!(s.recipient().as_deref(), Some("https://api.openai.com"));
    s.endpoint = "https://user:secret@example.org".into();
    assert!(s.recipient().is_none());
}
