use serde_json::{json, Value};

use crate::features::translation::model::TranslationRequest;
use crate::shared::error::{JuError, JuResult};

/// Minimum `max_tokens` bound for local PLaMo translation requests.
pub const MIN_TRANSLATION_MAX_TOKENS: u32 = 64;
/// Maximum `max_tokens` bound for local PLaMo translation requests.
pub const MAX_TRANSLATION_MAX_TOKENS: u32 = 1024;
const TRANSLATION_TOKENS_PER_CHAR: u32 = 3;

/// Estimates a bounded `max_tokens` limit from `source_text` character length.
pub fn estimate_translation_max_tokens(source_text: &str) -> u32 {
    u32::try_from(source_text.chars().count())
        .unwrap_or(u32::MAX)
        .saturating_mul(TRANSLATION_TOKENS_PER_CHAR)
        .clamp(MIN_TRANSLATION_MAX_TOKENS, MAX_TRANSLATION_MAX_TOKENS)
}

/// Builds an OpenAI-compatible `/v1/chat/completions` payload for PLaMo 3 Translate.
/// Target language selects translation direction via `chat_template_kwargs.target_lang`.
pub fn build_plamo_chat_request(request: &TranslationRequest) -> Value {
    let max_tokens = estimate_translation_max_tokens(&request.source_text);
    json!({
        "messages": [
            { "role": "user", "content": request.source_text }
        ],
        "chat_template_kwargs": { "target_lang": request.target_lang },
        "temperature": 0.0,
        "max_tokens": max_tokens,
        "stream": false
    })
}

/// Extracts the translated text from a `/v1/chat/completions` response body.
///
/// Returns `choices[0].message.content` trimmed. Invalid JSON, missing/empty
/// `choices`, or empty content yield [`JuError::InferenceError`].
pub fn extract_plamo_chat_response(body: &str) -> JuResult<String> {
    let value: Value = serde_json::from_str(body).map_err(|err| {
        JuError::InferenceError(format!("invalid translation response JSON: {err}"))
    })?;

    let first_choice = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .ok_or_else(|| {
            JuError::InferenceError("translation response contains no choices".to_string())
        })?;

    let content = first_choice
        .get("message")
        .and_then(|message| message.get("content"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            JuError::InferenceError("translation response is missing message content".to_string())
        })?;

    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err(JuError::InferenceError(
            "translation response content is empty".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(text: &str, lang: &str) -> TranslationRequest {
        TranslationRequest {
            source_text: text.to_string(),
            target_lang: lang.to_string(),
        }
    }

    #[test]
    fn builds_chat_request_with_target_lang_and_deterministic_settings() {
        let payload = build_plamo_chat_request(&request("こんにちは", "en"));

        assert_eq!(payload["messages"][0]["role"], "user");
        assert_eq!(payload["messages"][0]["content"], "こんにちは");
        assert_eq!(payload["messages"].as_array().map(Vec::len), Some(1));
        assert_eq!(payload["chat_template_kwargs"]["target_lang"], "en");
        assert_eq!(payload["temperature"], 0.0);
        assert_eq!(payload["max_tokens"], MIN_TRANSLATION_MAX_TOKENS);
        assert_eq!(payload["stream"], false);

        let korean = build_plamo_chat_request(&request("ありがとう", "ko"));
        assert_eq!(korean["chat_template_kwargs"]["target_lang"], "ko");
    }

    #[test]
    fn estimates_bounded_max_tokens_from_source_length() {
        assert_eq!(
            estimate_translation_max_tokens(""),
            MIN_TRANSLATION_MAX_TOKENS
        );
        assert_eq!(
            estimate_translation_max_tokens("こんにちは"),
            MIN_TRANSLATION_MAX_TOKENS
        );

        let medium = "あ".repeat(50);
        assert_eq!(estimate_translation_max_tokens(&medium), 150);
        assert_eq!(
            build_plamo_chat_request(&request(&medium, "en"))["max_tokens"],
            150
        );

        let long = "あ".repeat(500);
        assert_eq!(
            estimate_translation_max_tokens(&long),
            MAX_TRANSLATION_MAX_TOKENS
        );
        assert_eq!(
            build_plamo_chat_request(&request(&long, "en"))["max_tokens"],
            MAX_TRANSLATION_MAX_TOKENS
        );
    }

    #[test]
    fn chat_request_keeps_special_characters_as_json_data() {
        let text = "\"quote\" </s> {{ x }}\n改行";
        let payload = build_plamo_chat_request(&request(text, "en"));
        assert_eq!(payload["messages"][0]["content"], text);
    }

    #[test]
    fn extracts_trimmed_first_choice_content() {
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"  Hello world\n"}},{"message":{"content":"second"}}]}"#;
        assert_eq!(
            extract_plamo_chat_response(body).expect("should extract"),
            "Hello world"
        );
    }

    #[test]
    fn rejects_invalid_or_empty_responses() {
        for body in [
            "not json",
            "{}",
            r#"{"choices":[]}"#,
            r#"{"choices":[{"message":{}}]}"#,
            r#"{"choices":[{"message":{"content":null}}]}"#,
            r#"{"choices":[{"message":{"content":"   "}}]}"#,
            r#"{"choices":[{"message":{"content":""}}]}"#,
        ] {
            assert!(
                matches!(
                    extract_plamo_chat_response(body),
                    Err(JuError::InferenceError(_))
                ),
                "expected {body:?} to be rejected"
            );
        }
    }
}
