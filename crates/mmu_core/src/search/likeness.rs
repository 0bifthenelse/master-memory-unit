//! Which records share rare words, and how much of their text that is.
use super::{PathMeta, SearchIndex};
use std::collections::HashMap;

/// A word that more records share says little about any of them.
const MAX_RECORDS_PER_WORD: usize = 24;
/// Smaller shares were chance hits in a store of 585 records.
const MIN_SHARE: f32 = 0.08;
const SHOWN_WORDS: usize = 3;

/// A record that is similar to another one.
#[derive(Debug, Clone, PartialEq)]
pub struct Alike<'a> {
    pub meta: &'a PathMeta,
    /// From 0 to 1: the weight of the shared rare words against all words of both records.
    pub share: f32,
    /// The rarest shared words, at most 3.
    pub words: Vec<&'a str>,
}

/// Compares records of one index.
pub struct WordTies<'a> {
    index: &'a SearchIndex,
    /// For each record slot, the length of its vector of word weights.
    lengths: Vec<f32>,
}

impl SearchIndex {
    /// Weight of a word that `found_count` records have. A rare word weighs more.
    pub(super) fn word_weight(&self, found_count: usize) -> f32 {
        let (all, found) = (self.len() as f32, found_count as f32);
        (1.0 + (all - found + 0.5) / (found + 0.5)).ln()
    }

    pub fn word_ties(&self) -> WordTies<'_> {
        let mut lengths = vec![0f32; self.records.len()];
        for postings in self.terms.values() {
            let square = self.word_weight(postings.len()).powi(2);
            for posting in postings {
                lengths[posting.record as usize] += square;
            }
        }
        lengths
            .iter_mut()
            .for_each(|length| *length = length.sqrt());
        WordTies {
            index: self,
            lengths,
        }
    }
}

impl<'a> WordTies<'a> {
    /// The records similar to the one at `path`, best first.
    pub fn alike(&self, path: &str) -> Vec<Alike<'a>> {
        let index = self.index;
        let (Some(own), Some(meta)) = (index.ids.get(path), index.exact_path(path)) else {
            return Vec::new();
        };
        // The rare words of this record, each with the number of records that have it.
        let mut words: Vec<(usize, &'a str)> = Vec::new();
        meta.for_each_weighted_term(&mut |term, _| {
            if let Some((word, postings)) = index.terms.get_key_value(term) {
                if (2..=MAX_RECORDS_PER_WORD).contains(&postings.len()) {
                    words.push((postings.len(), word));
                }
            }
        });
        words.sort_unstable();
        words.dedup();

        let mut found: HashMap<u32, (f32, Vec<&'a str>)> = HashMap::new();
        for (count, word) in words {
            let square = index.word_weight(count).powi(2);
            for posting in &index.terms[word] {
                if posting.record == *own {
                    continue;
                }
                let (sum, shown) = found.entry(posting.record).or_default();
                *sum += square;
                if shown.len() < SHOWN_WORDS {
                    shown.push(word);
                }
            }
        }
        let own_length = self.lengths[*own as usize];
        let mut alike: Vec<Alike> = found
            .into_iter()
            .filter_map(|(record, (sum, words))| {
                let share = sum / (own_length * self.lengths[record as usize]);
                let meta = index.records[record as usize].as_ref()?;
                (share >= MIN_SHARE).then_some(Alike { meta, share, words })
            })
            .collect();
        alike.sort_unstable_by(|a, b| {
            b.share
                .total_cmp(&a.share)
                .then_with(|| a.meta.path.cmp(&b.meta.path))
        });
        alike
    }
}
