use serde_yaml::{Mapping, Value};

use crate::features::glossary::model::AliasScope;
use crate::features::glossary::service::parse_glossary_yaml;
use crate::shared::clock::utc_compact_timestamp;
use crate::shared::error::{JuError, JuResult};

/// Maximum length of a term, alias, mode name, or app name (Unicode scalar values).
pub const MAX_NAME_CHARS: usize = 100;
/// Maximum length of a term note (Unicode scalar values).
pub const MAX_NOTE_CHARS: usize = 500;

const KEY_TERMS: &str = "terms";
const KEY_TERM: &str = "term";
const KEY_ALIASES: &str = "aliases";
const KEY_CONTEXT_ONLY: &str = "context_only";
const KEY_NOTE: &str = "note";
const KEY_ALIAS_MODES: &str = "alias_modes";
const KEY_HEX_MODES: &str = "hex_modes";
const KEY_APP_MODES: &str = "app_modes";
const GLOBAL_SCOPE: &str = "global";
const BOM: char = '\u{feff}';
const BACKUP_PREFIX: &str = "voice-glossary-";
const BACKUP_SUFFIX: &str = ".yaml";
const BACKUP_DATE_DIGITS: usize = 8;
const BACKUP_TIME_DIGITS: usize = 6;

/// Editable glossary: leading comment block plus the YAML tree (unknown keys kept).
#[derive(Debug, Clone, PartialEq)]
pub struct GlossaryDocument {
    pub header: String,
    pub doc: Value,
}

/// Result of an edit: notices for the user and whether an existing term was extended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditOutcome {
    pub warnings: Vec<String>,
    pub merged_into_existing: bool,
}

fn is_header_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.is_empty() || trimmed.starts_with('#')
}

/// Parses glossary text, splitting off the comment/blank lines before the first key.
pub fn parse_glossary_document(text: &str) -> JuResult<GlossaryDocument> {
    let text = text.strip_prefix(BOM).unwrap_or(text);
    let mut header = String::new();
    let mut body_start = text.len();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if !is_header_line(line) {
            body_start = offset;
            break;
        }
        header.push_str(line.trim_end_matches(['\r', '\n']));
        header.push('\n');
        offset += line.len();
    }
    let body = &text[body_start..];
    let doc = if body.trim().is_empty() {
        Value::Mapping(Mapping::new())
    } else {
        let value: Value = serde_yaml::from_str(body)
            .map_err(|err| JuError::GlossaryParseError(format!("invalid glossary YAML: {err}")))?;
        match value {
            Value::Null => Value::Mapping(Mapping::new()),
            Value::Mapping(_) => value,
            _ => {
                return Err(JuError::GlossaryParseError(
                    "glossary YAML must be a mapping at the top level".to_string(),
                ))
            }
        }
    };
    Ok(GlossaryDocument { header, doc })
}

/// Renders the document (header + YAML, LF) and checks that the glossary reader accepts it.
pub fn render_glossary_document(document: &GlossaryDocument) -> JuResult<String> {
    let yaml = serde_yaml::to_string(&document.doc)
        .map_err(|err| JuError::GlossaryParseError(format!("failed to write YAML: {err}")))?;
    let rendered = format!("{}{}", document.header, yaml.replace("\r\n", "\n"));
    parse_glossary_yaml(&rendered).map_err(|err| {
        JuError::GlossaryParseError(format!("edited glossary does not read back: {err}"))
    })?;
    Ok(rendered)
}

/// Trims `value` and checks it is 1..=`max_chars` long without control characters.
pub fn validate_glossary_text(field: &str, value: &str, max_chars: usize) -> JuResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(JuError::ValidationError(format!(
            "{field}を入力してください"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(JuError::ValidationError(format!(
            "{field}に改行やタブなどの制御文字は使えません"
        )));
    }
    if trimmed.chars().count() > max_chars {
        return Err(JuError::ValidationError(format!(
            "{field}は{max_chars}文字以内にしてください"
        )));
    }
    Ok(trimmed.to_string())
}

fn validate_note(note: &str) -> JuResult<Option<String>> {
    if note.trim().is_empty() {
        return Ok(None);
    }
    validate_glossary_text("メモ", note, MAX_NOTE_CHARS).map(Some)
}

fn key(name: &str) -> Value {
    Value::String(name.to_string())
}

fn root_map(document: &mut GlossaryDocument) -> JuResult<&mut Mapping> {
    if document.doc.is_null() {
        document.doc = Value::Mapping(Mapping::new());
    }
    document.doc.as_mapping_mut().ok_or_else(|| {
        JuError::ValidationError("辞書の一番上がマッピングではありません".to_string())
    })
}

fn terms_mut(document: &mut GlossaryDocument) -> JuResult<&mut Vec<Value>> {
    let root = root_map(document)?;
    let slot = root
        .entry(key(KEY_TERMS))
        .or_insert_with(|| Value::Sequence(Vec::new()));
    if slot.is_null() {
        *slot = Value::Sequence(Vec::new());
    }
    slot.as_sequence_mut()
        .ok_or_else(|| JuError::ValidationError("辞書の terms がリストではありません".to_string()))
}

fn terms_ref(document: &GlossaryDocument) -> &[Value] {
    document
        .doc
        .get(KEY_TERMS)
        .and_then(Value::as_sequence)
        .map_or(&[], Vec::as_slice)
}

fn term_name(entry: &Value) -> Option<&str> {
    match entry {
        Value::String(s) => Some(s.trim()),
        Value::Mapping(map) => map.get(KEY_TERM).and_then(Value::as_str).map(str::trim),
        _ => None,
    }
}

fn term_aliases(entry: &Value) -> Vec<String> {
    match entry.get(KEY_ALIASES) {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Sequence(seq)) => seq
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

fn term_context_only(entry: &Value) -> bool {
    entry
        .get(KEY_CONTEXT_ONLY)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn validate_new_aliases(term: &str, aliases: &[String]) -> JuResult<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for alias in aliases {
        let alias = validate_glossary_text("別名", alias, MAX_NAME_CHARS)?;
        if alias == term {
            return Err(JuError::ValidationError(format!(
                "別名『{alias}』が表記と同じです"
            )));
        }
        if out.contains(&alias) {
            return Err(JuError::ValidationError(format!(
                "別名『{alias}』が重複しています"
            )));
        }
        out.push(alias);
    }
    if out.is_empty() {
        return Err(JuError::ValidationError(
            "別名を 1 つ以上入力してください".to_string(),
        ));
    }
    Ok(out)
}

fn validate_scope_modes(
    document: &GlossaryDocument,
    raw_modes: &[String],
) -> JuResult<Vec<String>> {
    let mut cleaned: Vec<String> = Vec::new();
    for raw in raw_modes {
        let name = validate_glossary_text("モード名", raw, MAX_NAME_CHARS)?;
        if name.eq_ignore_ascii_case(GLOBAL_SCOPE) {
            return Err(JuError::ValidationError(
                "モード名に global は使えません".to_string(),
            ));
        }
        if !cleaned.contains(&name) {
            cleaned.push(name);
        }
    }
    if cleaned.is_empty() {
        return Err(JuError::ValidationError(
            "適用するモードを 1 つ以上選んでください".to_string(),
        ));
    }
    let key_name = mode_key(document)?;
    let modes_map = document.doc.get(key_name).and_then(Value::as_mapping);
    for name in &cleaned {
        let exists = modes_map.is_some_and(|map| find_mode_key(map, name).is_some());
        if !exists {
            return Err(missing_mode(name));
        }
    }
    Ok(cleaned)
}

fn ensure_alias_modes_mut<'a>(map: &'a mut Mapping, term: &str) -> JuResult<&'a mut Mapping> {
    let modes_slot = map
        .entry(key(KEY_ALIAS_MODES))
        .or_insert_with(|| Value::Mapping(Mapping::new()));
    if modes_slot.is_null() {
        *modes_slot = Value::Mapping(Mapping::new());
    }
    modes_slot.as_mapping_mut().ok_or_else(|| {
        JuError::ValidationError(format!(
            "語『{term}』の alias_modes がマッピングではありません"
        ))
    })
}

