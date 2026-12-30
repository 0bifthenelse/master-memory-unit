//! The memory as a graph: records, which one names which, and which are alike.
pub mod list;
pub mod picture;
#[cfg(test)]
mod tests;
mod ties;

use crate::context::MIN_SCORE_SHARE;
use crate::search::likeness::WordTies;
use crate::search::{PathMeta, SearchIndex};
use std::collections::{BTreeMap, BTreeSet};
use ties::{find_names, NameTies};

const MAX_HITS: usize = 8;
/// Similar records around one record.
const MAX_NEAREST: usize = 8;

/// What a graph shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope<'a> {
    Store,
    Folder(&'a str),
    Record(&'a str),
    Query {
        words: &'a str,
        folder: Option<&'a str>,
    },
}

/// The number in front of the tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeSize {
    Revision(u32),
    /// A node of the store graph is a folder with this many records.
    Records(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub path: String,
    /// Nodes of one group stand in one box.
    pub group: String,
    pub name: String,
    pub summary: String,
    pub size: NodeSize,
    pub tokens: u64,
    /// A hit of the query, or the record that the graph is about.
    pub is_marked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TieKind {
    /// `from` contains the path or the unique name of `to`.
    Names,
    /// Both share these rare words, among others.
    Alike(Vec<String>),
}

/// A tie between two nodes, by their numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tie {
    pub from: usize,
    pub to: usize,
    pub kind: TieKind,
}

/// A path that records name and that does not exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingRecord {
    pub path: String,
    pub named_by: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graph {
    pub header: String,
    /// Sorted by group and name.
    pub nodes: Vec<Node>,
    pub ties: Vec<Tie>,
    pub missing: Vec<MissingRecord>,
    /// Nodes left out because of the limit.
    pub hidden_count: usize,
    /// Text in place of a graph without nodes.
    pub empty_text: Option<String>,
    /// Meaning of a marked node, for the legend.
    pub mark_text: Option<&'static str>,
}

/// `1 hit`, `2 hits`.
pub(crate) fn count_of(count: usize, noun: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{plural}")
}

/// Numbers in the order in which they matter, each one once.
struct Picks {
    order: Vec<usize>,
    is_picked: Vec<bool>,
    /// The first picks, which get a mark.
    marked_count: usize,
}

impl Picks {
    fn new(record_count: usize) -> Self {
        Picks {
            order: Vec::new(),
            is_picked: vec![false; record_count],
            marked_count: 0,
        }
    }

    fn add(&mut self, number: usize) {
        if !std::mem::replace(&mut self.is_picked[number], true) {
            self.order.push(number);
        }
    }

    fn add_all(&mut self, numbers: &[usize]) {
        numbers.iter().for_each(|number| self.add(*number));
    }

    /// Keeps the first `max_count` and returns how many are left out.
    fn cut(&mut self, max_count: usize) -> usize {
        let hidden = self.order.len().saturating_sub(max_count);
        for number in self.order.drain(self.order.len() - hidden..) {
            self.is_picked[number] = false;
        }
        self.marked_count = self.marked_count.min(self.order.len());
        hidden
    }
}

/// All records in path order. A record's number is its place here.
struct Records<'a> {
    metas: Vec<&'a PathMeta>,
    names: NameTies,
    word_ties: WordTies<'a>,
}

impl<'a> Records<'a> {
    fn new(index: &'a SearchIndex) -> Self {
        let metas: Vec<&PathMeta> = index.records().collect();
        Records {
            names: find_names(&metas),
            word_ties: index.word_ties(),
            metas,
        }
    }

    fn number_of(&self, path: &str) -> Option<usize> {
        self.metas
            .binary_search_by(|meta| meta.path.as_str().cmp(path))
            .ok()
    }

