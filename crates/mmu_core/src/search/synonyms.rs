//! Other names for one thing, from the records below `knowledge/synonym`: `k8s = kubernetes = kube`.
use super::query::count_runs;
use super::terms::words_of;
use super::{PathMeta, SearchIndex};
use std::ops::Bound;

pub const SYNONYM_FOLDER: &str = "knowledge/synonym";

/// Names for the same thing, each as its words.
pub(super) type Group = Vec<Vec<String>>;

fn synonym_records(index: &SearchIndex) -> impl Iterator<Item = (u32, &PathMeta)> {
    let start = (Bound::Excluded(SYNONYM_FOLDER), Bound::Unbounded);
    index
        .ids
        .range::<str, _>(start)
        .take_while(|(path, _)| path.starts_with(SYNONYM_FOLDER))
        .filter_map(|(_, record)| Some((*record, index.records[*record as usize].as_ref()?)))
        .filter(|(_, meta)| meta.is_below(Some(SYNONYM_FOLDER)))
}

/// One group for each line with at least two names.
pub(super) fn read_groups(index: &SearchIndex) -> Vec<Group> {
    synonym_records(index)
        .flat_map(|(_, meta)| meta.content.lines())
        .map(|line| {
            let names = line.split('=').map(words_of);
            names.filter(|words| !words.is_empty()).collect()
        })
        .filter(|group: &Group| group.len() > 1)
        .collect()
}

/// Slots of the synonym records. Empty when `namespace_filter` asks for them.
pub(super) fn hidden_slots(index: &SearchIndex, namespace_filter: Option<&str>) -> Vec<u32> {
    let is_wanted = namespace_filter
        .and_then(|namespace| namespace.strip_prefix(SYNONYM_FOLDER))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    if is_wanted {
        return Vec::new();
    }
    synonym_records(index).map(|(record, _)| record).collect()
}

/// The other names of each group that has a name with `word`, when `query` contains that whole name.
pub(super) fn other_names<'a>(
    groups: &'a [Group],
    word: &'a str,
    query: &'a str,
) -> impl Iterator<Item = &'a Vec<String>> {
    groups.iter().flat_map(move |group| {
        let named = group
            .iter()
            .position(|name| name.iter().any(|own| own == word) && count_runs(query, name) > 0);
        let others = group.iter().enumerate();
        others
            .filter(move |(position, _)| named.is_some_and(|named| named != *position))
            .map(|(_, name)| name)
    })
}