/// Normalizes a quick-registration alias candidate from selection/clipboard.
/// Returns `None` when empty, multi-line/control-containing, or longer than [`MAX_NAME_CHARS`].
pub fn normalize_quick_alias_candidate(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_control)
        || trimmed.chars().count() > MAX_NAME_CHARS
    {
        return None;
    }
    Some(trimmed.to_string())
}

/// Adds `term` with `aliases` and explicit `scope`, or appends new aliases to the first matching entry.
pub fn add_term_with_scope(
    document: &mut GlossaryDocument,
    term: &str,
    aliases: &[String],
    scope: &AliasScope,
    note: &str,
) -> JuResult<EditOutcome> {
    let term = validate_glossary_text("表記", term, MAX_NAME_CHARS)?;
    let aliases = validate_new_aliases(&term, aliases)?;
    let note = validate_note(note)?;
    let validated_modes = match scope {
        AliasScope::Modes(raw_modes) => Some(validate_scope_modes(document, raw_modes)?),
        AliasScope::Global | AliasScope::ContextOnly => None,
    };

    let mut new_aliases = Vec::new();
    for alias in aliases {
        let mut owned_by_same = false;
        for entry in terms_ref(document) {
            if !term_aliases(entry).contains(&alias) {
                continue;
            }
            match term_name(entry) {
                Some(name) if name == term => owned_by_same = true,
                other => {
                    return Err(JuError::ValidationError(format!(
                        "『{alias}』はすでに『{}』の別名です",
                        other.unwrap_or_default()
                    )))
                }
            }
        }
        if !owned_by_same {
            new_aliases.push(alias);
        }
    }

    let terms = terms_mut(document)?;
    let Some(index) = terms
        .iter()
        .position(|entry| term_name(entry) == Some(term.as_str()))
    else {
        let mut map = Mapping::new();
        map.insert(key(KEY_TERM), Value::String(term));
        map.insert(
            key(KEY_ALIASES),
            Value::Sequence(new_aliases.iter().cloned().map(Value::String).collect()),
        );
        match scope {
            AliasScope::Global => {}
            AliasScope::ContextOnly => {
                map.insert(key(KEY_CONTEXT_ONLY), Value::Bool(true));
            }
            AliasScope::Modes(_) => {
                let mode_list = validated_modes.unwrap_or_default();
                let mut alias_modes = Mapping::new();
                for alias in new_aliases {
                    alias_modes.insert(
                        Value::String(alias),
                        Value::Sequence(mode_list.iter().cloned().map(Value::String).collect()),
                    );
                }
                map.insert(key(KEY_ALIAS_MODES), Value::Mapping(alias_modes));
            }
        }
        if let Some(note) = note {
            map.insert(key(KEY_NOTE), Value::String(note));
        }
        terms.push(Value::Mapping(map));
        return Ok(EditOutcome::default());
    };

    let mut outcome = EditOutcome {
        warnings: Vec::new(),
        merged_into_existing: true,
    };
    let entry = &mut terms[index];
    if let Value::String(name) = entry {
        let mut map = Mapping::new();
        map.insert(key(KEY_TERM), Value::String(name.clone()));
        *entry = Value::Mapping(map);
    }
    let existing_context_only = term_context_only(entry);
    let map = entry
        .as_mapping_mut()
        .ok_or_else(|| JuError::ValidationError(format!("語『{term}』を書き換えられません")))?;

    let aliases_slot = map
        .entry(key(KEY_ALIASES))
        .or_insert_with(|| Value::Sequence(Vec::new()));
    match aliases_slot {
        Value::String(single) => {
            *aliases_slot = Value::Sequence(vec![Value::String(single.clone())])
        }
        Value::Null => *aliases_slot = Value::Sequence(Vec::new()),
        _ => {}
    }
    let alias_seq = aliases_slot.as_sequence_mut().ok_or_else(|| {
        JuError::ValidationError(format!("語『{term}』の aliases がリストではありません"))
    })?;
    alias_seq.extend(new_aliases.iter().cloned().map(Value::String));

    if !new_aliases.is_empty() {
        match scope {
            AliasScope::Modes(_) => {
                let mode_list = validated_modes.unwrap_or_default();
                let modes = ensure_alias_modes_mut(map, &term)?;
                for alias in &new_aliases {
                    modes.insert(
                        Value::String(alias.clone()),
                        Value::Sequence(mode_list.iter().cloned().map(Value::String).collect()),
                    );
                }
            }
            AliasScope::Global if existing_context_only => {
                let modes = ensure_alias_modes_mut(map, &term)?;
                for alias in &new_aliases {
                    modes.insert(Value::String(alias.clone()), key(GLOBAL_SCOPE));
                }
            }
            AliasScope::ContextOnly if !existing_context_only => {
                let modes = ensure_alias_modes_mut(map, &term)?;
                for alias in &new_aliases {
                    modes.insert(Value::String(alias.clone()), Value::Sequence(Vec::new()));
                }
            }
            AliasScope::Global | AliasScope::ContextOnly => {}
        }
    }

    if let Some(note) = note {
        let has_note = map
            .get(KEY_NOTE)
            .is_some_and(|existing| !existing.is_null());
        if has_note {
            outcome
                .warnings
                .push("メモは既存の語のものを残しました".to_string());
        } else {
            map.insert(key(KEY_NOTE), Value::String(note));
        }
    }
    if new_aliases.is_empty() {
        outcome
            .warnings
            .push("別名はすべてこの語にすでにあります".to_string());
    }
    Ok(outcome)
}