    /// Numbers of the similar records, best first, each with the shared words.
    fn alike(&self, number: usize) -> impl Iterator<Item = (usize, Vec<String>)> + '_ {
        let alike = self.word_ties.alike(&self.metas[number].path);
        alike.into_iter().filter_map(|alike| {
            let words = alike.words.iter().map(|word| word.to_string()).collect();
            Some((self.number_of(&alike.meta.path)?, words))
        })
    }

    fn name_tie_count(&self, number: usize) -> usize {
        self.names.names[number].len() + self.names.named_by[number].len()
    }

    fn pick_query(&self, index: &SearchIndex, words: &str, folder: Option<&str>) -> Picks {
        let mut picks = Picks::new(self.metas.len());
        let hits = index.search_ranked(words, None, folder, MAX_HITS, 0).hits;
        let best = hits.iter().map(|hit| hit.score).fold(0.0, f32::max);
        for hit in hits.iter().filter(|h| h.score >= best * MIN_SCORE_SHARE) {
            picks.add_all(self.number_of(&hit.meta.path).as_slice());
        }
        picks.marked_count = picks.order.len();
        for hit in picks.order.clone() {
            picks.add_all(&self.names.names[hit]);
            picks.add_all(&self.names.named_by[hit]);
            if let Some((nearest, _)) = self.alike(hit).next() {
                picks.add(nearest);
            }
        }
        picks
    }

    fn pick_record(&self, path: &str) -> Picks {
        let mut picks = Picks::new(self.metas.len());
        let Some(own) = self.number_of(path) else {
            return picks;
        };
        picks.add(own);
        picks.marked_count = 1;
        picks.add_all(&self.names.names[own]);
        picks.add_all(&self.names.named_by[own]);
        for (nearest, _) in self.alike(own).take(MAX_NEAREST) {
            picks.add(nearest);
        }
        picks
    }

    /// The second value is the number of records inside the folder.
    fn pick_folder(&self, folder: &str) -> (Picks, usize) {
        let mut picks = Picks::new(self.metas.len());
        let mut inside: Vec<usize> = (0..self.metas.len())
            .filter(|number| self.metas[*number].is_below(Some(folder)))
            .collect();
        inside.sort_by(|a, b| {
            (self.name_tie_count(*b).cmp(&self.name_tie_count(*a)))
                .then_with(|| self.metas[*b].last_write.cmp(&self.metas[*a].last_write))
        });
        picks.add_all(&inside);
        for number in &inside {
            picks.add_all(&self.names.names[*number]);
            picks.add_all(&self.names.named_by[*number]);
        }
        (picks, inside.len())
    }

    /// Ties between the picked records: all name ties, then each record to its nearest picked one.
    /// The record in the middle of the graph is tied to all records that are there because of it.
    fn ties_between(&self, picks: &Picks, center: Option<usize>) -> TieSet {
        let mut ties = TieSet::default();
        for from in picks.order.iter().copied() {
            for to in &self.names.names[from] {
                if picks.is_picked[*to] {
                    ties.add(from, *to, TieKind::Names);
                }
            }
        }
        for from in picks.order.iter().copied() {
            let limit = if Some(from) == center { MAX_NEAREST } else { 1 };
            let nearest = self.alike(from).filter(|(to, _)| picks.is_picked[*to]);
            for (to, words) in nearest.take(limit) {
                let (from, to) = if limit > 1 { (to, from) } else { (from, to) };
                if !ties.has_pair(from, to) {
                    ties.add(from, to, TieKind::Alike(words));
                }
            }
        }
        ties
    }
}

#[derive(Default)]
struct TieSet {
    ties: Vec<Tie>,
    pairs: BTreeSet<(usize, usize)>,
}

impl TieSet {
    fn has_pair(&self, a: usize, b: usize) -> bool {
        self.pairs.contains(&(a.min(b), a.max(b)))
    }

    fn add(&mut self, from: usize, to: usize, kind: TieKind) {
        self.pairs.insert((from.min(to), from.max(to)));
        self.ties.push(Tie { from, to, kind });
    }
}

