//! The lines of a record that match a query best, for search snippets and context packs.
use super::terms::for_each_term;
use super::QueryTerm;

struct MatchingLine<'a> {
    number: usize,
    text: &'a str,
    weight: f32,
    first_match: usize,
}

/// The best lines of `content` for `terms`, in their original order. Never more than `max_bytes`.
/// Without a match, the first line.
pub fn matching_lines(content: &str, terms: &[QueryTerm], max_bytes: usize) -> String {
    let mut lines: Vec<MatchingLine> = content
        .lines()
        .enumerate()
        .filter_map(|(number, text)| weigh_line(number, text, terms))
        .collect();
    if lines.is_empty() {
        let first = content.lines().next().unwrap_or_default();
        return first[..char_boundary_before(first, max_bytes)].to_string();
    }
    lines.sort_unstable_by(|a, b| {
        b.weight
            .total_cmp(&a.weight)
            .then_with(|| a.number.cmp(&b.number))
    });

    let mut used = 0;
    let mut chosen: Vec<(usize, &str)> = Vec::new();
    for line in &lines {
        let text = cut_around(line.text, line.first_match, max_bytes);
        if used + text.len() <= max_bytes {
            used += text.len() + 1;
            chosen.push((line.number, text));
        }
    }
    chosen.sort_unstable_by_key(|(number, _)| *number);
    let texts: Vec<&str> = chosen.into_iter().map(|(_, text)| text).collect();
    texts.join("\n")
}

/// `None` when no query word is in the line. A repeated word counts once.
fn weigh_line<'a>(number: usize, text: &'a str, terms: &[QueryTerm]) -> Option<MatchingLine<'a>> {
    let mut is_found = vec![false; terms.len()];
    let mut weight = 0.0;
    let mut first_match = None;
    for_each_term(text, |word, start| {
        for (term, is_found) in terms.iter().zip(&mut is_found) {
            if !*is_found && term.matches(word) {
                *is_found = true;
                weight += term.weight;
                first_match.get_or_insert(start);
            }
        }
    });
    Some(MatchingLine {
        number,
        text,
        weight,
        first_match: first_match?,
    })
}

/// At most `max_bytes` of `line`, with a quarter of them before `first_match` where the line allows it.
fn cut_around(line: &str, first_match: usize, max_bytes: usize) -> &str {
    if line.len() <= max_bytes {
        return line;
    }
    let start = first_match
        .saturating_sub(max_bytes / 4)
        .min(line.len() - max_bytes);
    let start = char_boundary_before(line, start);
    &line[start..char_boundary_before(line, start + max_bytes)]
}

/// The last position up to `at` where `text` can be cut.
fn char_boundary_before(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}
