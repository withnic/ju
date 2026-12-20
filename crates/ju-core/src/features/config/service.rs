use std::collections::HashSet;

use url::{Host, Url};

use crate::features::config::model::{AppConfig, ModeBehavior, ScreenPoint, TranscriptionRecord};
use crate::shared::error::{JuError, JuResult};

pub const MAX_PRE_RECORDING_SECONDS: u32 = 10;
pub const MIN_DURATION_MS_LOWER: u64 = 50;
pub const MIN_DURATION_MS_UPPER: u64 = 10_000;
pub const SILENCE_RMS_MIN: f32 = 0.0;
pub const SILENCE_RMS_MAX: f32 = 1.0;
pub const CLIPBOARD_RESTORE_DELAY_MAX_MS: u64 = 5_000;
pub const MAX_HISTORY_RECORDS: usize = 20;
pub const TRANSLATION_TARGET_LANG_MIN_LEN: usize = 2;
pub const TRANSLATION_TARGET_LANG_MAX_LEN: usize = 16;

fn strip_windows_drive_prefix(segment: &str) -> &str {
    let bytes = segment.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        &segment[2..]
    } else {
        segment
    }
}

/// Performs lexical safety validation on a user-supplied file path.
///
/// Rejects NUL bytes and `..` path traversal segments across `/` and `\` separators,
/// including Windows drive-relative paths such as `C:..\...`.
pub fn validate_path_lexical(path: &str, field_name: &str) -> JuResult<()> {
    if path.contains('\0') {
        return Err(JuError::ValidationError(format!(
            "{field_name} must not contain NUL bytes"
        )));
    }
    if path.split(['/', '\\']).enumerate().any(|(idx, segment)| {
        let normalized = if idx == 0 {
            strip_windows_drive_prefix(segment)
        } else {
            segment
        };
        normalized == ".."
    }) {
        return Err(JuError::ValidationError(format!(
            "{field_name} must not contain '..' path traversal segments"
        )));
    }
    Ok(())
}

/// Validates an HTTP endpoint URL against scheme, userinfo, and loopback policies.
pub fn validate_endpoint_url(raw_url: &str, allow_external: bool) -> JuResult<()> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(JuError::ValidationError(
            "endpoint_url must not be empty".to_string(),
        ));
    }

    let parsed = Url::parse(trimmed)
        .map_err(|err| JuError::ValidationError(format!("invalid endpoint_url: {err}")))?;

    match parsed.scheme() {
        "http" | "https" => {}
        scheme => {
            return Err(JuError::ValidationError(format!(
                "endpoint_url scheme '{scheme}' is not allowed; only http and https are permitted"
            )));
        }
    }

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(JuError::ValidationError(
            "endpoint_url must not contain userinfo credentials".to_string(),
        ));
    }

    let host = parsed.host().ok_or_else(|| {
        JuError::ValidationError("endpoint_url must include a valid host".to_string())
    })?;

    if !allow_external {
        let is_loopback = match host {
            Host::Domain(domain) => domain.eq_ignore_ascii_case("localhost"),
            Host::Ipv4(ipv4) => ipv4.is_loopback(),
            Host::Ipv6(ipv6) => ipv6.is_loopback(),
        };
        if !is_loopback {
            return Err(JuError::ValidationError(
                "external endpoint_url is disallowed when allow_external_endpoints is false"
                    .to_string(),
            ));
        }
    }

    Ok(())
}

/// Validates a translation target language code (e.g. `en`, `zh-Hans`).
///
/// The value must not be empty or padded with whitespace, must be
/// `2..=16` characters long, and may only contain ASCII alphanumerics, `-`, and `_`.
pub fn validate_translation_target_lang(lang: &str, field_name: &str) -> JuResult<()> {
    let len = lang.len();
    if !(TRANSLATION_TARGET_LANG_MIN_LEN..=TRANSLATION_TARGET_LANG_MAX_LEN).contains(&len) {
        return Err(JuError::ValidationError(format!(
            "{field_name} must be {TRANSLATION_TARGET_LANG_MIN_LEN}..={TRANSLATION_TARGET_LANG_MAX_LEN} characters long"
        )));
    }
    if !lang
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(JuError::ValidationError(format!(
            "{field_name} may only contain ASCII letters, digits, '-' and '_'"
        )));
    }
    Ok(())
}

