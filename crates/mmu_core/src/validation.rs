use pulldown_cmark::{Event, LinkType, Parser, Tag};
use sha2::{Digest, Sha256};

pub const RULE_UNSAFE_TECHNICAL_EM_DASH: &str = "UNSAFE_TECHNICAL_EM_DASH";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedText {
    pub text: String,
    pub literal_em_dash_count: usize,
    pub em_dash_entity_count: usize,
    pub protected_token_count: usize,
    pub protected_token_fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedRecordInput {
    pub summary: String,
    pub content: String,
    pub literal_u2014_count: usize,
    pub em_dash_entity_count: usize,
    pub protected_token_count: usize,
    pub changed: bool,
}

pub type NormalizationError = ValidationError;
/// The U+2014 EM DASH character, or a case-insensitive HTML entity encoding
/// of it, was found. ASCII hyphen-minus (U+002D) and en dash (U+2013) are
/// unaffected.
pub const RULE_EM_DASH_BANNED: &str = "EM_DASH_BANNED";

const EXCERPT_RADIUS_CHARS: usize = 24;
const EXCERPT_MAX_CHARS: usize = 80;

/// Case-insensitive HTML entity encodings of U+2014 EM DASH: named, decimal,
/// and hexadecimal numeric character references.
const EM_DASH_ENTITIES: &[&str] = &["&mdash;", "&#8212;", "&#x2014;"];

/// Structured validation failure. Carries enough to pinpoint and fix the
/// violation without ever including the full record content (so logs/errors
/// built from this never leak complete private memory content) -- only a
/// bounded excerpt around the offending character is retained.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "VALIDATION_ERROR: rule={rule_id} field={field} path={path} line={line} column={column} detected={detected:?} excerpt={excerpt:?} correction={correction:?}"
)]
pub struct ValidationError {
    pub rule_id: String,
    pub field: String,
    pub path: String,
    /// 1-indexed line number, counted by `\n` boundaries in the text.
    pub line: usize,
    /// 1-indexed character (not byte) column within the line.
    pub column: usize,
    pub detected: String,
    pub excerpt: String,
    pub correction: String,
}

fn safe_excerpt(chars: &[char], center: usize) -> String {
    let start = center.saturating_sub(EXCERPT_RADIUS_CHARS);
    let end = (center + EXCERPT_RADIUS_CHARS).min(chars.len());
    let excerpt: String = chars[start..end].iter().collect();
    if excerpt.chars().count() > EXCERPT_MAX_CHARS {
        excerpt.chars().take(EXCERPT_MAX_CHARS).collect()
    } else {
        excerpt
    }
}