/// Adds `term` with `aliases`, or appends the new aliases to the first existing `term` entry.
pub fn add_term(
    document: &mut GlossaryDocument,
    term: &str,
    aliases: &[String],
    context_only: bool,
    note: &str,
) -> JuResult<EditOutcome> {
    let scope = if context_only {
        AliasScope::ContextOnly
    } else {
        AliasScope::Global
    };
    add_term_with_scope(document, term, aliases, &scope, note)
}

/// Lists `(other term, matched text)` where a new alias and another term's alias or
/// spelling contain one another (replacement also applies inside longer words).
pub fn alias_collisions(
    document: &GlossaryDocument,
    term: &str,
    aliases: &[String],
) -> Vec<(String, String)> {
    let term = term.trim();
    let mut out: Vec<(String, String)> = Vec::new();
    let overlaps = |a: &str, x: &str| !x.is_empty() && (x.contains(a) || a.contains(x));
    for alias in aliases.iter().map(|a| a.trim()).filter(|a| !a.is_empty()) {
        for entry in terms_ref(document) {
            let Some(name) = term_name(entry) else {
                continue;
            };
            if name == term {
                continue;
            }
            let mut push = |text: &str| {
                let pair = (name.to_string(), text.to_string());
                if !out.contains(&pair) {
                    out.push(pair);
                }
            };
            if overlaps(alias, name) {
                push(name);
            }
            for other in term_aliases(entry) {
                if other != alias && overlaps(alias, &other) {
                    push(&other);
                }
            }
        }
    }
    out
}

/// Removes every entry whose `term` equals `term`, returning how many were removed.
pub fn remove_term(document: &mut GlossaryDocument, term: &str) -> JuResult<usize> {
    let term = term.trim();
    let terms = terms_mut(document)?;
    let before = terms.len();
    terms.retain(|entry| term_name(entry) != Some(term));
    let removed = before - terms.len();
    if removed == 0 {
        return Err(JuError::ValidationError(format!(
            "語『{term}』が見つかりません"
        )));
    }
    Ok(removed)
}

/// Removes `alias` (and its `alias_modes` key) from every entry whose `term` equals `term`.
pub fn remove_alias(document: &mut GlossaryDocument, term: &str, alias: &str) -> JuResult<()> {
    let term = term.trim();
    let alias = alias.trim();
    let mut removed = false;
    for entry in terms_mut(document)? {
        if term_name(entry) != Some(term) {
            continue;
        }
        let Some(map) = entry.as_mapping_mut() else {
            continue;
        };
        match map.get_mut(KEY_ALIASES) {
            Some(Value::String(single)) if single.trim() == alias => {
                map.insert(key(KEY_ALIASES), Value::Sequence(Vec::new()));
                removed = true;
            }
            Some(Value::Sequence(seq)) => {
                let before = seq.len();
                seq.retain(|v| v.as_str().map(str::trim) != Some(alias));
                removed |= seq.len() != before;
            }
            _ => {}
        }
        if let Some(Value::Mapping(modes)) = map.get_mut(KEY_ALIAS_MODES) {
            modes.retain(|k, _| k.as_str().map(str::trim) != Some(alias));
            if modes.is_empty() {
                map.remove(KEY_ALIAS_MODES);
            }
        }
    }
    if !removed {
        return Err(JuError::ValidationError(format!(
            "語『{term}』に別名『{alias}』が見つかりません"
        )));
    }
    Ok(())
}

/// Chooses the mode key to edit: `hex_modes` or `app_modes` (both is an error, neither is `hex_modes`).
pub fn mode_key(document: &GlossaryDocument) -> JuResult<&'static str> {
    let has_hex = document.doc.get(KEY_HEX_MODES).is_some();
    let has_app = document.doc.get(KEY_APP_MODES).is_some();
    match (has_hex, has_app) {
        (true, true) => Err(JuError::ValidationError(
            "辞書に hex_modes と app_modes の両方があります。どちらか 1 つにしてください"
                .to_string(),
        )),
        (false, true) => Ok(KEY_APP_MODES),
        _ => Ok(KEY_HEX_MODES),
    }
}

fn modes_mut(document: &mut GlossaryDocument) -> JuResult<&mut Mapping> {
    let mode_key = mode_key(document)?;
    let root = root_map(document)?;
    let slot = root
        .entry(key(mode_key))
        .or_insert_with(|| Value::Mapping(Mapping::new()));
    if slot.is_null() {
        *slot = Value::Mapping(Mapping::new());
    }
    slot.as_mapping_mut().ok_or_else(|| {
        JuError::ValidationError(format!("辞書の {mode_key} がマッピングではありません"))
    })
}

