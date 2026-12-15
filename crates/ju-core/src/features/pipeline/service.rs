use crate::features::config::model::{AppConfig, LanguageOutputMode, ModeBehavior};
use crate::features::config::service::resolve_mode_behavior;
use crate::features::glossary::model::VoiceGlossary;
use crate::features::glossary::service::{apply_glossary, resolve_mode};
use crate::features::pipeline::model::{PipelineInput, PipelineOutput, SkipReason};

fn is_separator_char(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '、' | '。' | ',' | '.' | '!' | '?' | '！' | '？' | '・')
}

fn is_terminal_punctuation(sep: &str) -> bool {
    sep.chars()
        .any(|ch| matches!(ch, '。' | '.' | '!' | '?' | '！' | '？'))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token<'a> {
    Word(&'a str),
    Sep(&'a str),
}

fn tokenize(text: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut start = 0;
    let mut in_sep: Option<bool> = None;

    for (idx, ch) in text.char_indices() {
        let sep = is_separator_char(ch);
        match in_sep {
            None => {
                in_sep = Some(sep);
                start = idx;
            }
            Some(prev_sep) if prev_sep != sep => {
                let slice = &text[start..idx];
                tokens.push(if prev_sep {
                    Token::Sep(slice)
                } else {
                    Token::Word(slice)
                });
                start = idx;
                in_sep = Some(sep);
            }
            _ => {}
        }
    }

    if let Some(prev_sep) = in_sep {
        let slice = &text[start..];
        tokens.push(if prev_sep {
            Token::Sep(slice)
        } else {
            Token::Word(slice)
        });
    }

    tokens
}

/// Removes configured filler words at utterance boundaries (standalone, leading,
/// and separator-delimited mid-sentence positions) without corrupting substrings
/// inside ordinary words.
pub fn remove_fillers(text: &str, filler_words: &[String]) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() || filler_words.is_empty() {
        return trimmed.to_string();
    }

    let tokens = tokenize(trimmed);
    let is_filler = |word: &str| {
        filler_words
            .iter()
            .any(|f| !f.is_empty() && f.trim() == word)
    };

    // Keep track of retained non-filler words and the separator(s) between them.
    let mut kept_words: Vec<&str> = Vec::new();
    let mut seps_before: Vec<Option<&str>> = Vec::new();
    let mut pending_sep: Option<&str> = None;
    let mut trailing_terminal_sep: Option<&str> = None;
    let mut saw_trailing_filler_after_last_word = false;

    for token in tokens {
        match token {
            Token::Sep(sep) => {
                if kept_words.is_empty() {
                    continue;
                }
                if saw_trailing_filler_after_last_word {
                    if is_terminal_punctuation(sep) {
                        trailing_terminal_sep = Some(sep);
                    }
                } else {
                    pending_sep.get_or_insert(sep);
                }
            }
            Token::Word(word) => {
                if is_filler(word) {
                    if !kept_words.is_empty() {
                        saw_trailing_filler_after_last_word = true;
                    }
                } else {
                    seps_before.push(pending_sep.take());
                    kept_words.push(word);
                    trailing_terminal_sep = None;
                    saw_trailing_filler_after_last_word = false;
                }
            }
        }
    }

    if kept_words.is_empty() {
        return String::new();
    }

    let mut out = String::with_capacity(trimmed.len());
    for (idx, word) in kept_words.iter().enumerate() {
        if idx > 0 {
            if let Some(sep) = seps_before[idx] {
                out.push_str(sep);
            }
        }
        out.push_str(word);
    }

    if let Some(term_sep) = trailing_terminal_sep {
        out.push_str(term_sep);
    } else if !saw_trailing_filler_after_last_word {
        if let Some(sep) = pending_sep {
            out.push_str(sep);
        }
    }

    out.trim().to_string()
}

/// Trims surrounding whitespace and strips trailing Japanese sentence-ending `'。'`.
pub fn strip_trailing_period(text: &str) -> String {
    text.trim().trim_end_matches('。').trim().to_string()
}

fn expand_bilingual_template(template: &str, ja: &str, en: &str) -> String {
    let mut out = String::with_capacity(template.len() + ja.len() + en.len());
    let mut rest = template;
    while !rest.is_empty() {
        if let Some(after_ja) = rest.strip_prefix("{ja}") {
            out.push_str(ja);
            rest = after_ja;
        } else if let Some(after_en) = rest.strip_prefix("{en}") {
            out.push_str(en);
            rest = after_en;
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

/// Formats Japanese and/or English text according to [`LanguageOutputMode`].
pub fn format_language_output(
    mode: &LanguageOutputMode,
    ja: &str,
    en: Option<&str>,
    template: &str,
) -> String {
    match mode {
        LanguageOutputMode::JapaneseOnly => ja.trim().to_string(),
        LanguageOutputMode::EnglishTranslationOnly => en.unwrap_or("").trim().to_string(),
        LanguageOutputMode::BilingualJaEn => {
            expand_bilingual_template(template, ja.trim(), en.unwrap_or("").trim())
                .trim()
                .to_string()
        }
    }
}

const WHISPER_HALLUCINATION_PHRASES: &[&str] = &[
    "ご視聴ありがとうございました",
    "ご視聴ありがとうございます",
    "ご視聴いただきありがとうございました",
    "ご視聴いただきありがとうございます",
    "最後までご視聴ありがとうございました",
    "最後までご視聴いただきありがとうございました",
    "チャンネル登録よろしくお願いします",
    "チャンネル登録お願いします",
    "高評価とチャンネル登録よろしくお願いします",
    "ご清聴ありがとうございました",
    "字幕は自動生成されています",
    "字幕を作成しました",
    "thank you for watching",
    "thanks for watching",
    "please subscribe",
    "[blank_audio]",
    "(音楽)",
    "（音楽）",
    "[音楽]",
    "(無音)",
    "（無音）",
    "[無音]",
    "(拍手)",
    "（拍手）",
    "[拍手]",
    "[music]",
    "(music)",
    "[silence]",
    "(silence)",
];

fn is_hallucination_trim_char(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '。' | '、' | '.' | ',' | '!' | '?' | '！' | '？' | '…' | '♪'
        )
}

/// Returns `true` when `text` exactly matches a known Whisper silence hallucination.
pub fn is_whisper_hallucination(text: &str) -> bool {
    let normalized = text
        .trim_matches(is_hallucination_trim_char)
        .to_ascii_lowercase();
    !normalized.is_empty() && WHISPER_HALLUCINATION_PHRASES.contains(&normalized.as_str())
}

/// Returns `true` when `text` contains no alphanumeric characters.
pub fn is_punctuation_or_symbols_only(text: &str) -> bool {
    !text.chars().any(char::is_alphanumeric)
}

/// Prepares Japanese transcription text for output and translation.
/// Returns an empty string for silence hallucinations, fillers-only, or symbols-only text.
pub fn prepare_japanese_text(
    raw_text: &str,
    config: &AppConfig,
    behavior: &ModeBehavior,
    glossary: &VoiceGlossary,
    matched_mode: Option<&str>,
) -> String {
    let trimmed = raw_text.trim();
    if trimmed.is_empty() || is_whisper_hallucination(trimmed) {
        return String::new();
    }

    let mut ja = trimmed.to_string();
    if behavior.remove_fillers {
        ja = remove_fillers(&ja, &config.filler_words);
    }
    ja = apply_glossary(&ja, glossary, matched_mode);
    if behavior.strip_trailing_period {
        ja = strip_trailing_period(&ja);
    }
    let ja = ja.trim().to_string();
    if ja.is_empty() || is_punctuation_or_symbols_only(&ja) {
        return String::new();
    }
    ja
}

/// Runs the end-to-end Core post-processing pipeline on raw transcription output.
pub fn run_pipeline(
    input: &PipelineInput,
    config: &AppConfig,
    glossary: &VoiceGlossary,
) -> PipelineOutput {
    let matched_mode = resolve_mode(glossary, &input.active_app);
    let behavior = resolve_mode_behavior(config, matched_mode.as_deref());

    if behavior.disabled {
        return PipelineOutput {
            matched_mode,
            behavior,
            final_text: String::new(),
            skip_reason: Some(SkipReason::ModeDisabled),
        };
    }

    let ja = prepare_japanese_text(
        &input.raw_text,
        config,
        &behavior,
        glossary,
        matched_mode.as_deref(),
    );

    let cleaned_en = input
        .translated_text
        .as_deref()
        .map(|raw_en| apply_glossary(raw_en.trim(), glossary, matched_mode.as_deref()))
        .map(|s| s.trim().to_string());

    let missing_required_content = match behavior.language_output {
        LanguageOutputMode::JapaneseOnly => ja.is_empty(),
        LanguageOutputMode::EnglishTranslationOnly => {
            cleaned_en.as_deref().unwrap_or("").is_empty()
        }
        LanguageOutputMode::BilingualJaEn => {
            ja.is_empty() && cleaned_en.as_deref().unwrap_or("").is_empty()
        }
    };

    if missing_required_content {
        return PipelineOutput {
            matched_mode,
            behavior,
            final_text: String::new(),
            skip_reason: Some(SkipReason::EmptyAfterProcessing),
        };
    }

    let final_text = format_language_output(
        &behavior.language_output,
        &ja,
        cleaned_en.as_deref(),
        &behavior.bilingual_template,
    );

    let skip_reason = if final_text.trim().is_empty() {
        Some(SkipReason::EmptyAfterProcessing)
    } else {
        None
    };

    PipelineOutput {
        matched_mode,
        behavior,
        final_text,
        skip_reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::config::model::ModeBehavior;
    use crate::features::glossary::service::parse_glossary_yaml;

    #[test]
    fn removes_fillers_at_leading_mid_sentence_and_standalone_positions() {
        let fillers = AppConfig::default().filler_words;

        // Standalone
        assert_eq!(remove_fillers("えーと", &fillers), "");
        assert_eq!(remove_fillers("あー、うーん。", &fillers), "");

        // Leading
        assert_eq!(
            remove_fillers("えーと、ハローワールド", &fillers),
            "ハローワールド"
        );
        assert_eq!(
            remove_fillers("あー ハローワールド", &fillers),
            "ハローワールド"
        );

        // Mid-sentence
        assert_eq!(
            remove_fillers("今日は、えーと、晴れています。", &fillers),
            "今日は、晴れています。"
        );
        assert_eq!(remove_fillers("今日は あー 晴れ", &fillers), "今日は 晴れ");

        // Ordinary words containing filler characters must remain intact
        assert_eq!(
            remove_fillers("ありがとう うえ", &fillers),
            "ありがとう うえ"
        );
    }

    #[test]
    fn pipeline_skips_disabled_mode_and_empty_after_filler_removal() {
        let glossary = parse_glossary_yaml(
            r#"
app_modes:
  ゲーム:
    - Game.exe
"#,
        )
        .expect("valid glossary");

        let config = AppConfig {
            mode_behaviors: vec![ModeBehavior {
                mode_name: "ゲーム".to_string(),
                disabled: true,
                ..ModeBehavior::default()
            }],
            ..AppConfig::default()
        };

        let disabled_out = run_pipeline(
            &PipelineInput {
                active_app: "Game.exe".to_string(),
                raw_text: "ハローワールド".to_string(),
                translated_text: None,
            },
            &config,
            &glossary,
        );
        assert_eq!(disabled_out.skip_reason, Some(SkipReason::ModeDisabled));
        assert!(disabled_out.final_text.is_empty());

        let empty_out = run_pipeline(
            &PipelineInput {
                active_app: "Notepad.exe".to_string(),
                raw_text: "えーと、あのー。".to_string(),
                translated_text: None,
            },
            &config,
            &glossary,
        );
        assert_eq!(
            empty_out.skip_reason,
            Some(SkipReason::EmptyAfterProcessing)
        );
        assert!(empty_out.final_text.is_empty());
    }

    #[test]
    fn pipeline_supports_japanese_only_english_only_bilingual_and_period_stripping() {
        let glossary = parse_glossary_yaml(
            r#"
app_modes:
  日英モード:
    - Code.exe
  英語モード:
    - Slack.exe
terms:
  - term: "ju"
    aliases: ["じゅ"]
    alias_modes:
      じゅ: global
"#,
        )
        .expect("valid glossary");

        let config = AppConfig {
            mode_behaviors: vec![
                ModeBehavior {
                    mode_name: "日英モード".to_string(),
                    language_output: LanguageOutputMode::BilingualJaEn,
                    bilingual_template: "{ja} / {en}".to_string(),
                    strip_trailing_period: true,
                    ..ModeBehavior::default()
                },
                ModeBehavior {
                    mode_name: "英語モード".to_string(),
                    language_output: LanguageOutputMode::EnglishTranslationOnly,
                    ..ModeBehavior::default()
                },
            ],
            ..AppConfig::default()
        };

        // Fallback JapaneseOnly
        let ja_only = run_pipeline(
            &PipelineInput {
                active_app: "Notepad.exe".to_string(),
                raw_text: "えーと、じゅを起動します。".to_string(),
                translated_text: Some("Start ju.".to_string()),
            },
            &config,
            &glossary,
        );
        assert_eq!(ja_only.skip_reason, None);
        assert_eq!(ja_only.final_text, "juを起動します。");

        // BilingualJaEn + trailing '。' stripped
        let bilingual = run_pipeline(
            &PipelineInput {
                active_app: "Code.exe".to_string(),
                raw_text: "あー、じゅを起動します。".to_string(),
                translated_text: Some("Start ju.".to_string()),
            },
            &config,
            &glossary,
        );
        assert_eq!(bilingual.skip_reason, None);
        assert_eq!(bilingual.final_text, "juを起動します / Start ju.");

        // EnglishTranslationOnly
        let en_only = run_pipeline(
            &PipelineInput {
                active_app: "Slack.exe".to_string(),
                raw_text: "ハローワールド。".to_string(),
                translated_text: Some("Hello world.".to_string()),
            },
            &config,
            &glossary,
        );
        assert_eq!(en_only.skip_reason, None);
        assert_eq!(en_only.final_text, "Hello world.");
    }

    #[test]
    fn prepare_japanese_text_removes_fillers_replaces_glossary_and_strips_period() {
        let glossary = parse_glossary_yaml(
            r#"
terms:
  - term: Rust
    aliases: ["ラスト"]
"#,
        )
        .expect("glossary should parse");
        let config = AppConfig::default();
        let behavior = ModeBehavior {
            strip_trailing_period: true,
            ..ModeBehavior::default()
        };

        let prepared = prepare_japanese_text(
            "えーと、ラストで書きます。",
            &config,
            &behavior,
            &glossary,
            None,
        );
        assert_eq!(prepared, "Rustで書きます");

        let only_fillers =
            prepare_japanese_text("えー、あのー。", &config, &behavior, &glossary, None);
        assert_eq!(only_fillers, "");

        let keep_fillers = ModeBehavior {
            remove_fillers: false,
            ..ModeBehavior::default()
        };
        let kept = prepare_japanese_text("えー ラスト", &config, &keep_fillers, &glossary, None);
        assert_eq!(kept, "えー Rust");
    }

    #[test]
    fn format_language_output_does_not_rescan_placeholders_in_substituted_text() {
        let ja_with_en_placeholder = "テンプレートの {en} を確認してください";
        let en_text = "Please check the placeholder";
        assert_eq!(
            format_language_output(
                &LanguageOutputMode::BilingualJaEn,
                ja_with_en_placeholder,
                Some(en_text),
                "{ja} / {en}",
            ),
            "テンプレートの {en} を確認してください / Please check the placeholder"
        );
        assert_eq!(
            format_language_output(
                &LanguageOutputMode::BilingualJaEn,
                ja_with_en_placeholder,
                Some(en_text),
                "{en} / {ja}",
            ),
            "Please check the placeholder / テンプレートの {en} を確認してください"
        );

        let ja_text = "日本語テキスト";
        let en_with_ja_placeholder = "Keep literal {ja} token";
        assert_eq!(
            format_language_output(
                &LanguageOutputMode::BilingualJaEn,
                ja_text,
                Some(en_with_ja_placeholder),
                "{ja} / {en}",
            ),
            "日本語テキスト / Keep literal {ja} token"
        );
        assert_eq!(
            format_language_output(
                &LanguageOutputMode::BilingualJaEn,
                ja_text,
                Some(en_with_ja_placeholder),
                "{en} / {ja}",
            ),
            "Keep literal {ja} token / 日本語テキスト"
        );
    }

    #[test]
    fn skips_whisper_hallucinations_and_preserves_ordinary_speech() {
        let glossary = VoiceGlossary::default();
        let config = AppConfig::default();
        let behavior = ModeBehavior::default();

        for hallucination in [
            "ご視聴ありがとうございました",
            "  ご視聴ありがとうございました。 ",
            "チャンネル登録よろしくお願いします！",
            "Thank you for watching!",
            "THANKS FOR WATCHING...",
            "[BLANK_AUDIO]",
            "（音楽）",
            "♪ [music] ♪",
        ] {
            assert!(
                is_whisper_hallucination(hallucination),
                "expected hallucination: {hallucination:?}"
            );
            assert_eq!(
                prepare_japanese_text(hallucination, &config, &behavior, &glossary, None),
                ""
            );
        }

        for ordinary in [
            "ありがとうございました",
            "おやすみなさい",
            "ご視聴ありがとうございましたと言った",
        ] {
            assert!(
                !is_whisper_hallucination(ordinary),
                "unexpected hallucination match: {ordinary:?}"
            );
            assert_eq!(
                prepare_japanese_text(ordinary, &config, &behavior, &glossary, None),
                ordinary
            );
        }
    }

    #[test]
    fn skips_punctuation_and_symbols_only_while_keeping_alphanumeric_text() {
        let glossary = VoiceGlossary::default();
        let config = AppConfig::default();
        let behavior = ModeBehavior::default();

        for symbols in ["。", "...", "？！", "♪", "「」", "   "] {
            assert!(
                is_punctuation_or_symbols_only(symbols),
                "expected symbols-only: {symbols:?}"
            );
            assert_eq!(
                prepare_japanese_text(symbols, &config, &behavior, &glossary, None),
                ""
            );
        }

        for meaningful in ["か", "1", "OK"] {
            assert!(
                !is_punctuation_or_symbols_only(meaningful),
                "unexpected symbols-only match: {meaningful:?}"
            );
            assert_eq!(
                prepare_japanese_text(meaningful, &config, &behavior, &glossary, None),
                meaningful
            );
        }
        assert!(!is_punctuation_or_symbols_only("あ"));
    }
}
