use std::cmp::Reverse;

use crate::features::glossary::model::{AliasModeTarget, AliasScope, GlossaryTerm, VoiceGlossary};
use crate::shared::error::{JuError, JuResult};

/// Parses a `voice-glossary.yaml` document into [`VoiceGlossary`].
///
/// Empty or comment-only YAML documents yield an empty default glossary.
pub fn parse_glossary_yaml(yaml: &str) -> JuResult<VoiceGlossary> {
    if yaml.trim().is_empty() {
        return Ok(VoiceGlossary::default());
    }

    let parsed: Option<VoiceGlossary> = serde_yaml::from_str(yaml)
        .map_err(|err| JuError::GlossaryParseError(format!("invalid glossary YAML: {err}")))?;

    Ok(parsed.unwrap_or_default())
}

/// Deterministically resolves the logical mode name for the given `active_app`.
///
/// Keys in `app_modes` are evaluated in sorted lexicographical order using trimmed
/// ASCII case-insensitive process/app-name matching. Returns `None` when unmatched.
pub fn resolve_mode(glossary: &VoiceGlossary, active_app: &str) -> Option<String> {
    let target = active_app.trim();
    if target.is_empty() {
        return None;
    }

    let mut mode_names: Vec<&String> = glossary.app_modes.keys().collect();
    mode_names.sort();

    for mode_name in mode_names {
        if let Some(apps) = glossary.app_modes.get(mode_name) {
            if apps
                .iter()
                .any(|app| app.trim().eq_ignore_ascii_case(target))
            {
                return Some(mode_name.clone());
            }
        }
    }

    None
}

/// Resolves the effective replacement scope for a single alias of `term`.
pub fn resolve_alias_scope(term: &GlossaryTerm, alias: &str) -> AliasScope {
    match term.alias_modes.get(alias) {
        Some(AliasModeTarget::Global(scope)) => {
            if scope.trim().eq_ignore_ascii_case("global") {
                AliasScope::Global
            } else {
                AliasScope::ContextOnly
            }
        }
        Some(AliasModeTarget::Modes(modes)) => {
            let cleaned: Vec<String> = modes
                .iter()
                .map(|m| m.trim())
                .filter(|m| !m.is_empty())
                .map(str::to_string)
                .collect();
            if cleaned.is_empty() {
                AliasScope::ContextOnly
            } else {
                AliasScope::Modes(cleaned)
            }
        }
        None => {
            if term.context_only {
                AliasScope::ContextOnly
            } else {
                AliasScope::Global
            }
        }
    }
}

fn is_alias_applicable(term: &GlossaryTerm, alias: &str, matched_mode: Option<&str>) -> bool {
    match resolve_alias_scope(term, alias) {
        AliasScope::Global => true,
        AliasScope::Modes(modes) => matched_mode
            .map(str::trim)
            .is_some_and(|mode| modes.iter().any(|entry| entry == mode)),
        AliasScope::ContextOnly => false,
    }
}