fn find_mode_key(modes: &Mapping, name: &str) -> Option<Value> {
    modes
        .keys()
        .find(|k| k.as_str().map(str::trim) == Some(name))
        .cloned()
}

fn missing_mode(name: &str) -> JuError {
    JuError::ValidationError(format!("モード『{name}』が見つかりません"))
}

/// Adds an empty mode named `name` (`global` is reserved for `alias_modes`).
pub fn add_mode(document: &mut GlossaryDocument, name: &str) -> JuResult<()> {
    let name = validate_glossary_text("モード名", name, MAX_NAME_CHARS)?;
    if name.eq_ignore_ascii_case(GLOBAL_SCOPE) {
        return Err(JuError::ValidationError(
            "モード名に global は使えません".to_string(),
        ));
    }
    let modes = modes_mut(document)?;
    if find_mode_key(modes, &name).is_some() {
        return Err(JuError::ValidationError(format!(
            "モード『{name}』はすでにあります"
        )));
    }
    modes.insert(Value::String(name), Value::Sequence(Vec::new()));
    Ok(())
}

/// Removes mode `name` unless an alias scope references it; warns when a mode rule remains.
pub fn remove_mode(
    document: &mut GlossaryDocument,
    name: &str,
    behavior_mode_names: &[String],
) -> JuResult<EditOutcome> {
    let name = name.trim();
    let mut references = Vec::new();
    for entry in terms_ref(document) {
        let Some(Value::Mapping(modes)) = entry.get(KEY_ALIAS_MODES) else {
            continue;
        };
        for (alias, target) in modes {
            let uses_mode = target
                .as_sequence()
                .is_some_and(|seq| seq.iter().any(|m| m.as_str().map(str::trim) == Some(name)));
            if uses_mode {
                references.push(format!(
                    "{} の {}",
                    term_name(entry).unwrap_or_default(),
                    alias.as_str().unwrap_or_default()
                ));
            }
        }
    }
    let modes = modes_mut(document)?;
    let mode = find_mode_key(modes, name).ok_or_else(|| missing_mode(name))?;
    if !references.is_empty() {
        return Err(JuError::ValidationError(format!(
            "モード『{name}』は別名の適用先で使われています: {}",
            references.join("、")
        )));
    }
    modes.remove(&mode);
    let mut outcome = EditOutcome::default();
    if behavior_mode_names.iter().any(|b| b.trim() == name) {
        outcome
            .warnings
            .push(format!("モード『{name}』のモード別ルールが残っています"));
    }
    Ok(outcome)
}

/// Adds `app` to mode `mode` (case-insensitive duplicates are skipped).
pub fn add_app_to_mode(
    document: &mut GlossaryDocument,
    mode: &str,
    app: &str,
) -> JuResult<EditOutcome> {
    let app = validate_glossary_text("アプリ名", app, MAX_NAME_CHARS)?;
    let mode = mode.trim();
    let modes = modes_mut(document)?;
    let mode_value = find_mode_key(modes, mode).ok_or_else(|| missing_mode(mode))?;
    let mut outcome = EditOutcome::default();
    for (other, apps) in modes.iter() {
        if *other == mode_value {
            continue;
        }
        let listed = apps.as_sequence().is_some_and(|seq| {
            seq.iter().any(|a| {
                a.as_str()
                    .is_some_and(|a| a.trim().eq_ignore_ascii_case(&app))
            })
        });
        if listed {
            outcome.warnings.push(format!(
                "『{app}』はモード『{}』にも登録されています（モード名の順で最初に一致したモードが使われます）",
                other.as_str().unwrap_or_default()
            ));
        }
    }
    let slot = modes
        .get_mut(&mode_value)
        .ok_or_else(|| missing_mode(mode))?;
    if slot.is_null() {
        *slot = Value::Sequence(Vec::new());
    }
    let apps = slot.as_sequence_mut().ok_or_else(|| {
        JuError::ValidationError(format!("モード『{mode}』のアプリがリストではありません"))
    })?;
    let duplicate = apps.iter().any(|a| {
        a.as_str()
            .is_some_and(|a| a.trim().eq_ignore_ascii_case(&app))
    });
    if !duplicate {
        apps.push(Value::String(app));
    }
    Ok(outcome)
}

/// Removes `app` (ASCII case-insensitive) from mode `mode`.
pub fn remove_app_from_mode(
    document: &mut GlossaryDocument,
    mode: &str,
    app: &str,
) -> JuResult<()> {
    let mode = mode.trim();
    let app = app.trim();
    let modes = modes_mut(document)?;
    let mode_value = find_mode_key(modes, mode).ok_or_else(|| missing_mode(mode))?;
    let apps = modes
        .get_mut(&mode_value)
        .and_then(Value::as_sequence_mut)
        .ok_or_else(|| {
            JuError::ValidationError(format!("モード『{mode}』にアプリ『{app}』がありません"))
        })?;
    let before = apps.len();
    apps.retain(|a| {
        !a.as_str()
            .is_some_and(|a| a.trim().eq_ignore_ascii_case(app))
    });
    if apps.len() == before {
        return Err(JuError::ValidationError(format!(
            "モード『{mode}』にアプリ『{app}』がありません"
        )));
    }
    Ok(())
}

/// True when `app` is not an executable name, so ju's Windows mode matching may miss it.
pub fn looks_like_display_name(app: &str) -> bool {
    !app.trim().to_ascii_lowercase().ends_with(".exe")
}

/// Moves `app` to the front of `recent` (ASCII case-insensitive), keeping at most `max` names.
pub fn remember_recent_app(recent: &mut Vec<String>, app: &str, max: usize) {
    let app = app.trim();
    if app.is_empty() {
        return;
    }
    recent.retain(|known| !known.eq_ignore_ascii_case(app));
    recent.insert(0, app.to_string());
    recent.truncate(max);
}

/// Trims, drops empty names, de-duplicates and sorts app names ASCII case-insensitively.
pub fn sort_unique_app_names(names: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        let name = name.trim();
        if !name.is_empty() && !out.iter().any(|known| known.eq_ignore_ascii_case(name)) {
            out.push(name.to_string());
        }
    }
    out.sort_by_key(|name| name.to_ascii_lowercase());
    out
}