/// Validates all fields of [`AppConfig`] according to domain bounds and security rules.
pub fn validate_config(config: &AppConfig) -> JuResult<()> {
    if !(1..=MAX_PRE_RECORDING_SECONDS).contains(&config.pre_recording_seconds) {
        return Err(JuError::ValidationError(format!(
            "先行録音の長さは1〜{MAX_PRE_RECORDING_SECONDS}秒で指定してください"
        )));
    }

    if !(MIN_DURATION_MS_LOWER..=MIN_DURATION_MS_UPPER).contains(&config.min_duration_ms) {
        return Err(JuError::ValidationError(format!(
            "min_duration_ms must be within {MIN_DURATION_MS_LOWER}..={MIN_DURATION_MS_UPPER}"
        )));
    }

    if !config.silence_rms_threshold.is_finite()
        || !(SILENCE_RMS_MIN..=SILENCE_RMS_MAX).contains(&config.silence_rms_threshold)
    {
        return Err(JuError::ValidationError(format!(
            "silence_rms_threshold must be a finite value within {SILENCE_RMS_MIN}..={SILENCE_RMS_MAX}"
        )));
    }

    if config.clipboard_restore_delay_ms > CLIPBOARD_RESTORE_DELAY_MAX_MS {
        return Err(JuError::ValidationError(format!(
            "clipboard_restore_delay_ms must be <= {CLIPBOARD_RESTORE_DELAY_MAX_MS}"
        )));
    }

    if config.hotkey.trim().is_empty() {
        return Err(JuError::ValidationError(
            "hotkey must not be empty".to_string(),
        ));
    }
    let quick_hotkey = config.quick_register_hotkey.trim();
    if !quick_hotkey.is_empty() && quick_hotkey.eq_ignore_ascii_case(config.hotkey.trim()) {
        return Err(JuError::ValidationError(
            "単語登録ホットキーは録音ホットキーと別のキーを指定してください".to_string(),
        ));
    }

    validate_path_lexical(&config.model_path, "model_path")?;
    validate_path_lexical(&config.glossary_path, "glossary_path")?;
    validate_path_lexical(&config.translation_model_path, "translation_model_path")?;
    if let Some(server_path) = &config.llama_server_path {
        validate_path_lexical(server_path, "llama_server_path")?;
    }
    validate_translation_target_lang(&config.translation_target_lang, "translation_target_lang")?;

    if let Some(default_url) = &config.default_endpoint_url {
        validate_endpoint_url(default_url, config.allow_external_endpoints)?;
    }

    let mut seen_modes = HashSet::new();
    for behavior in &config.mode_behaviors {
        let trimmed_name = behavior.mode_name.trim();
        if trimmed_name.is_empty() {
            return Err(JuError::ValidationError(
                "mode_behaviors[].mode_name must not be empty".to_string(),
            ));
        }
        if !seen_modes.insert(trimmed_name) {
            return Err(JuError::ValidationError(format!(
                "duplicate mode_name in mode_behaviors: '{trimmed_name}'"
            )));
        }
        if let Some(url) = &behavior.endpoint_url {
            validate_endpoint_url(url, config.allow_external_endpoints)?;
        }
        if let Some(lang) = &behavior.translation_target_lang {
            validate_translation_target_lang(lang, "mode_behaviors[].translation_target_lang")?;
        }
    }

    Ok(())
}

/// Resolves the effective [`ModeBehavior`] for an optional matched mode name.
///
/// Falls back to safe defaults inheriting `default_language_output`,
/// `default_output_destination`, and `default_endpoint_url` from [`AppConfig`]
/// when no mode matches.
pub fn resolve_mode_behavior(config: &AppConfig, matched_mode: Option<&str>) -> ModeBehavior {
    if let Some(mode_name) = matched_mode {
        let target = mode_name.trim();
        if let Some(found) = config
            .mode_behaviors
            .iter()
            .find(|behavior| behavior.mode_name.trim() == target)
        {
            return found.clone();
        }
    }

    ModeBehavior {
        language_output: config.default_language_output.clone(),
        output_destination: config.default_output_destination.clone(),
        endpoint_url: config.default_endpoint_url.clone(),
        ..ModeBehavior::default()
    }
}