/// Applies Toranomaki glossary alias replacements to `text` in a single longest-match pass.
///
/// Replaced spans are never re-scanned, preventing double replacement.
pub fn apply_glossary(text: &str, glossary: &VoiceGlossary, matched_mode: Option<&str>) -> String {
    if text.is_empty() || glossary.terms.is_empty() {
        return text.to_string();
    }

    let mut candidates: Vec<(&str, &str)> = Vec::new();
    for term in &glossary.terms {
        for alias in &term.aliases {
            if alias.is_empty() {
                continue;
            }
            if is_alias_applicable(term, alias, matched_mode) {
                candidates.push((alias.as_str(), term.term.as_str()));
            }
        }
    }

    if candidates.is_empty() {
        return text.to_string();
    }

    // Sort longest aliases first, then lexicographically for determinism.
    candidates.sort_by(|(a, _), (b, _)| {
        Reverse(a.len())
            .cmp(&Reverse(b.len()))
            .then_with(|| a.cmp(b))
    });

    let mut out = String::with_capacity(text.len());
    let mut pos = 0;

    while pos < text.len() {
        let rest = &text[pos..];
        if let Some(&(alias, replacement)) = candidates
            .iter()
            .find(|&&(alias, _)| rest.starts_with(alias))
        {
            out.push_str(replacement);
            pos += alias.len();
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            pos += ch.len_utf8();
        } else {
            break;
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_app_modes_and_legacy_hex_modes_and_empty_yaml() {
        let yaml_app_modes = r#"
app_modes:
  プログラミング:
    - Code.exe
    - WindowsTerminal.exe
terms:
  - term: Rust
    aliases: ["ラスト", "らすと"]
    alias_modes:
      ラスト: global
      らすと: ["プログラミング"]
"#;
        let parsed = parse_glossary_yaml(yaml_app_modes).expect("valid YAML should parse");
        assert!(parsed.app_modes.contains_key("プログラミング"));
        assert_eq!(parsed.terms.len(), 1);

        let yaml_hex_modes = r#"
hex_modes:
  チャット:
    - Slack.exe
terms: []
"#;
        let legacy = parse_glossary_yaml(yaml_hex_modes).expect("hex_modes alias should parse");
        assert!(legacy.app_modes.contains_key("チャット"));

        let empty = parse_glossary_yaml("   \n# comment\n").expect("empty YAML should succeed");
        assert!(empty.terms.is_empty());
        assert!(empty.app_modes.is_empty());
    }

    #[test]
    fn returns_glossary_parse_error_on_invalid_yaml() {
        let broken = "terms:\n  - term: [unclosed";
        let err = parse_glossary_yaml(broken).expect_err("broken YAML should error");
        assert!(matches!(err, JuError::GlossaryParseError(_)));
    }

    #[test]
    fn resolves_mode_deterministically_and_returns_none_when_unmatched() {
        let yaml = r#"
app_modes:
  モードB:
    - Shared.exe
  モードA:
    - Shared.exe
    - Code.exe
"#;
        let glossary = parse_glossary_yaml(yaml).expect("valid YAML");

        assert_eq!(
            resolve_mode(&glossary, "code.exe"),
            Some("モードA".to_string())
        );
        // Lexicographically smaller key wins deterministically when an app appears in multiple modes.
        assert_eq!(
            resolve_mode(&glossary, "Shared.exe"),
            Some("モードA".to_string())
        );
        assert_eq!(resolve_mode(&glossary, "Notepad.exe"), None);
    }

    #[test]
    fn applies_glossary_with_scopes_context_only_and_single_pass_longest_match() {
        let yaml = r#"
app_modes:
  プログラミング:
    - Code.exe
terms:
  - term: "虎の巻"
    aliases: ["とらのまき", "とら"]
    alias_modes:
      とらのまき: global
      とら: []
  - term: "Tauri v2"
    aliases: ["たうり", "たうりぶいつー"]
    alias_modes:
      たうり: ["プログラミング"]
      たうりぶいつー: global
  - term: "ヒント専用"
    aliases: ["ひんと"]
    context_only: true
  - term: "二重防止B"
    aliases: ["二重防止A"]
  - term: "二重防止A"
    aliases: ["置換元"]
"#;
        let glossary = parse_glossary_yaml(yaml).expect("valid YAML");

        // In プログラミング mode:
        // - "とらのまき" (global) -> "虎の巻"
        // - "とら" ([]) -> not replaced
        // - "たうりぶいつー" (longest match) -> "Tauri v2" (not "Tauri v2ぶいつー")
        // - "たうり" (mode-matched) -> "Tauri v2"
        // - "ひんと" (context_only without alias_modes) -> not replaced
        // - "置換元" -> "二重防止A" (single-pass: NOT re-replaced into "二重防止B")
        let input = "とらのまき とら たうりぶいつー たうり ひんと 置換元";
        let output = apply_glossary(input, &glossary, Some("プログラミング"));
        assert_eq!(output, "虎の巻 とら Tauri v2 Tauri v2 ひんと 二重防止A");

        // Unmatched mode: mode-restricted alias "たうり" is not replaced, while global ones are.
        let fallback_output = apply_glossary("たうり とらのまき", &glossary, None);
        assert_eq!(fallback_output, "たうり 虎の巻");
    }

    #[test]
    fn resolves_alias_scope_for_all_variants() {
        let yaml = r#"
terms:
  - term: "Tauri v2"
    aliases: ["たうり", "たうりぶいつー", "無効", "不正"]
    alias_modes:
      たうり: [" プログラミング ", ""]
      たうりぶいつー: global
      無効: []
      不正: "unknown"
  - term: "既定"
    aliases: ["きてい"]
  - term: "文脈"
    aliases: ["ぶんみゃく"]
    context_only: true
"#;
        let glossary = parse_glossary_yaml(yaml).expect("valid YAML");
        let tauri = &glossary.terms[0];
        assert_eq!(
            resolve_alias_scope(tauri, "たうり"),
            AliasScope::Modes(vec!["プログラミング".to_string()])
        );
        assert_eq!(
            resolve_alias_scope(tauri, "たうりぶいつー"),
            AliasScope::Global
        );
        assert_eq!(resolve_alias_scope(tauri, "無効"), AliasScope::ContextOnly);
        assert_eq!(resolve_alias_scope(tauri, "不正"), AliasScope::ContextOnly);
        assert_eq!(
            resolve_alias_scope(&glossary.terms[1], "きてい"),
            AliasScope::Global
        );
        assert_eq!(
            resolve_alias_scope(&glossary.terms[2], "ぶんみゃく"),
            AliasScope::ContextOnly
        );
    }
}