/// The graph for `scope` with at most `max_records` nodes.
pub fn build_graph(index: &SearchIndex, scope: Scope, max_records: usize) -> Graph {
    let records = Records::new(index);
    let mut picks;
    let mut inside_count = 0;
    match scope {
        Scope::Store => return build_store_graph(&records, max_records),
        Scope::Folder(folder) => (picks, inside_count) = records.pick_folder(folder),
        Scope::Record(path) => picks = records.pick_record(path),
        Scope::Query { words, folder } => picks = records.pick_query(index, words, folder),
    }
    let empty_text = picks.order.is_empty().then(|| match scope {
        Scope::Store => "No records in this store.".to_string(),
        Scope::Folder(folder) => format!("No records in {folder}."),
        Scope::Record(path) => format!("No record at {path}."),
        Scope::Query { words, .. } => format!("No record matches \"{words}\"."),
    });
    let hidden_count = picks.cut(max_records);
    let center = match scope {
        Scope::Record(_) => picks.order.first().copied(),
        _ => None,
    };
    let ties = records.ties_between(&picks, center).ties;

    let (shown, marked) = (picks.order.len(), picks.marked_count);
    let tie_count = count_of(ties.len(), "tie");
    let header = match scope {
        Scope::Query { words, .. } => format!(
            "query \"{words}\": {}, {}, {tie_count}",
            count_of(marked, "hit"),
            count_of(shown - marked, "neighbour"),
        ),
        Scope::Record(path) => {
            let around = count_of(shown - marked, "neighbour");
            format!("{path}: {around}, {tie_count}")
        }
        Scope::Folder(folder) => {
            let inside = inside_count.min(shown);
            let outside = shown - inside;
            let inside = count_of(inside, "record");
            format!("{folder}: {inside}, {outside} outside, {tie_count}")
        }
        Scope::Store => String::new(),
    };
    let nodes = picks.order.iter().map(|number| {
        let meta = records.metas[*number];
        Node {
            path: meta.path.clone(),
            group: meta.namespace.clone(),
            name: meta.path.rsplit('/').next().unwrap_or_default().to_string(),
            summary: meta.summary.clone(),
            size: NodeSize::Revision(meta.revision),
            tokens: meta.token_estimate,
            is_marked: picks.order[..marked].contains(number),
        }
    });
    let mut missing: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for number in &picks.order {
        for path in &records.names.missing[*number] {
            missing.entry(path).or_default().push(*number);
        }
    }
    let mut graph = Graph {
        header: with_hidden(header, hidden_count),
        nodes: Vec::new(),
        ties,
        missing: missing
            .into_iter()
            .map(|(path, named_by)| MissingRecord {
                path: path.to_string(),
                named_by,
            })
            .collect(),
        hidden_count,
        empty_text,
        mark_text: match scope {
            Scope::Query { .. } => Some("hit"),
            Scope::Record(_) => Some("this record"),
            _ => None,
        },
    };
    graph.set_nodes(&picks.order, nodes.collect());
    graph
}

fn with_hidden(mut header: String, hidden_count: usize) -> String {
    if hidden_count > 0 {
        header.push_str(&format!(", {hidden_count} hidden"));
    }
    header
}

impl Graph {
    /// Sorts `nodes` and changes the numbers in the ties, which name the entries of `numbers`, to places
    /// in the sorted list.
    fn set_nodes(&mut self, numbers: &[usize], nodes: Vec<Node>) {
        let mut sorted: Vec<(usize, Node)> = numbers.iter().copied().zip(nodes).collect();
        sorted.sort_by(|(_, a), (_, b)| (&a.group, &a.name).cmp(&(&b.group, &b.name)));
        let places: BTreeMap<usize, usize> = sorted
            .iter()
            .enumerate()
            .map(|(place, (number, _))| (*number, place))
            .collect();
        for tie in &mut self.ties {
            tie.from = places[&tie.from];
            tie.to = places[&tie.to];
        }
        self.ties.sort_by_key(|tie| (tie.to, tie.from));
        for missing in &mut self.missing {
            for number in &mut missing.named_by {
                *number = places[number];
            }
            missing.named_by.sort_unstable();
        }
        self.nodes = sorted.into_iter().map(|(_, node)| node).collect();
    }
}

