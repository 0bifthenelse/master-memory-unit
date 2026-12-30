//! What a query asks for, and what the index has for each part of it.
use super::synonyms::{hidden_slots, other_names, read_groups, Group};
use super::terms::{for_each_term, words_of};
use super::typos::nearest_words;
use super::{SearchIndex, MAX_PREFIX_WORDS, MIN_PREFIX_BYTES, PREFIX_WEIGHT};
use super::{PATH_BOOST, SUMMARY_BOOST, TAG_BOOST};
use std::collections::BTreeSet;
use std::ops::Bound;

/// Another name is almost as good as the word itself.
const SYNONYM_WEIGHT: f32 = 0.8;
/// A corrected word is a guess.
const TYPO_WEIGHT: f32 = 0.5;

/// One thing a query asks for. A word alone, or words in a row from quotes.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct QueryPart {
    pub words: Vec<String>,
    pub is_quoted: bool,
}

/// The distinct parts of `query`. A last `"` without a partner is a space.
pub(super) fn parse_query(query: &str) -> Vec<QueryPart> {
    let mut parts = BTreeSet::new();
    let mut pieces = query.split('"').enumerate().peekable();
    while let Some((position, piece)) = pieces.next() {
        let words = words_of(piece);
        if position % 2 == 1 && pieces.peek().is_some() {
            if !words.is_empty() {
                parts.insert(QueryPart {
                    words,
                    is_quoted: true,
                });
            }
            continue;
        }
        parts.extend(words.into_iter().map(|word| QueryPart {
            words: vec![word],
            is_quoted: false,
        }));
    }
    parts.into_iter().collect()
}

/// How often `words` occur in `text` in a row. Line breaks and punctuation between them do not matter.
pub(super) fn count_runs(text: &str, words: &[String]) -> u32 {
    let mut runs = 0;
    // For each run that has started, the number of its words so far.
    let mut started: Vec<usize> = Vec::new();
    for_each_term(text, |term, _| {
        started.push(0);
        started.retain_mut(|length| {
            if words[*length] != term {
                return false;
            }
            *length += 1;
            let is_complete = *length == words.len();
            runs += u32::from(is_complete);
            !is_complete
        });
    });
    runs
}

/// What the index has for a part.
#[derive(Default)]
pub(super) struct Found {
    /// Each record once, with its weight.
    pub records: Vec<(u32, f32)>,
    /// The words of the index that match, for `matching_lines`.
    pub words: Vec<String>,
    /// One `typed -> found` for each word that replaces a typing error.
    pub corrected: Vec<String>,
}

/// Looks up the parts of one query.
pub(super) struct Finder<'a> {
    index: &'a SearchIndex,
    query: &'a str,
    groups: Vec<Group>,
    /// Records of the synonym folder. They are no hits outside that folder.
    hidden: Vec<u32>,
}

impl<'a> Finder<'a> {
    pub fn new(index: &'a SearchIndex, query: &'a str, namespace_filter: Option<&str>) -> Self {
        Finder {
            index,
            query,
            groups: read_groups(index),
            hidden: hidden_slots(index, namespace_filter),
        }
    }

    pub fn find(&self, part: &QueryPart) -> Found {
        if part.is_quoted {
            return Found {
                records: self.weigh_phrase(&part.words, 1.0),
                words: part.words.clone(),
                corrected: Vec::new(),
            };
        }
        self.find_word(&part.words[0])
    }

    /// The word itself, else longer words that start with it, together with its other names. When all
    /// of them give nothing, the words nearest to it.
    fn find_word(&self, word: &str) -> Found {
        let mut found = Found {
            records: self.weigh_words(&[word], 1.0),
            words: vec![word.to_string()],
            corrected: Vec::new(),
        };
        if found.records.is_empty() && word.len() >= MIN_PREFIX_BYTES {
            let from_word = (Bound::Included(word), Bound::Unbounded);
            let longer_words: Vec<&str> = self
                .index
                .terms
                .range::<str, _>(from_word)
                .map(|(term, _)| term.as_ref())
                .take_while(|term| term.starts_with(word))
                .take(MAX_PREFIX_WORDS)
                .collect();
            found.records = self.weigh_words(&longer_words, PREFIX_WEIGHT);
            found
                .words
                .extend(longer_words.into_iter().map(str::to_string));
        }
        for name in other_names(&self.groups, word, self.query) {
            let records = self.weigh_phrase(name, SYNONYM_WEIGHT);
            if !records.is_empty() {
                found.records.extend(records);
                found.words.extend_from_slice(name);
            }
        }
        merge(&mut found.records, f32::max);
        if found.records.is_empty() {
            let mut nearest = nearest_words(&self.index.terms, word);
            nearest.retain(|term| !self.weigh_words(&[term], 1.0).is_empty());
            found.records = self.weigh_words(&nearest, TYPO_WEIGHT);
            found.corrected = nearest
                .iter()
                .map(|term| format!("{word} -> {term}"))
                .collect();
            found.words = nearest.into_iter().map(str::to_string).collect();
        }
        found
    }

    /// Records with at least one of `words`. The weights of several words add up.
    fn weigh_words(&self, words: &[&str], factor: f32) -> Vec<(u32, f32)> {
        let mut records: Vec<(u32, f32)> = words
            .iter()
            .filter_map(|word| self.index.terms.get(*word))
            .flatten()
            .filter(|posting| !self.hidden.contains(&posting.record))
            .map(|posting| (posting.record, posting.weight as f32 * factor))
            .collect();
        if words.len() > 1 {
            merge(&mut records, |a, b| a + b);
        }
        records
    }

    /// Records with all of `words` in a row, in the text, the path, the summary or one tag.
    fn weigh_phrase(&self, words: &[String], factor: f32) -> Vec<(u32, f32)> {
        if let [word] = words {
            return self.weigh_words(&[word], factor);
        }
        let mut rarest: Option<&Vec<super::Posting>> = None;
        for word in words {
            let Some(postings) = self.index.terms.get(word.as_str()) else {
                return Vec::new();
            };
            if rarest.is_none_or(|known| postings.len() < known.len()) {
                rarest = Some(postings);
            }
        }
        let candidates = rarest.into_iter().flatten().map(|posting| posting.record);
        candidates
            .filter(|record| !self.hidden.contains(record))
            .filter_map(|record| {
                let meta = self.index.records[record as usize].as_ref()?;
                let tag_runs: u32 = meta.tags.iter().map(|tag| count_runs(tag, words)).sum();
                let weight = count_runs(&meta.content, words)
                    + count_runs(&meta.path, words) * PATH_BOOST
                    + count_runs(&meta.summary, words) * SUMMARY_BOOST
                    + tag_runs * TAG_BOOST;
                (weight > 0).then_some((record, weight as f32 * factor))
            })
            .collect()
    }
}

/// Leaves each record once. `join` makes one weight of two.
fn merge(records: &mut Vec<(u32, f32)>, join: impl Fn(f32, f32) -> f32) {
    records.sort_unstable_by_key(|(record, _)| *record);
    records.dedup_by(|next, kept| {
        let is_same = next.0 == kept.0;
        if is_same {
            kept.1 = join(kept.1, next.1);
        }
        is_same
    });
}