fn markdown_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    for (event, range) in Parser::new(text).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(_))
            | Event::Start(Tag::HtmlBlock)
            | Event::Code(_)
            | Event::InlineMath(_)
            | Event::DisplayMath(_)
            | Event::Html(_)
            | Event::InlineHtml(_) => ranges.push((range.start, range.end)),
            Event::Start(Tag::Link { link_type, .. })
            | Event::Start(Tag::Image { link_type, .. })
                if matches!(link_type, LinkType::Autolink | LinkType::Email) =>
            {
                ranges.push((range.start, range.end));
            }
            Event::Start(Tag::Link { .. }) | Event::Start(Tag::Image { .. }) => {
                if let Some(marker) = text.get(range.clone()).and_then(|s| s.find("](")) {
                    let start = range.start + marker + 2;
                    let end = range.end.saturating_sub(1);
                    if start < end {
                        ranges.push((start, end));
                    }
                }
            }
            _ => {}
        }
    }
    ranges.sort_unstable();
    let mut merged = Vec::new();
    for (start, end) in ranges {
        if let Some((_, last_end)) = merged.last_mut() {
            if start <= *last_end {
                *last_end = (*last_end).max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

fn protected_at(ranges: &[(usize, usize)], byte: usize, cursor: &mut usize) -> bool {
    while *cursor < ranges.len() && byte >= ranges[*cursor].1 {
        *cursor += 1;
    }
    *cursor < ranges.len() && byte >= ranges[*cursor].0
}

fn entity_at(text: &str, byte: usize) -> Option<&'static str> {
    EM_DASH_ENTITIES.iter().copied().find(|entity| {
        text.get(byte..byte + entity.len())
            .is_some_and(|candidate| candidate.eq_ignore_ascii_case(entity))
    })
}

fn token_ranges(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut start = 0;
    while start < bytes.len() {
        let is_start = bytes[start].is_ascii_alphanumeric()
            || matches!(bytes[start], b'/' | b'\\' | b'_' | b'-');
        if !is_start {
            start += 1;
            continue;
        }
        let mut end = start + 1;
        while end < bytes.len()
            && (bytes[end].is_ascii_alphanumeric()
                || matches!(
                    bytes[end],
                    b'_' | b'-' | b'.' | b'/' | b'\\' | b':' | b'=' | b'(' | b')'
                ))
        {
            end += 1;
        }
        let candidate = &bytes[start..end];
        let technical = candidate.windows(3).any(|w| w == b"://")
            || candidate.first() == Some(&b'/')
            || (candidate.len() > 2 && candidate[1] == b':' && candidate[2] == b'\\')
            || candidate.first() == Some(&b'-')
            || candidate.contains(&b'_')
            || candidate.windows(2).any(|w| w == b"::" || w == b"->")
            || (candidate.contains(&b'=')
                && candidate.first().is_some_and(u8::is_ascii_alphabetic))
            || (candidate.len() >= 12 && candidate.iter().all(u8::is_ascii_hexdigit))
            || (candidate.contains(&b'.')
                && candidate
                    .rsplit(|byte| *byte == b'.')
                    .next()
                    .is_some_and(|ext| !ext.is_empty() && ext.len() <= 16));
        if technical {
            ranges.push((start, end));
        }
        start = end;
    }
    ranges
}

fn protected_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = markdown_ranges(text);
    ranges.extend(token_ranges(text));
    ranges.sort_unstable();
    let mut merged = Vec::new();
    for (start, end) in ranges {
        if let Some((_, last_end)) = merged.last_mut() {
            if start <= *last_end {
                *last_end = (*last_end).max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

fn technical_em_dash(text: &str, range: (usize, usize)) -> Option<(usize, String)> {
    let mut byte = range.0;
    while byte < range.1 {
        if text.as_bytes().get(byte..byte + 3) == Some([0xe2, 0x80, 0x94].as_slice()) {
            return Some((byte, "\u{2014}".to_string()));
        }
        if let Some(entity) = entity_at(text, byte) {
            if byte + entity.len() <= range.1 {
                return Some((byte, text[byte..byte + entity.len()].to_string()));
            }
        }
        byte += text[byte..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

fn fingerprint(text: &str, ranges: &[(usize, usize)]) -> String {
    let mut hasher = Sha256::new();
    for (start, end) in ranges {
        hasher.update(&text.as_bytes()[*start..*end]);
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn validation_error(
    rule_id: &str,
    field: &str,
    path: &str,
    text: &str,
    byte: usize,
    detected: &str,
    correction: &str,
) -> ValidationError {
    let mut line = 1;
    let mut column = 1;
    let mut center = 0;
    for ch in text[..byte].chars() {
        center += 1;
        if ch == '\n' {
            line += 1;
            column = 1;
        } else {
            column += 1;
        }
    }
    let chars: Vec<char> = text.chars().collect();
    ValidationError {
        rule_id: rule_id.to_string(),
        field: field.to_string(),
        path: path.to_string(),
        line,
        column,
        detected: detected.to_string(),
        excerpt: safe_excerpt(&chars, center),
        correction: correction.to_string(),
    }
}

fn normalize_protected_segment(segment: &str) -> (String, usize, usize) {
    let mut output = String::with_capacity(segment.len());
    let mut literal = 0;
    let mut entities = 0;
    let mut byte = 0;
    while byte < segment.len() {
        if let Some(entity) = entity_at(segment, byte) {
            output.push('-');
            entities += 1;
            byte += entity.len();
        } else {
            let ch = segment[byte..].chars().next().expect("character boundary");
            if ch == '\u{2014}' {
                output.push('-');
                literal += 1;
            } else {
                output.push(ch);
            }
            byte += ch.len_utf8();
        }
    }
    (output, literal, entities)
}

#[allow(clippy::result_large_err)]
pub fn normalize_human_readable(
    _field: &str,
    _path: &str,
    text: &str,
) -> Result<NormalizedText, NormalizationError> {
    let ranges = protected_ranges(text);
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut byte = 0;
    let mut literal_em_dash_count = 0;
    let mut em_dash_entity_count = 0;
    while byte < text.len() {
        if protected_at(&ranges, byte, &mut cursor) {
            let (normalized, literal, entities) =
                normalize_protected_segment(&text[ranges[cursor].0..ranges[cursor].1]);
            output.push_str(&normalized);
            literal_em_dash_count += literal;
            em_dash_entity_count += entities;
            byte = ranges[cursor].1;
            continue;
        }
        if let Some(entity) = entity_at(text, byte) {
            output.push('-');
            em_dash_entity_count += 1;
            byte += entity.len();
            continue;
        }
        let ch = text[byte..].chars().next().expect("character boundary");
        if ch == '\u{2014}' {
            output.push('-');
            literal_em_dash_count += 1;
        } else {
            output.push(ch);
        }
        byte += ch.len_utf8();
    }
    Ok(NormalizedText {
        text: output,
        literal_em_dash_count,
        em_dash_entity_count,
        protected_token_count: ranges.len(),
        protected_token_fingerprint: fingerprint(text, &ranges),
    })
}

#[allow(clippy::result_large_err)]
pub fn normalize_record_input(
    path: &str,
    summary: &str,
    content: &str,
) -> Result<NormalizedRecordInput, NormalizationError> {
    let normalized_summary = normalize_human_readable("summary", path, summary)?;
    let normalized_content = normalize_human_readable("content", path, content)?;
    Ok(NormalizedRecordInput {
        summary: normalized_summary.text.clone(),
        content: normalized_content.text.clone(),
        literal_u2014_count: normalized_summary.literal_em_dash_count
            + normalized_content.literal_em_dash_count,
        em_dash_entity_count: normalized_summary.em_dash_entity_count
            + normalized_content.em_dash_entity_count,
        protected_token_count: normalized_summary.protected_token_count
            + normalized_content.protected_token_count,
        changed: normalized_summary.text != summary || normalized_content.text != content,
    })
}
/// Validates that `text` (the record field named `field`, at `path`)
/// contains no banned em dash character or entity. Case is free.
#[allow(clippy::result_large_err)]
pub fn validate_human_readable(field: &str, path: &str, text: &str) -> Result<(), ValidationError> {
    let ranges = protected_ranges(text);
    for range in &ranges {
        if let Some((byte, detected)) = technical_em_dash(text, *range) {
            return Err(validation_error(
                RULE_EM_DASH_BANNED,
                field,
                path,
                text,
                byte,
                &detected,
                "-",
            ));
        }
    }
    let mut cursor = 0;
    let mut byte = 0;
    while byte < text.len() {
        if protected_at(&ranges, byte, &mut cursor) {
            byte = ranges[cursor].1;
            continue;
        }
        if let Some(entity) = entity_at(text, byte) {
            return Err(validation_error(
                RULE_EM_DASH_BANNED,
                field,
                path,
                text,
                byte,
                &text[byte..byte + entity.len()],
                "-",
            ));
        }
        let ch = text[byte..].chars().next().expect("character boundary");
        if ch == '\u{2014}' {
            return Err(validation_error(
                RULE_EM_DASH_BANNED,
                field,
                path,
                text,
                byte,
                "\u{2014}",
                "-",
            ));
        }
        byte += ch.len_utf8();
    }
    Ok(())
}

/// Validates every human-readable field of a record about to be persisted.
/// Called from the single shared disk-write boundary
/// (`MemoryStore::write_record_atomic`), so create/write/append/update/
/// patch/import/promote and any internal storage helper that reaches that
/// boundary is covered uniformly; no write path can bypass it.
#[allow(clippy::result_large_err)]
pub fn validate_record_fields(
    path: &str,
    summary: &str,
    content: &str,
) -> Result<(), ValidationError> {
    validate_human_readable("summary", path, summary)?;
    validate_human_readable("content", path, content)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_uppercase_ascii_and_accented_unicode() {
        assert!(validate_human_readable("content", "p", "HELLO WORLD - CAFE").is_ok());
        assert!(validate_human_readable("content", "p", "RESUME CAFE NAIVE FACADE").is_ok());
        assert!(validate_human_readable("content", "p", "ZURICH STRASSE UBER").is_ok());
        assert!(validate_human_readable("content", "p", "CAFÉ ÜBER ZÜRICH RÉSUMÉ").is_ok());
    }

    #[test]
    fn mixed_case_content_round_trips_unchanged() {
        let text = "Hello World - Café";
        assert!(validate_human_readable("content", "p", text).is_ok());
        let normalized = normalize_record_input("p", text, text).unwrap();
        assert_eq!(normalized.content, text);
        assert_eq!(normalized.summary, text);
        assert!(!normalized.changed);
    }

    #[test]
    fn rejects_literal_em_dash() {
        let err = validate_human_readable("content", "p", "ALPHA \u{2014} BETA").unwrap_err();
        assert_eq!(err.rule_id, RULE_EM_DASH_BANNED);
        assert_eq!(err.detected, "\u{2014}");
        assert_eq!(err.correction, "-");
    }

    #[test]
    fn rejects_em_dash_entities_case_insensitively() {
        for text in [
            "A &mdash; B",
            "A &MDASH; B",
            "A &MdAsH; B",
            "A &#8212; B",
            "A &#x2014; B",
            "A &#X2014; B",
        ] {
            let err = validate_human_readable("content", "p", text).unwrap_err();
            assert_eq!(err.rule_id, RULE_EM_DASH_BANNED, "text={text}");
        }
    }

    #[test]
    fn accepts_ascii_hyphens_and_leaves_en_dash_unbanned() {
        assert!(validate_human_readable("content", "p", "WELL-KNOWN NON-TRIVIAL X-RAY").is_ok());
        // En dash (U+2013) is intentionally not banned by this rule set.
        assert!(validate_human_readable("content", "p", "PAGES 1\u{2013}10").is_ok());
    }

    #[test]
    fn accepts_uppercase_markdown_structure_unchanged() {
        let md = "# HEADING\n\n- ITEM ONE\n- ITEM TWO\n\n> QUOTE TEXT\n\n```\nCODE BLOCK\n```\n\n| A | B |\n|---|---|\n| 1 | 2 |\n\n[LINK LABEL](HTTPS://EXAMPLE.COM \"TITLE\")\n![ALT TEXT](IMG.PNG)\n`INLINE CODE`\n";
        assert!(validate_human_readable("content", "p", md).is_ok());
    }

    #[test]
    fn reports_correct_line_for_multiline_violation() {
        let err = validate_human_readable("content", "p", "LINE ONE\nLINE \u{2014}\n").unwrap_err();
        assert_eq!(err.rule_id, RULE_EM_DASH_BANNED);
        assert_eq!(err.line, 2);
        assert_eq!(err.column, 6);
    }

    #[test]
    fn validate_record_fields_checks_summary_and_content() {
        assert!(validate_record_fields("p", "Summary", "Content").is_ok());
        let err = validate_record_fields("p", "a \u{2014} b", "CONTENT").unwrap_err();
        assert_eq!(err.field, "summary");
        let err = validate_record_fields("p", "SUMMARY", "a \u{2014} b").unwrap_err();
        assert_eq!(err.field, "content");
    }
}