/// The first two parts of the folder of a record.
fn top_folder(meta: &PathMeta) -> &str {
    let namespace = meta.namespace.as_str();
    let mut slashes = namespace.match_indices('/').map(|(at, _)| at);
    slashes.nth(1).map_or(namespace, |end| &namespace[..end])
}

fn build_store_graph(records: &Records, max_folders: usize) -> Graph {
    let mut members: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (number, meta) in records.metas.iter().enumerate() {
        members.entry(top_folder(meta)).or_default().push(number);
    }
    let folders: Vec<(&str, Vec<usize>)> = members.into_iter().collect();
    let mut folder_of = vec![0; records.metas.len()];
    for (folder, (_, numbers)) in folders.iter().enumerate() {
        numbers
            .iter()
            .for_each(|number| folder_of[*number] = folder);
    }

    let mut ties = TieSet::default();
    for (from, (_, numbers)) in folders.iter().enumerate() {
        let named: BTreeSet<usize> = numbers
            .iter()
            .flat_map(|number| &records.names.names[*number])
            .map(|to| folder_of[*to])
            .filter(|to| *to != from)
            .collect();
        for to in named {
            ties.add(from, to, TieKind::Names);
        }
    }
    for (from, (_, numbers)) in folders.iter().enumerate() {
        // For each other folder: how many nearest records it holds, and words they share.
        let mut votes: BTreeMap<usize, (usize, Vec<String>)> = BTreeMap::new();
        for number in numbers {
            let Some((nearest, words)) = records.alike(*number).next() else {
                continue;
            };
            let vote = votes.entry(folder_of[nearest]).or_insert((0, words));
            vote.0 += 1;
        }
        votes.remove(&from);
        let most = votes
            .into_iter()
            .max_by_key(|(to, (count, _))| (*count, std::cmp::Reverse(*to)));
        if let Some((to, (_, words))) = most.filter(|(to, _)| !ties.has_pair(from, *to)) {
            ties.add(from, to, TieKind::Alike(words));
        }
    }

    let mut order: Vec<usize> = (0..folders.len()).collect();
    let tie_count = |folder: usize| {
        let of_folder = |tie: &&Tie| tie.from == folder || tie.to == folder;
        ties.ties.iter().filter(of_folder).count()
    };
    order.sort_by_key(|folder| std::cmp::Reverse((tie_count(*folder), folders[*folder].1.len())));
    let mut picks = Picks::new(folders.len());
    picks.add_all(&order);
    let hidden_count = picks.cut(max_folders);
    let mut ties = ties.ties;
    ties.retain(|tie| picks.is_picked[tie.from] && picks.is_picked[tie.to]);

    let nodes = picks.order.iter().map(|folder| {
        let (path, numbers) = &folders[*folder];
        let metas = || numbers.iter().map(|number| records.metas[*number]);
        let newest = metas().max_by_key(|meta| &meta.last_write);
        let newest = newest.and_then(|meta| meta.path.rsplit('/').next());
        let label = if path.is_empty() { "/" } else { path };
        Node {
            path: path.to_string(),
            group: label.split('/').next().unwrap_or_default().to_string(),
            name: label.rsplit('/').next().unwrap_or_default().to_string(),
            summary: format!("newest: {}", newest.unwrap_or_default()),
            size: NodeSize::Records(numbers.len()),
            tokens: metas().map(|meta| meta.token_estimate).sum(),
            is_marked: false,
        }
    });
    let header = format!(
        "store: {}, {}, {}",
        count_of(picks.order.len(), "folder"),
        count_of(records.metas.len(), "record"),
        count_of(ties.len(), "tie"),
    );
    let nodes = nodes.collect();
    let mut graph = Graph {
        header: with_hidden(header, hidden_count),
        nodes: Vec::new(),
        ties,
        missing: Vec::new(),
        hidden_count,
        empty_text: folders
            .is_empty()
            .then(|| "No records in this store.".to_string()),
        mark_text: None,
    };
    graph.set_nodes(&picks.order, nodes);
    graph
}