/// Backup file name `voice-glossary-YYYYMMDD-HHMMSSZ.yaml` (`...Z-<seq>.yaml` when `seq > 0`).
pub fn backup_file_name(now_ms: u64, seq: u32) -> String {
    let stamp = utc_compact_timestamp(now_ms);
    if seq == 0 {
        format!("{BACKUP_PREFIX}{stamp}Z{BACKUP_SUFFIX}")
    } else {
        format!("{BACKUP_PREFIX}{stamp}Z-{seq}{BACKUP_SUFFIX}")
    }
}

fn all_digits(s: &str, len: Option<usize>) -> bool {
    !s.is_empty() && len.is_none_or(|n| s.len() == n) && s.bytes().all(|b| b.is_ascii_digit())
}

fn parse_backup_name(name: &str) -> Option<(String, u64)> {
    let core = name
        .strip_prefix(BACKUP_PREFIX)?
        .strip_suffix(BACKUP_SUFFIX)?;
    let (stamp, rest) = core.split_once('Z')?;
    let (date, time) = stamp.split_once('-')?;
    if !all_digits(date, Some(BACKUP_DATE_DIGITS)) || !all_digits(time, Some(BACKUP_TIME_DIGITS)) {
        return None;
    }
    let seq = if rest.is_empty() {
        0
    } else {
        let digits = rest.strip_prefix('-')?;
        if !all_digits(digits, None) || digits.starts_with('0') {
            return None;
        }
        digits.parse().ok()?
    };
    Some((stamp.to_string(), seq))
}

