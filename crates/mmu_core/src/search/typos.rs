//! The words of the index that a mistyped word most likely means.
use super::Posting;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::ops::Bound;

/// Shorter words have too many neighbours.
const MIN_CHARS: usize = 5;
/// From this length on, two errors are permitted.
const LONG_WORD_CHARS: usize = 9;
const MAX_WORDS: usize = 5;

/// At most 5 words with the smallest distance to `word`, the most frequent first. Nothing for a word
/// with a digit: another port or version is no typing error. The first character must be right.
pub(super) fn nearest_words<'a>(
    terms: &'a BTreeMap<Box<str>, Vec<Posting>>,
    word: &str,
) -> Vec<&'a str> {
    let typed: Vec<char> = word.chars().collect();
    if typed.len() < MIN_CHARS || has_digit(word) {
        return Vec::new();
    }
    let mut limit = if typed.len() < LONG_WORD_CHARS { 1 } else { 2 };
    let first = &word[..typed[0].len_utf8()];
    let mut nearest: Vec<(&str, usize)> = Vec::new();
    let mut known: Vec<char> = Vec::new();
    for (term, postings) in terms
        .range::<str, _>((Bound::Included(first), Bound::Unbounded))
        .take_while(|(term, _)| term.starts_with(first))
    {
        known.clear();
        known.extend(term.chars());
        if known.len().abs_diff(typed.len()) > limit || has_digit(term) {
            continue;
        }
        let Some(distance) = distance_within(&typed, &known, limit) else {
            continue;
        };
        if distance < limit {
            limit = distance;
            nearest.clear();
        }
        nearest.push((term, postings.len()));
    }
    // Stable, so words with the same count stay in alphabetical order.
    nearest.sort_by_key(|(_, count)| Reverse(*count));
    nearest.truncate(MAX_WORDS);
    nearest.into_iter().map(|(term, _)| term).collect()
}

fn has_digit(word: &str) -> bool {
    word.chars().any(char::is_numeric)
}

/// Optimal string alignment: insert, delete, replace, and swap of two neighbours cost 1 each. `None`
/// above `limit`.
fn distance_within(a: &[char], b: &[char], limit: usize) -> Option<usize> {
    let mut before_last: Vec<usize> = Vec::new();
    let mut last: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let replaced = last[j - 1] + usize::from(a[i - 1] != b[j - 1]);
            let mut best = replaced.min(last[j] + 1).min(row[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(before_last[j - 2] + 1);
            }
            row.push(best);
        }
        // A swap can still come from the row before this one, at one more than its value.
        if row.iter().chain(&last).all(|distance| *distance > limit) {
            return None;
        }
        before_last = std::mem::replace(&mut last, row);
    }
    Some(last[b.len()]).filter(|distance| *distance <= limit)
}
