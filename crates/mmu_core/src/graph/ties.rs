//! Finds the records that a text names, by path or by a name that only one record has.
use crate::paths::{canonical_case, is_valid_file_name};
use crate::search::PathMeta;
use std::collections::{HashMap, HashSet};

/// For each record: the records it names, those that name it, and named paths that do not exist.
pub(super) struct NameTies {
    pub(super) names: Vec<Vec<usize>>,
    pub(super) named_by: Vec<Vec<usize>>,
    pub(super) missing: Vec<Vec<String>>,
}

/// `metas` is sorted by path. The numbers are places in it.
pub(super) fn find_names(metas: &[&PathMeta]) -> NameTies {
    let mut by_path: HashMap<&str, usize> = HashMap::new();
    // `None` for a name that several records have.
    let mut by_name: HashMap<&str, Option<usize>> = HashMap::new();
    let mut folders: HashSet<&str> = HashSet::new();
    for (number, meta) in metas.iter().enumerate() {
        by_path.insert(&meta.path, number);
        let name = meta.path.rsplit('/').next().unwrap_or_default();
        by_name
            .entry(name)
            .and_modify(|only| *only = None)
            .or_insert(Some(number));
        folders.insert(&meta.namespace);
    }

    let mut ties = NameTies {
        names: vec![Vec::new(); metas.len()],
        named_by: vec![Vec::new(); metas.len()],
        missing: vec![Vec::new(); metas.len()],
    };
    for (from, meta) in metas.iter().enumerate() {
        for token in path_tokens(&meta.summary).chain(path_tokens(&meta.content)) {
            let named = if let Some((_, name)) = token.rsplit_once('/') {
                let path = canonical_case(token, true);
                let named = by_path.get(path.as_str()).copied();
                let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
                if named.is_none() && is_capital_name(name) && folders.contains(folder) {
                    ties.missing[from].push(path);
                }
                named
            } else {
                by_name.get(token).copied().flatten()
            };
            if let Some(to) = named.filter(|to| *to != from) {
                ties.names[from].push(to);
            }
        }
        ties.names[from].sort_unstable();
        ties.names[from].dedup();
        ties.missing[from].sort_unstable();
        ties.missing[from].dedup();
        for to in ties.names[from].clone() {
            ties.named_by[to].push(from);
        }
    }
    ties
}

fn is_capital_name(name: &str) -> bool {
    is_valid_file_name(name) && name.bytes().any(|byte| byte.is_ascii_uppercase())
}

/// Parts of `text` that can name a record: a path, or a name in capitals with `_`.
fn path_tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '/' | '-')))
        .map(|token| token.trim_matches(['/', '-']))
        .filter(|token| token.contains('/') || (token.contains('_') && is_capital_name(token)))
}
