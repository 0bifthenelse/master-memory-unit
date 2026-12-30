//! Words of a text as the search compares them: lower case, no accents, singular.

/// Calls `visit` with each word of `text` and the byte where the word starts.
pub fn for_each_term(text: &str, mut visit: impl FnMut(&str, usize)) {
    let mut term = String::new();
    let mut start = 0;
    for (at, ch) in text.char_indices() {
        if ch.is_alphanumeric() {
            if term.is_empty() {
                start = at;
            }
            push_folded(&mut term, ch);
        } else if !term.is_empty() && !is_accent_mark(ch) {
            make_singular(&mut term);
            visit(&term, start);
            term.clear();
        }
    }
    if !term.is_empty() {
        make_singular(&mut term);
        visit(&term, start);
    }
}

/// The words of `text` in their order.
pub(super) fn words_of(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    for_each_term(text, |word, _| words.push(word.to_string()));
    words
}

/// The distinct words of `text`, sorted.
pub fn unique_terms(text: &str) -> Vec<String> {
    let mut terms = words_of(text);
    terms.sort_unstable();
    terms.dedup();
    terms
}

/// True for a mark that a letter written in two characters carries, such as `e` and an acute accent.
fn is_accent_mark(ch: char) -> bool {
    matches!(ch, '\u{300}'..='\u{36f}')
}

/// Adds `ch` in lower case and without its accent.
fn push_folded(term: &mut String, ch: char) {
    if ch.is_ascii() {
        term.push(ch.to_ascii_lowercase());
        return;
    }
    for lower in ch.to_lowercase() {
        match lower {
            'à'..='å' => term.push('a'),
            'ç' => term.push('c'),
            'è'..='ë' => term.push('e'),
            'ì'..='ï' => term.push('i'),
            'ñ' => term.push('n'),
            'ò'..='ö' => term.push('o'),
            'ù'..='ü' => term.push('u'),
            'ý' | 'ÿ' => term.push('y'),
            'œ' => term.push_str("oe"),
            'æ' => term.push_str("ae"),
            mark if is_accent_mark(mark) => {}
            other => term.push(other),
        }
    }
}

/// Removes the plural ending of a word of more than 3 ASCII letters.
fn make_singular(term: &mut String) {
    if term.len() <= 3 || !term.bytes().all(|byte| byte.is_ascii_alphabetic()) {
        return;
    }
    if term.len() > 4 && term.ends_with("ies") {
        term.truncate(term.len() - 3);
        term.push('y');
    } else if term.ends_with('s') && !["ss", "us", "is"].iter().any(|end| term.ends_with(end)) {
        term.pop();
    }
}