/// Resolves the effective translation target language for a resolved [`ModeBehavior`].
///
/// Returns the mode override when set, otherwise [`AppConfig::translation_target_lang`].
pub fn resolve_translation_target_lang(config: &AppConfig, behavior: &ModeBehavior) -> String {
    behavior
        .translation_target_lang
        .clone()
        .unwrap_or_else(|| config.translation_target_lang.clone())
}

/// Decides the badge drag position kept when the settings form saves.
/// `None` from the form clears it; `Some` keeps the latest drag even if the form copy is stale.
pub fn resolve_badge_drag_position(
    saved: Option<ScreenPoint>,
    requested: Option<ScreenPoint>,
) -> Option<ScreenPoint> {
    requested.and(saved.or(requested))
}

/// Parses a JSON string into [`AppConfig`] and validates it.
pub fn parse_config_json(json: &str) -> JuResult<AppConfig> {
    let config: AppConfig = serde_json::from_str(json)
        .map_err(|err| JuError::ValidationError(format!("invalid config JSON: {err}")))?;
    validate_config(&config)?;
    Ok(config)
}

/// Validates and serializes [`AppConfig`] to pretty-printed JSON.
pub fn serialize_config_json(config: &AppConfig) -> JuResult<String> {
    validate_config(config)?;
    serde_json::to_string_pretty(config)
        .map_err(|err| JuError::ValidationError(format!("failed to serialize config: {err}")))
}

/// Inserts a [`TranscriptionRecord`] at the front (newest-first) and truncates
/// the history buffer to [`MAX_HISTORY_RECORDS`].
pub fn push_history_record(history: &mut Vec<TranscriptionRecord>, record: TranscriptionRecord) {
    history.insert(0, record);
    history.truncate(MAX_HISTORY_RECORDS);
}

/// Parses a JSON string into a newest-first history list capped at [`MAX_HISTORY_RECORDS`].
pub fn parse_history_json(json: &str) -> JuResult<Vec<TranscriptionRecord>> {
    let mut records: Vec<TranscriptionRecord> = serde_json::from_str(json)
        .map_err(|err| JuError::ValidationError(format!("invalid history JSON: {err}")))?;
    records.truncate(MAX_HISTORY_RECORDS);
    Ok(records)
}

