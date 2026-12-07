//! Presentation layer adapters (Tauri commands, tray menu, status badge).

pub mod badge;
pub mod commands;
pub mod tray;

/// Collects non-empty home directory paths from environment variables for masking.
pub fn collect_env_home_dirs() -> Vec<String> {
    let mut dirs = Vec::new();
    for key in ["USERPROFILE", "HOME"] {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim().trim_end_matches(['/', '\\']);
            if !trimmed.is_empty() && !dirs.iter().any(|existing: &String| existing == trimmed) {
                dirs.push(trimmed.to_string());
            }
        }
    }
    dirs
}

/// Masks home directory paths and URL credentials (`user:pass@`) in diagnostic or error strings.
pub fn mask_sensitive_text(input: &str, home_dirs: &[String]) -> String {
    let mut result = input.to_string();

    let mut normalized_homes: Vec<String> = home_dirs
        .iter()
        .map(|h| h.trim().trim_end_matches(['/', '\\']).to_string())
        .filter(|h| !h.is_empty())
        .collect();
    normalized_homes.sort_by_key(|b| std::cmp::Reverse(b.len()));

    for home in &normalized_homes {
        result = replace_case_insensitive_path_prefix(&result, home, "~");
        let slash_variant = home.replace('\\', "/");
        if slash_variant != *home {
            result = replace_case_insensitive_path_prefix(&result, &slash_variant, "~");
        }
        let backslash_variant = home.replace('/', "\\");
        if backslash_variant != *home {
            result = replace_case_insensitive_path_prefix(&result, &backslash_variant, "~");
        }
    }

    result = mask_generic_home_patterns(&result);
    mask_url_credentials(&result)
}

fn replace_case_insensitive_path_prefix(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    let haystack_lower = haystack.to_ascii_lowercase();
    let needle_lower = needle.to_ascii_lowercase();
    if haystack_lower.len() != haystack.len() || needle_lower.len() != needle.len() {
        return haystack.replace(needle, replacement);
    }

    let mut out = String::with_capacity(haystack.len());
    let mut cursor = 0;
    while let Some(rel_idx) = haystack_lower[cursor..].find(&needle_lower) {
        let start = cursor + rel_idx;
        let end = start + needle.len();
        let next_char = haystack[end..].chars().next();
        let at_boundary = matches!(
            next_char,
            None | Some(
                '/' | '\\' | ' ' | '"' | '\'' | ')' | ']' | ',' | ';' | ':' | '\t' | '\n' | '\r'
            )
        );
        if at_boundary {
            out.push_str(&haystack[cursor..start]);
            out.push_str(replacement);
            cursor = end;
        } else {
            let step = haystack[start..].chars().next().map_or(1, char::len_utf8);
            let next_cursor = start + step;
            out.push_str(&haystack[cursor..next_cursor]);
            cursor = next_cursor;
        }
    }
    out.push_str(&haystack[cursor..]);
    out
}

fn mask_generic_home_patterns(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        // Windows: `<Drive>:\Users\<user>` or `<Drive>:/Users/<user>`
        if i + 9 <= bytes.len()
            && bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && (bytes[i + 2] == b'\\' || bytes[i + 2] == b'/')
            && input[i + 3..].to_ascii_lowercase().starts_with("users")
            && i + 8 < bytes.len()
            && (bytes[i + 8] == b'\\' || bytes[i + 8] == b'/')
        {
            let user_start = i + 9;
            let user_end = find_path_segment_end(input, user_start);
            if user_end > user_start {
                out.push('~');
                i = user_end;
                continue;
            }
        }

        // macOS `/Users/<user>` or Linux `/home/<user>`
        let unix_prefix_len = if input[i..].starts_with("/Users/") {
            Some(7)
        } else if input[i..].starts_with("/home/") {
            Some(6)
        } else {
            None
        };

        if let Some(prefix_len) = unix_prefix_len {
            let preceded_by_boundary = i == 0
                || matches!(
                    bytes[i - 1],
                    b' ' | b'\t' | b'\n' | b'\r' | b'"' | b'\'' | b'(' | b'[' | b'=' | b':'
                );
            if preceded_by_boundary {
                let user_start = i + prefix_len;
                let user_end = find_path_segment_end(input, user_start);
                if user_end > user_start {
                    out.push('~');
                    i = user_end;
                    continue;
                }
            }
        }

        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn find_path_segment_end(input: &str, start: usize) -> usize {
    let mut idx = start;
    for ch in input[start..].chars() {
        if matches!(
            ch,
            '/' | '\\' | ' ' | '\t' | '\n' | '\r' | '"' | '\'' | ')' | ']' | ',' | ';'
        ) {
            break;
        }
        idx += ch.len_utf8();
    }
    idx
}

fn mask_url_credentials(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;

    while cursor < input.len() {
        let lower_rest = input[cursor..].to_ascii_lowercase();
        let next_http = lower_rest.find("http://");
        let next_https = lower_rest.find("https://");
        let rel = match (next_http, next_https) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };

        let Some(rel_idx) = rel else {
            out.push_str(&input[cursor..]);
            break;
        };

        let scheme_start = cursor + rel_idx;
        let scheme_len = if input[scheme_start..]
            .to_ascii_lowercase()
            .starts_with("https://")
        {
            8
        } else {
            7
        };
        let auth_start = scheme_start + scheme_len;
        let auth_end = input[auth_start..]
            .find(['/', '?', '#', ' ', '\t', '\n', '\r', '"', '\'', ')', ']'])
            .map(|offset| auth_start + offset)
            .unwrap_or(input.len());

        out.push_str(&input[cursor..auth_start]);
        let authority = &input[auth_start..auth_end];
        if let Some(at_pos) = authority.rfind('@') {
            out.push_str("***@");
            out.push_str(&authority[at_pos + 1..]);
        } else {
            out.push_str(authority);
        }
        cursor = auth_end;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_home_paths_and_url_credentials() {
        let homes = vec![r"C:\Users\me".to_string(), "/Users/alice".to_string()];
        let raw = r"Failed loading C:\Users\me\models\m.gguf and /Users/alice/.config/ju from https://user:secret@localhost:8080/hook";
        let masked = mask_sensitive_text(raw, &homes);
        assert!(!masked.contains(r"C:\Users\me"));
        assert!(!masked.contains("/Users/alice"));
        assert!(!masked.contains("secret"));
        assert!(masked.contains(r"~\models\m.gguf"));
        assert!(masked.contains("~/.config/ju"));
        assert!(masked.contains("https://***@localhost:8080/hook"));
    }

    #[test]
    fn masks_generic_home_patterns_even_without_env_match() {
        let masked = mask_sensitive_text(
            "err at /home/bob/data.yaml and D:\\Users\\carol\\m.gguf",
            &[],
        );
        assert!(!masked.contains("/home/bob"));
        assert!(!masked.contains("carol"));
        assert!(masked.contains("~/data.yaml"));
        assert!(masked.contains("~\\m.gguf"));
    }

    #[test]
    fn masks_prefix_at_punctuation_boundaries_and_handles_multibyte_safely() {
        let homes = vec![r"D:\custom\me".to_string(), "あ".to_string()];
        let input = r"path=D:\custom\me,next=D:\custom\me2;end=D:\custom\me:line あい";
        let masked = mask_sensitive_text(input, &homes);
        assert!(masked.contains("path=~,"));
        assert!(masked.contains(r"next=D:\custom\me2;"));
        assert!(masked.contains("end=~:line"));
        assert!(masked.contains("あい"));
    }
}