/// Backup names to delete so that only the newest `keep` remain (by time, then sequence).
pub fn backups_to_remove(names: &[String], keep: usize) -> Vec<String> {
    let mut parsed: Vec<((String, u64), &String)> = names
        .iter()
        .filter_map(|name| parse_backup_name(name).map(|order| (order, name)))
        .collect();
    parsed.sort_by(|a, b| b.0.cmp(&a.0));
    parsed
        .into_iter()
        .skip(keep)
        .map(|(_, name)| name.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> GlossaryDocument {
        parse_glossary_document(text).expect("parse")
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn roundtrip(document: &GlossaryDocument) -> crate::features::glossary::model::VoiceGlossary {
        parse_glossary_yaml(&render_glossary_document(document).expect("render")).expect("reparse")
    }

    const SAMPLE: &str = "# 辞書\n# 二行目\n\nterms:\n  - term: Rust\n    aliases: [\"ラスト\"]\n    context_only: true\n    pin: true\n    custom_key: keep-me\n    alias_modes:\n      ラスト: []\n  - term: Python\n    aliases: [\"バイソン\"]\n    note: 元のメモ\nhex_modes:\n  プログラミング:\n    - Code.exe\nextra_top: 1\n";

    #[test]
    fn add_term_new() {
        let mut d = doc(SAMPLE);
        let out = add_term(
            &mut d,
            " Zed ",
            &strings(&["ゼッド", "Zeddo"]),
            true,
            "エディタ",
        )
        .expect("add");
        assert!(!out.merged_into_existing);
        let g = roundtrip(&d);
        let zed = g.terms.iter().find(|t| t.term == "Zed").expect("zed");
        assert_eq!(zed.aliases, strings(&["ゼッド", "Zeddo"]));
        assert!(zed.context_only);
        assert_eq!(zed.note.as_deref(), Some("エディタ"));
        assert_eq!(g.terms.last().map(|t| t.term.as_str()), Some("Zed"));
    }

    #[test]
    fn add_aliases_to_existing() {
        let mut d = doc(SAMPLE);
        let out = add_term(
            &mut d,
            "Python",
            &strings(&["パイソン", "バイソン"]),
            false,
            "",
        )
        .expect("add");
        assert!(out.merged_into_existing);
        let g = roundtrip(&d);
        assert_eq!(g.terms.len(), 2);
        assert_eq!(g.terms[1].aliases, strings(&["バイソン", "パイソン"]));
        assert!(g.terms[1].alias_modes.is_empty());
    }

    #[test]
    fn add_with_context_only_mismatch() {
        let mut d = doc(SAMPLE);
        add_term(&mut d, "Rust", &strings(&["らすと"]), false, "").expect("add");
        add_term(&mut d, "Python", &strings(&["ぱいそん"]), true, "").expect("add");
        let g = roundtrip(&d);
        use crate::features::glossary::model::AliasModeTarget;
        assert!(g.terms[0].context_only);
        assert_eq!(
            g.terms[0].alias_modes.get("らすと"),
            Some(&AliasModeTarget::Global("global".to_string()))
        );
        assert_eq!(
            g.terms[0].alias_modes.get("ラスト"),
            Some(&AliasModeTarget::Modes(Vec::new()))
        );
        assert!(!g.terms[1].context_only);
        assert_eq!(
            g.terms[1].alias_modes.get("ぱいそん"),
            Some(&AliasModeTarget::Modes(Vec::new()))
        );
    }

    #[test]
    fn add_keeps_existing_note() {
        let mut d = doc(SAMPLE);
        let out = add_term(
            &mut d,
            "Python",
            &strings(&["パイソン"]),
            false,
            "新しいメモ",
        )
        .expect("add");
        assert_eq!(out.warnings, strings(&["メモは既存の語のものを残しました"]));
        add_term(&mut d, "Rust", &strings(&["らすと"]), true, "Rust のメモ").expect("add");
        let g = roundtrip(&d);
        assert_eq!(g.terms[1].note.as_deref(), Some("元のメモ"));
        assert_eq!(g.terms[0].note.as_deref(), Some("Rust のメモ"));
    }

    #[test]
    fn add_to_first_of_duplicate_terms() {
        let mut d = doc("terms:\n  - term: bare\n    aliases: [Bear]\n  - term: bare\n    aliases: [ベア]\n    context_only: true\n");
        add_term(&mut d, "bare", &strings(&["ベア", "bere"]), false, "").expect("add");
        let g = roundtrip(&d);
        assert_eq!(g.terms[0].aliases, strings(&["Bear", "bere"]));
        assert_eq!(g.terms[1].aliases, strings(&["ベア"]));
    }

    #[test]
    fn add_to_string_only_term() {
        let mut d = doc("terms:\n  - \"Kubernetes\"\n  - term: Go\n    aliases: ゴー\n");
        add_term(&mut d, "Kubernetes", &strings(&["クバネティス"]), false, "").expect("add");
        add_term(&mut d, "Go", &strings(&["ごー"]), false, "").expect("add");
        let g = roundtrip(&d);
        assert_eq!(g.terms[0].term, "Kubernetes");
        assert_eq!(g.terms[0].aliases, strings(&["クバネティス"]));
        assert_eq!(g.terms[1].aliases, strings(&["ゴー", "ごー"]));
    }

    #[test]
    fn preserves_unknown_keys_and_order() {
        let mut d = doc(SAMPLE);
        add_term(&mut d, "Rust", &strings(&["らすと"]), true, "").expect("add");
        add_app_to_mode(&mut d, "プログラミング", "Zed.exe").expect("app");
        let text = render_glossary_document(&d).expect("render");
        let order: Vec<usize> = ["terms:", "hex_modes:", "extra_top: 1"]
            .iter()
            .map(|k| text.find(k).expect("key"))
            .collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{text}");
        assert!(text.contains("custom_key: keep-me"));
        assert!(text.contains("pin: true"));
        assert!(text.find("term: Rust").expect("rust") < text.find("term: Python").expect("py"));
        let g = roundtrip(&d);
        assert_eq!(g.terms[0].alias_modes.len(), 1);
        assert_eq!(g.terms[0].aliases, strings(&["ラスト", "らすと"]));
    }

    #[test]
    fn validate_text_rules() {
        assert_eq!(
            validate_glossary_text("表記", "  a  ", 100).expect("ok"),
            "a"
        );
        assert!(validate_glossary_text("表記", "   ", 100).is_err());
        assert!(validate_glossary_text("表記", "a\nb", 100).is_err());
        assert!(validate_glossary_text("表記", "a\tb", 100).is_err());
        let hundred = "あ".repeat(MAX_NAME_CHARS);
        assert!(validate_glossary_text("表記", &hundred, MAX_NAME_CHARS).is_ok());
        let over = "あ".repeat(MAX_NAME_CHARS + 1);
        assert!(validate_glossary_text("表記", &over, MAX_NAME_CHARS).is_err());
    }

    #[test]
    fn validate_add_term_inputs() {
        let mut d = doc(SAMPLE);
        let err = |r: JuResult<EditOutcome>| matches!(r, Err(JuError::ValidationError(_)));
        assert!(err(add_term(&mut d, "", &strings(&["a"]), false, "")));
        assert!(err(add_term(&mut d, "X", &[], false, "")));
        assert!(err(add_term(&mut d, "X", &strings(&["  "]), false, "")));
        assert!(err(add_term(&mut d, "X", &strings(&["X"]), false, "")));
        assert!(err(add_term(
            &mut d,
            "X",
            &strings(&["a", " a "]),
            false,
            ""
        )));
        assert!(err(add_term(
            &mut d,
            "X",
            &strings(&["a"]),
            false,
            &"m".repeat(MAX_NOTE_CHARS + 1)
        )));
        assert!(err(add_term(
            &mut d,
            "X",
            &strings(&["a"]),
            false,
            "a\u{7}"
        )));
        match add_term(&mut d, "X", &strings(&["ラスト"]), false, "") {
            Err(JuError::ValidationError(msg)) => assert!(msg.contains("『Rust』"), "{msg}"),
            other => panic!("expected error, got {other:?}"),
        }
        assert!(add_term(
            &mut d,
            "X",
            &strings(&["a"]),
            false,
            &"m".repeat(MAX_NOTE_CHARS)
        )
        .is_ok());
        assert_eq!(d, {
            let mut expected = doc(SAMPLE);
            add_term(
                &mut expected,
                "X",
                &strings(&["a"]),
                false,
                &"m".repeat(MAX_NOTE_CHARS),
            )
            .expect("add");
            expected
        });
    }

    #[test]
    fn validate_mode_name_global() {
        let mut d = doc(SAMPLE);
        assert!(add_mode(&mut d, "global").is_err());
        assert!(add_mode(&mut d, " GLOBAL ").is_err());
        assert!(add_mode(&mut d, "Global").is_err());
        assert!(add_mode(&mut d, "a\nb").is_err());
    }

    #[test]
    fn substring_collision_warnings() {
        let d = doc("terms:\n  - term: 新影流\n    aliases: [しんかげりゅう]\n  - term: SynKage\n    aliases: [新影, シンカゲ]\n  - term: ラスト\n    aliases: [last]\n");
        let found = alias_collisions(&d, "SynKage", &strings(&["新影", "かげ"]));
        assert_eq!(
            found,
            vec![
                ("新影流".to_string(), "新影流".to_string()),
                ("新影流".to_string(), "しんかげりゅう".to_string()),
            ]
        );
        let equal_term = alias_collisions(&d, "Rust", &strings(&["ラスト"]));
        assert_eq!(
            equal_term,
            vec![("ラスト".to_string(), "ラスト".to_string())]
        );
        let contains = alias_collisions(&d, "Other", &strings(&["シンカゲ流"]));
        assert_eq!(
            contains,
            vec![("SynKage".to_string(), "シンカゲ".to_string())]
        );
        assert!(alias_collisions(&d, "Other", &strings(&["無関係"])).is_empty());
    }

    #[test]
    fn remove_term_removes_all_duplicates() {
        let mut d = doc("terms:\n  - term: bare\n    aliases: [Bear]\n  - term: Rust\n    aliases: [ラスト]\n  - term: bare\n    aliases: [ベア]\n");
        assert_eq!(remove_term(&mut d, "bare").expect("remove"), 2);
        let g = roundtrip(&d);
        assert_eq!(g.terms.len(), 1);
        assert!(remove_term(&mut d, "bare").is_err());
    }

    #[test]
    fn remove_alias_cleans_alias_modes() {
        let mut d = doc("terms:\n  - term: bare\n    aliases: [Bear, bere]\n    alias_modes:\n      bere: [プログラミング]\n  - term: bare\n    aliases: [bere]\n    alias_modes:\n      bere: global\n      other: []\n");
        remove_alias(&mut d, "bare", "bere").expect("remove");
        let text = render_glossary_document(&d).expect("render");
        let g = parse_glossary_yaml(&text).expect("parse");
        assert_eq!(g.terms[0].aliases, strings(&["Bear"]));
        assert!(g.terms[0].alias_modes.is_empty());
        assert!(!text.contains("bere"));
        assert!(g.terms[1].aliases.is_empty());
        assert_eq!(g.terms[1].alias_modes.len(), 1);
        assert!(remove_alias(&mut d, "bare", "bere").is_err());
    }

    #[test]
    fn mode_add_and_remove() {
        let mut d = doc(SAMPLE);
        add_mode(&mut d, "チャット").expect("add");
        assert!(add_mode(&mut d, "チャット").is_err());
        let g = roundtrip(&d);
        assert_eq!(g.app_modes.get("チャット"), Some(&Vec::new()));
        let out = remove_mode(&mut d, "チャット", &strings(&["チャット"])).expect("remove");
        assert_eq!(out.warnings.len(), 1);
        assert!(out.warnings[0].contains("モード別ルール"));
        assert!(remove_mode(&mut d, "チャット", &[]).is_err());
        assert!(!roundtrip(&d).app_modes.contains_key("チャット"));
    }

    #[test]
    fn mode_remove_rejects_alias_mode_reference() {
        let mut d = doc("terms:\n  - term: Rust\n    aliases: [ラスト]\n    alias_modes:\n      ラスト: [プログラミング]\nhex_modes:\n  プログラミング: [Code.exe]\n");
        match remove_mode(&mut d, "プログラミング", &[]) {
            Err(JuError::ValidationError(msg)) => assert!(msg.contains("Rust の ラスト"), "{msg}"),
            other => panic!("expected error, got {other:?}"),
        }
        assert!(roundtrip(&d).app_modes.contains_key("プログラミング"));
    }

    #[test]
    fn app_add_remove_and_overlap() {
        let mut d = doc("hex_modes:\n  B:\n    - Code.exe\n  A: []\n");
        let out = add_app_to_mode(&mut d, "A", "code.exe").expect("add");
        assert_eq!(out.warnings.len(), 1);
        assert!(out.warnings[0].contains("『B』"));
        let dup = add_app_to_mode(&mut d, "A", "CODE.EXE").expect("dup");
        assert_eq!(dup.warnings.len(), 1);
        assert_eq!(roundtrip(&d).app_modes["A"], strings(&["code.exe"]));
        assert!(add_app_to_mode(&mut d, "Missing", "x.exe").is_err());
        assert!(add_app_to_mode(&mut d, "A", "").is_err());
        remove_app_from_mode(&mut d, "A", "Code.EXE").expect("remove");
        assert!(roundtrip(&d).app_modes["A"].is_empty());
        assert!(remove_app_from_mode(&mut d, "A", "Code.exe").is_err());
    }

    #[test]
    fn app_display_name_detection() {
        assert!(looks_like_display_name("Visual Studio Code"));
        assert!(!looks_like_display_name("Code.exe"));
        assert!(!looks_like_display_name(" WindowsTerminal.EXE "));
    }

    #[test]
    fn recent_apps_newest_first_and_capped() {
        let mut recent = Vec::new();
        for app in ["a.exe", "b.exe", "", "  ", "A.EXE", "c.exe"] {
            remember_recent_app(&mut recent, app, 3);
        }
        assert_eq!(recent, vec!["c.exe", "A.EXE", "b.exe"]);
        remember_recent_app(&mut recent, "d.exe", 3);
        assert_eq!(recent, vec!["d.exe", "c.exe", "A.EXE"]);
    }

    #[test]
    fn window_app_names_sorted_unique() {
        let names = ["b.exe", "Code.exe", " ", "code.EXE", "a.exe"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            sort_unique_app_names(names),
            vec!["a.exe", "b.exe", "Code.exe"]
        );
    }

    #[test]
    fn mode_key_hex_or_app_modes() {
        assert_eq!(mode_key(&doc("hex_modes: {}\n")).expect("hex"), "hex_modes");
        assert_eq!(mode_key(&doc("app_modes: {}\n")).expect("app"), "app_modes");
        assert_eq!(mode_key(&doc("terms: []\n")).expect("none"), "hex_modes");
        assert!(mode_key(&doc("hex_modes: {}\napp_modes: {}\n")).is_err());

        let mut app = doc("app_modes:\n  X: []\n");
        add_mode(&mut app, "Y").expect("add");
        let text = render_glossary_document(&app).expect("render");
        assert!(!text.contains("hex_modes"));
        assert!(text.contains("Y: []"));

        let mut none = doc("terms: []\n");
        add_mode(&mut none, "Y").expect("add");
        assert!(render_glossary_document(&none)
            .expect("render")
            .contains("hex_modes:"));

        let mut both = doc("hex_modes: {}\napp_modes: {}\n");
        assert!(add_mode(&mut both, "Y").is_err());
    }

    #[test]
    fn header_comments_kept() {
        let mut d = doc(&format!("\u{feff}{}", SAMPLE.replace('\n', "\r\n")));
        assert_eq!(d.header, "# 辞書\n# 二行目\n\n");
        add_term(&mut d, "Zed", &strings(&["ゼッド"]), false, "").expect("add");
        let text = render_glossary_document(&d).expect("render");
        assert!(text.starts_with("# 辞書\n# 二行目\n\nterms:\n"), "{text}");
        assert!(!text.contains('\r'));
        assert!(!text.starts_with('\u{feff}'));

        let empty = doc("# only comments\n");
        assert_eq!(empty.header, "# only comments\n");
        assert!(roundtrip(&empty).terms.is_empty());
        assert!(doc("").doc.is_mapping());
        assert!(matches!(
            parse_glossary_document("terms: [unclosed"),
            Err(JuError::GlossaryParseError(_))
        ));
        assert!(parse_glossary_document("- a\n").is_err());
    }

    #[test]
    fn special_characters_roundtrip() {
        let mut d = doc("terms: []\n");
        let term = "a: b # c \"d\"";
        let aliases = strings(&[
            "true",
            "- dash",
            " lead",
            "null",
            "'q'",
            "x: y",
            "#hash",
            "&anchor *ref",
        ]);
        add_term(&mut d, term, &aliases, false, "note: \"x\" # y").expect("add");
        add_mode(&mut d, "mode: #1").expect("mode");
        add_app_to_mode(&mut d, "mode: #1", "- app \"x\".exe").expect("app");
        let g = roundtrip(&d);
        assert_eq!(g.terms[0].term, term);
        let expected: Vec<String> = aliases.iter().map(|a| a.trim().to_string()).collect();
        assert_eq!(g.terms[0].aliases, expected);
        assert_eq!(g.terms[0].note.as_deref(), Some("note: \"x\" # y"));
        assert_eq!(g.app_modes["mode: #1"], strings(&["- app \"x\".exe"]));
    }

    #[test]
    fn backup_names_seq_and_format() {
        // 2026-12-16T01:02:03.999Z
        let ms = 1_797_382_923_999;
        assert_eq!(
            backup_file_name(ms, 0),
            "voice-glossary-20261216-010203Z.yaml"
        );
        assert_eq!(
            backup_file_name(ms, 2),
            "voice-glossary-20261216-010203Z-2.yaml"
        );
    }

    #[test]
    fn backup_names_newest_order_by_time_then_seq() {
        let names = strings(&[
            "voice-glossary-20261216-010203Z-1.yaml",
            "voice-glossary-20261216-010203Z.yaml",
            "voice-glossary-20261216-010204Z.yaml",
            "voice-glossary-20261216-010203Z-2.yaml",
            "voice-glossary-20261215-235959Z-10.yaml",
        ]);
        let mut removed = backups_to_remove(&names, 3);
        removed.sort();
        assert_eq!(
            removed,
            strings(&[
                "voice-glossary-20261215-235959Z-10.yaml",
                "voice-glossary-20261216-010203Z.yaml",
            ])
        );
        let ten = strings(&[
            "voice-glossary-20261216-010203Z-2.yaml",
            "voice-glossary-20261216-010203Z-10.yaml",
        ]);
        assert_eq!(
            backups_to_remove(&ten, 1),
            strings(&["voice-glossary-20261216-010203Z-2.yaml"])
        );
    }

    #[test]
    fn backup_names_ignore_unexpected_names() {
        let names = strings(&[
            "voice-glossary-20261216-010203Z.yaml",
            "voice-glossary-2026121-010203Z.yaml",
            "voice-glossary-20261216-010203Z-0.yaml",
            "voice-glossary-20261216-010203Z-.yaml",
            "voice-glossary-20261216-010203Z-+1.yaml",
            "voice-glossary-20261216-010203.yaml",
            "voice-glossary-20261216-010203Z.yml",
            "notes.txt",
            "other-20261216-010203Z.yaml",
        ]);
        assert!(backups_to_remove(&names, 0)
            .iter()
            .all(|n| n == "voice-glossary-20261216-010203Z.yaml"));
        assert_eq!(backups_to_remove(&names, 0).len(), 1);
    }

    #[test]
    fn add_term_with_scope_writes_and_merges_modes() {
        use crate::features::glossary::model::AliasModeTarget;
        let mut d = doc(SAMPLE);
        let out = add_term_with_scope(
            &mut d,
            "Tauri",
            &strings(&["たうり", "タウリ"]),
            &AliasScope::Modes(strings(&[" プログラミング ", "プログラミング"])),
            "フレームワーク",
        )
        .expect("add with mode scope");
        assert!(!out.merged_into_existing);

        // Merge into existing term while preserving existing alias_modes.
        let merged = add_term_with_scope(
            &mut d,
            "Rust",
            &strings(&["らすと"]),
            &AliasScope::Modes(strings(&["プログラミング"])),
            "",
        )
        .expect("merge mode scope");
        assert!(merged.merged_into_existing);

        let g = roundtrip(&d);
        let tauri = g.terms.iter().find(|t| t.term == "Tauri").expect("tauri");
        assert!(!tauri.context_only);
        assert_eq!(
            tauri.alias_modes.get("たうり"),
            Some(&AliasModeTarget::Modes(strings(&["プログラミング"])))
        );
        assert_eq!(
            tauri.alias_modes.get("タウリ"),
            Some(&AliasModeTarget::Modes(strings(&["プログラミング"])))
        );
        let rust = g.terms.iter().find(|t| t.term == "Rust").expect("rust");
        assert_eq!(
            rust.alias_modes.get("ラスト"),
            Some(&AliasModeTarget::Modes(Vec::new()))
        );
        assert_eq!(
            rust.alias_modes.get("らすと"),
            Some(&AliasModeTarget::Modes(strings(&["プログラミング"])))
        );

        // Rejects empty, global, and missing modes.
        for bad in [
            AliasScope::Modes(Vec::new()),
            AliasScope::Modes(strings(&["global"])),
            AliasScope::Modes(strings(&["存在しない"])),
        ] {
            assert!(add_term_with_scope(&mut d, "Bad", &strings(&["ばっど"]), &bad, "").is_err());
        }
    }

    #[test]
    fn normalize_quick_alias_candidate_filters_invalid_inputs() {
        assert_eq!(
            normalize_quick_alias_candidate("  たうり  "),
            Some("たうり".to_string())
        );
        assert_eq!(normalize_quick_alias_candidate("   "), None);
        assert_eq!(normalize_quick_alias_candidate("line1\nline2"), None);
        assert_eq!(normalize_quick_alias_candidate("a\tb"), None);
        let too_long = "あ".repeat(MAX_NAME_CHARS + 1);
        assert_eq!(normalize_quick_alias_candidate(&too_long), None);
        let exact = "あ".repeat(MAX_NAME_CHARS);
        assert_eq!(normalize_quick_alias_candidate(&exact), Some(exact));
    }
}