/// Serializes at most [`MAX_HISTORY_RECORDS`] history records to pretty-printed JSON.
pub fn serialize_history_json(records: &[TranscriptionRecord]) -> JuResult<String> {
    let capped = &records[..records.len().min(MAX_HISTORY_RECORDS)];
    serde_json::to_string_pretty(capped)
        .map_err(|err| JuError::ValidationError(format!("failed to serialize history: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::config::model::{
        BadgePosition, LanguageOutputMode, OutputDestination, RecordingTriggerMode, WhisperDevice,
    };

    #[test]
    fn whisper_device_defaults_to_auto_and_preserves_cpu_selection() {
        let legacy = parse_config_json(r#"{ "model_path": "model.bin" }"#).expect("legacy");
        assert_eq!(legacy.whisper_device, WhisperDevice::Auto);

        let config = AppConfig {
            whisper_device: WhisperDevice::Cpu,
            ..legacy
        };
        let json = serde_json::to_string(&config).expect("serialize config");
        assert_eq!(parse_config_json(&json).expect("parse config"), config);
    }

    #[test]
    fn badge_drag_position_is_optional_and_round_trips() {
        let legacy = parse_config_json(r#"{ "hotkey": "Alt+Space" }"#).expect("legacy");
        assert_eq!(legacy.badge_drag_position, None);

        let config = AppConfig {
            badge_drag_position: Some(ScreenPoint { x: -1200, y: 340 }),
            ..AppConfig::default()
        };
        let json = serialize_config_json(&config).expect("serialize");
        let parsed = parse_config_json(&json).expect("parse");
        assert_eq!(
            parsed.badge_drag_position,
            Some(ScreenPoint { x: -1200, y: 340 })
        );
    }

    #[test]
    fn resolve_badge_drag_position_clears_on_none_and_keeps_latest_drag() {
        let latest = Some(ScreenPoint { x: 10, y: 20 });
        let stale = Some(ScreenPoint { x: 1, y: 2 });
        assert_eq!(resolve_badge_drag_position(latest, None), None);
        assert_eq!(resolve_badge_drag_position(latest, stale), latest);
        assert_eq!(resolve_badge_drag_position(None, stale), stale);
        assert_eq!(resolve_badge_drag_position(None, None), None);
    }

    #[test]
    fn legacy_config_without_badge_position_defaults_to_bottom_right() {
        let legacy_json = r#"{ "model_path": "models/custom.gguf", "hotkey": "Alt+Space" }"#;
        let parsed = parse_config_json(legacy_json).expect("legacy JSON should deserialize");
        assert_eq!(parsed.badge_position, BadgePosition::BottomRight);
        assert_eq!(parsed.output_device_name, None);
        assert_eq!(
            AppConfig::default().badge_position,
            BadgePosition::BottomRight
        );
    }

    #[test]
    fn badge_position_round_trips_all_variants_and_rejects_unknown() {
        for (variant, wire) in [
            (BadgePosition::BottomRight, "bottom_right"),
            (BadgePosition::BottomCenter, "bottom_center"),
            (BadgePosition::BottomLeft, "bottom_left"),
            (BadgePosition::TopRight, "top_right"),
            (BadgePosition::TopCenter, "top_center"),
            (BadgePosition::TopLeft, "top_left"),
        ] {
            let config = AppConfig {
                badge_position: variant.clone(),
                ..AppConfig::default()
            };
            let json = serialize_config_json(&config).expect("serialize");
            assert!(json.contains(&format!("\"badge_position\": \"{wire}\"")));
            let parsed = parse_config_json(&json).expect("parse");
            assert_eq!(parsed.badge_position, variant);
        }

        let invalid = r#"{ "badge_position": "middle" }"#;
        assert!(matches!(
            parse_config_json(invalid),
            Err(JuError::ValidationError(_))
        ));
    }

    #[test]
    fn pre_recording_is_opt_in_and_duration_is_bounded() {
        let mut config = parse_config_json("{}").unwrap();
        assert!(!config.pre_recording_enabled);
        assert_eq!(config.pre_recording_seconds, 3);

        config.pre_recording_enabled = true;
        for seconds in [1, MAX_PRE_RECORDING_SECONDS] {
            config.pre_recording_seconds = seconds;
            assert!(validate_config(&config).is_ok());
        }
        for seconds in [0, MAX_PRE_RECORDING_SECONDS + 1] {
            config.pre_recording_seconds = seconds;
            assert!(validate_config(&config).is_err());
        }
    }

    #[test]
    fn default_config_is_valid_and_has_safe_defaults() {
        let config = AppConfig::default();
        assert_eq!(config.min_duration_ms, 250);
        assert_eq!(config.silence_rms_threshold, 0.01);
        assert_eq!(config.clipboard_restore_delay_ms, 150);
        assert!(!config.startup_enabled);
        assert!(!config.allow_external_endpoints);
        assert_eq!(
            config.default_output_destination,
            OutputDestination::ActiveWindowPaste
        );
        assert_eq!(config.trigger_mode, RecordingTriggerMode::Hold);
        assert!(validate_config(&config).is_ok());
    }

    #[test]
    fn training_config_defaults_and_legacy_json() {
        assert!(!AppConfig::default().training.keep_log);

        let legacy = parse_config_json(r#"{"hotkey": "Alt+Space"}"#).expect("legacy JSON");
        assert_eq!(
            legacy.training,
            crate::features::config::model::TrainingConfig { keep_log: false }
        );

        let empty_training =
            parse_config_json(r#"{"training": {}}"#).expect("empty training object");
        assert!(!empty_training.training.keep_log);

        let enabled =
            parse_config_json(r#"{"training": {"keep_log": true}}"#).expect("keep_log JSON");
        assert!(enabled.training.keep_log);
        let round_trip =
            parse_config_json(&serialize_config_json(&enabled).expect("serialize")).expect("parse");
        assert_eq!(round_trip, enabled);
    }

    #[test]
    fn deserializing_legacy_json_uses_serde_defaults() {
        let legacy_json = r#"{
            "model_path": "models/custom.gguf",
            "glossary_path": "voice-glossary.yaml",
            "hotkey": "Ctrl+Alt+J"
        }"#;

        let parsed = parse_config_json(legacy_json).expect("legacy JSON should deserialize");
        assert_eq!(parsed.model_path, "models/custom.gguf");
        assert_eq!(parsed.hotkey, "Ctrl+Alt+J");
        assert!(!parsed.startup_enabled);
        assert_eq!(
            parsed.default_output_destination,
            OutputDestination::ActiveWindowPaste
        );
        assert_eq!(parsed.min_duration_ms, 250);
        assert!(parsed.restore_clipboard);

        let serialized = serialize_config_json(&parsed).expect("config should serialize");
        let round_trip = parse_config_json(&serialized).expect("round-trip JSON should parse");
        assert_eq!(round_trip, parsed);
    }

    #[test]
    fn validates_numeric_boundaries_and_non_finite_threshold() {
        let mut config = AppConfig {
            min_duration_ms: 49,
            ..AppConfig::default()
        };
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));

        config.min_duration_ms = 10_001;
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));

        config.min_duration_ms = 250;
        config.silence_rms_threshold = f32::NAN;
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));

        config.silence_rms_threshold = f32::INFINITY;
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));

        config.silence_rms_threshold = f32::NEG_INFINITY;
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));

        config.silence_rms_threshold = -0.01;
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));

        config.silence_rms_threshold = 1.1;
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));

        config.silence_rms_threshold = 0.01;
        config.clipboard_restore_delay_ms = 5_001;
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));
    }

    #[test]
    fn rejects_empty_hotkey_and_empty_or_duplicate_mode_names() {
        let mut config = AppConfig {
            hotkey: "   ".to_string(),
            ..AppConfig::default()
        };
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));

        config.hotkey = "Alt+Space".to_string();
        config.mode_behaviors.push(ModeBehavior {
            mode_name: "  ".to_string(),
            ..ModeBehavior::default()
        });
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));

        config.mode_behaviors = vec![
            ModeBehavior {
                mode_name: "プログラミング".to_string(),
                ..ModeBehavior::default()
            },
            ModeBehavior {
                mode_name: "プログラミング".to_string(),
                language_output: LanguageOutputMode::BilingualJaEn,
                ..ModeBehavior::default()
            },
        ];
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));
    }

    #[test]
    fn rejects_unsafe_paths_with_nul_or_parent_traversal() {
        let mut config = AppConfig {
            model_path: "../secret/model.gguf".to_string(),
            ..AppConfig::default()
        };
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));

        config.model_path = r"models\..\model.gguf".to_string();
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));

        config.model_path = r"C:..\secret.gguf".to_string();
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));

        config.model_path = "c:../secret.gguf".to_string();
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));

        config.model_path = "C:..".to_string();
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));

        config.model_path = "models/custom.gguf".to_string();
        config.glossary_path = "glossary\0.yaml".to_string();
        assert!(matches!(
            validate_config(&config),
            Err(JuError::ValidationError(_))
        ));

        config.glossary_path = "C:\\Users\\me\\voice-glossary.yaml".to_string();
        assert!(validate_config(&config).is_ok());
    }

    #[test]
    fn validates_endpoint_urls_and_prevents_ssrf_spoofing() {
        assert!(validate_endpoint_url("http://127.0.0.1:8080/hook", false).is_ok());
        assert!(validate_endpoint_url("http://localhost:3000/events", false).is_ok());
        assert!(validate_endpoint_url("https://[::1]:8443/api", false).is_ok());

        // Non-HTTP schemes
        assert!(validate_endpoint_url("file:///etc/passwd", false).is_err());
        assert!(validate_endpoint_url("javascript:alert(1)", false).is_err());

        // Userinfo credentials
        let userinfo_ip_url = concat!("http://example_user:", "example_pass@127.0.0.1:8080/hook");
        assert!(validate_endpoint_url(userinfo_ip_url, false).is_err());
        assert!(validate_endpoint_url("http://example_user@localhost/hook", false).is_err());

        // Host spoofing and external domains when allow_external_endpoints is false
        assert!(validate_endpoint_url("http://127.0.0.1.evil.com/hook", false).is_err());
        assert!(validate_endpoint_url("https://api.example.com/hook", false).is_err());

        // External domains permitted only when allow_external_endpoints is true
        assert!(validate_endpoint_url("https://api.example.com/hook", true).is_ok());
    }

    #[test]
    fn validate_config_rejects_invalid_default_and_mode_endpoint_urls() {
        let userinfo_ip_url = concat!("http://example_user:", "example_pass@127.0.0.1:8080/hook");

        // default_endpoint_url rejections
        for invalid_url in [
            "https://api.example.com/hook",
            "file:///etc/passwd",
            userinfo_ip_url,
        ] {
            let config = AppConfig {
                default_endpoint_url: Some(invalid_url.to_string()),
                allow_external_endpoints: false,
                ..AppConfig::default()
            };
            assert!(
                matches!(validate_config(&config), Err(JuError::ValidationError(_))),
                "expected default_endpoint_url '{invalid_url}' to be rejected"
            );
        }

        // mode_behaviors[].endpoint_url rejections
        for invalid_url in [
            "https://api.example.com/hook",
            "file:///etc/passwd",
            userinfo_ip_url,
        ] {
            let config = AppConfig {
                allow_external_endpoints: false,
                mode_behaviors: vec![ModeBehavior {
                    mode_name: "カスタム".to_string(),
                    endpoint_url: Some(invalid_url.to_string()),
                    ..ModeBehavior::default()
                }],
                ..AppConfig::default()
            };
            assert!(
                matches!(validate_config(&config), Err(JuError::ValidationError(_))),
                "expected mode endpoint_url '{invalid_url}' to be rejected"
            );
        }

        // Loopback accepted when allow_external_endpoints is false
        let loopback_config = AppConfig {
            default_endpoint_url: Some("http://127.0.0.1:8080/hook".to_string()),
            allow_external_endpoints: false,
            mode_behaviors: vec![ModeBehavior {
                mode_name: "カスタム".to_string(),
                endpoint_url: Some("http://localhost:3000/events".to_string()),
                ..ModeBehavior::default()
            }],
            ..AppConfig::default()
        };
        assert!(validate_config(&loopback_config).is_ok());

        // External accepted when allow_external_endpoints is true
        let external_config = AppConfig {
            default_endpoint_url: Some("https://api.example.com/default".to_string()),
            allow_external_endpoints: true,
            mode_behaviors: vec![ModeBehavior {
                mode_name: "カスタム".to_string(),
                endpoint_url: Some("https://api.example.com/mode".to_string()),
                ..ModeBehavior::default()
            }],
            ..AppConfig::default()
        };
        assert!(validate_config(&external_config).is_ok());
    }

    #[test]
    fn resolve_mode_behavior_falls_back_to_config_defaults() {
        let config = AppConfig {
            default_output_destination: OutputDestination::Both,
            default_endpoint_url: Some("http://127.0.0.1:9000/ingest".to_string()),
            mode_behaviors: vec![ModeBehavior {
                mode_name: "翻訳".to_string(),
                language_output: LanguageOutputMode::EnglishTranslationOnly,
                ..ModeBehavior::default()
            }],
            ..AppConfig::default()
        };

        let matched = resolve_mode_behavior(&config, Some("翻訳"));
        assert_eq!(
            matched.language_output,
            LanguageOutputMode::EnglishTranslationOnly
        );

        let fallback = resolve_mode_behavior(&config, None);
        assert_eq!(fallback.language_output, LanguageOutputMode::JapaneseOnly);
        assert_eq!(fallback.translation_target_lang, None);
        assert_eq!(fallback.output_destination, OutputDestination::Both);
        assert_eq!(
            fallback.endpoint_url.as_deref(),
            Some("http://127.0.0.1:9000/ingest")
        );
        assert!(!fallback.disabled);
    }

    #[test]
    fn resolve_mode_behavior_inherits_default_language_output() {
        let config = AppConfig {
            default_language_output: LanguageOutputMode::BilingualJaEn,
            mode_behaviors: vec![ModeBehavior {
                mode_name: "日本語".to_string(),
                language_output: LanguageOutputMode::JapaneseOnly,
                ..ModeBehavior::default()
            }],
            ..AppConfig::default()
        };

        let fallback = resolve_mode_behavior(&config, Some("未登録"));
        assert_eq!(fallback.language_output, LanguageOutputMode::BilingualJaEn);
        let fallback_none = resolve_mode_behavior(&config, None);
        assert_eq!(
            fallback_none.language_output,
            LanguageOutputMode::BilingualJaEn
        );

        let matched = resolve_mode_behavior(&config, Some("日本語"));
        assert_eq!(matched.language_output, LanguageOutputMode::JapaneseOnly);
    }

    #[test]
    fn resolve_translation_target_lang_prefers_mode_override() {
        let config = AppConfig {
            translation_target_lang: "en".to_string(),
            mode_behaviors: vec![ModeBehavior {
                mode_name: "韓国語".to_string(),
                translation_target_lang: Some("ko".to_string()),
                ..ModeBehavior::default()
            }],
            ..AppConfig::default()
        };

        let korean = resolve_mode_behavior(&config, Some("韓国語"));
        assert_eq!(resolve_translation_target_lang(&config, &korean), "ko");

        let fallback = resolve_mode_behavior(&config, None);
        assert_eq!(resolve_translation_target_lang(&config, &fallback), "en");
    }

    #[test]
    fn deserializing_legacy_json_fills_translation_defaults() {
        let legacy_json = r#"{
            "model_path": "models/custom.gguf",
            "hotkey": "Ctrl+Alt+J",
            "mode_behaviors": [
                { "mode_name": "プログラミング", "language_output": "bilingual_ja_en" }
            ]
        }"#;

        let parsed = parse_config_json(legacy_json).expect("legacy JSON should deserialize");
        assert_eq!(parsed.translation_model_path, "");
        assert_eq!(parsed.llama_server_path, None);
        assert_eq!(
            parsed.default_language_output,
            LanguageOutputMode::JapaneseOnly
        );
        assert_eq!(parsed.translation_target_lang, "en");
        assert_eq!(parsed.mode_behaviors.len(), 1);
        assert_eq!(parsed.mode_behaviors[0].translation_target_lang, None);
        assert_eq!(
            parsed.mode_behaviors[0].language_output,
            LanguageOutputMode::BilingualJaEn
        );
    }

    #[test]
    fn rejects_unsafe_translation_paths() {
        for (model, server) in [
            ("../plamo.gguf", None),
            ("models\\..\\plamo.gguf", None),
            ("C:..\\plamo.gguf", None),
            ("plamo\0.gguf", None),
            ("", Some("../bin/llama-server")),
            ("", Some("bin\0llama-server")),
        ] {
            let config = AppConfig {
                translation_model_path: model.to_string(),
                llama_server_path: server.map(str::to_string),
                ..AppConfig::default()
            };
            assert!(
                matches!(validate_config(&config), Err(JuError::ValidationError(_))),
                "expected model={model:?} server={server:?} to be rejected"
            );
        }

        let ok = AppConfig {
            translation_model_path: "C:\\Users\\me\\plamo.gguf".to_string(),
            llama_server_path: Some("/opt/homebrew/bin/llama-server".to_string()),
            ..AppConfig::default()
        };
        assert!(validate_config(&ok).is_ok());
    }

    #[test]
    fn validates_translation_target_lang_format() {
        for valid in ["en", "ko", "zh-Hans", "pt_BR", "abcdefghijklmnop"] {
            assert!(
                validate_translation_target_lang(valid, "t").is_ok(),
                "expected {valid:?} to be accepted"
            );
        }
        for invalid in [
            "",
            " ",
            "e",
            " en",
            "en ",
            "en\n",
            "abcdefghijklmnopq",
            "en<br>",
            "日本",
            "e n",
            "en\0",
        ] {
            assert!(
                matches!(
                    validate_translation_target_lang(invalid, "t"),
                    Err(JuError::ValidationError(_))
                ),
                "expected {invalid:?} to be rejected"
            );
        }

        let global_invalid = AppConfig {
            translation_target_lang: "  ".to_string(),
            ..AppConfig::default()
        };
        assert!(validate_config(&global_invalid).is_err());

        for mode_lang in ["", "   ", "ko\n", "<ko>"] {
            let config = AppConfig {
                mode_behaviors: vec![ModeBehavior {
                    mode_name: "韓国語".to_string(),
                    translation_target_lang: Some(mode_lang.to_string()),
                    ..ModeBehavior::default()
                }],
                ..AppConfig::default()
            };
            assert!(
                matches!(validate_config(&config), Err(JuError::ValidationError(_))),
                "expected mode lang {mode_lang:?} to be rejected"
            );
        }

        let mode_ok = AppConfig {
            mode_behaviors: vec![ModeBehavior {
                mode_name: "韓国語".to_string(),
                translation_target_lang: Some("ko".to_string()),
                ..ModeBehavior::default()
            }],
            ..AppConfig::default()
        };
        assert!(validate_config(&mode_ok).is_ok());
    }

    fn make_record(idx: usize) -> TranscriptionRecord {
        use crate::features::audio::model::AudioMetadata;
        TranscriptionRecord {
            id: format!("rec-{idx}"),
            timestamp: format!("2026-12-07T00:00:{idx:02}Z"),
            active_app: "Code.exe".to_string(),
            matched_mode: Some("プログラミング".to_string()),
            raw_text: format!("raw {idx}"),
            translated_text: None,
            final_text: format!("final {idx}"),
            audio: AudioMetadata {
                duration_ms: 500,
                rms_db: -20.0,
                normalized_volume: 0.66,
                estimated_emotion: "neutral".to_string(),
            },
        }
    }

    #[test]
    fn push_history_record_keeps_newest_first_up_to_max_20() {
        let mut history = Vec::new();
        for idx in 1..=21 {
            push_history_record(&mut history, make_record(idx));
        }

        assert_eq!(history.len(), MAX_HISTORY_RECORDS);
        assert_eq!(history[0].id, "rec-21");
        assert_eq!(history[19].id, "rec-2");
    }

    #[test]
    fn history_json_round_trip_and_truncates_to_20() {
        let records: Vec<TranscriptionRecord> = (1..=25).map(make_record).collect();
        let json = serialize_history_json(&records).expect("history should serialize");
        let parsed = parse_history_json(&json).expect("history should parse");

        assert_eq!(parsed.len(), MAX_HISTORY_RECORDS);
        assert_eq!(parsed[0].id, "rec-1");
        assert_eq!(parsed[19].id, "rec-20");
    }

    #[test]
    fn quick_register_hotkey_defaults_allows_empty_and_rejects_duplicate() {
        let legacy = parse_config_json(r#"{ "hotkey": "Alt+Space" }"#).expect("legacy");
        assert_eq!(legacy.quick_register_hotkey, "");

        let configured = AppConfig {
            quick_register_hotkey: "Ctrl+Alt+G".to_string(),
            ..AppConfig::default()
        };
        assert!(validate_config(&configured).is_ok());

        let duplicate = AppConfig {
            hotkey: "Alt+Space".to_string(),
            quick_register_hotkey: "alt+space".to_string(),
            ..AppConfig::default()
        };
        assert!(matches!(
            validate_config(&duplicate),
            Err(JuError::ValidationError(_))
        ));
    }
}
