//! A graph as a drawing: one box with a row for each record, and rails on the right that tie the rows.
use super::{Graph, Node, NodeSize, Tie, TieKind};
use unicode_width::UnicodeWidthChar;

pub const MIN_WIDTH: usize = 28;
const MAX_RAILS: usize = 8;
/// Two characters of wire and the rail.
const RAIL_WIDTH: usize = 3;
/// A shorter summary says nothing.
const MIN_SUMMARY_WIDTH: usize = 24;
/// Borders, mark, revision, tokens and the spaces between them.
const FIXED_WIDTH: usize = 15;

/// The characters of a drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Glyphs {
    /// Left and right corner for the first group, the next groups, and the bottom.
    top: [char; 2],
    middle: [char; 2],
    bottom: [char; 2],
    wire: char,
    pub rail: char,
    pub names: char,
    pub alike: char,
    pub owner: char,
    mark: char,
    cut: char,
}

impl Glyphs {
    pub const ASCII: Glyphs = Glyphs {
        top: ['+', '+'],
        middle: ['+', '+'],
        bottom: ['+', '+'],
        wire: '-',
        rail: '|',
        names: 'o',
        alike: '*',
        owner: '<',
        mark: '>',
        cut: '~',
    };
    pub const LINES: Glyphs = Glyphs {
        top: ['┌', '┐'],
        middle: ['├', '┤'],
        bottom: ['└', '┘'],
        wire: '─',
        rail: '│',
        names: '○',
        alike: '●',
        owner: '◂',
        mark: '›',
        cut: '…',
    };
}

/// One line of the box and its rails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PictureLine {
    pub text: String,
    /// The node of a row. `None` for borders.
    pub node: Option<usize>,
    /// For each rail column, the rail that passes or ends there, as a place in `Picture::rails`.
    pub rails: Vec<Option<usize>>,
}

/// The ties of one record that others name or are similar to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rail {
    pub owner: usize,
    /// Tied nodes. The second value is true for a similar record, false for one that names the owner.
    pub members: Vec<(usize, bool)>,
}

impl Rail {
    pub fn touches(&self, node: usize) -> bool {
        self.owner == node || self.members.iter().any(|(member, _)| *member == node)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub header: String,
    pub lines: Vec<PictureLine>,
    pub legend: Vec<String>,
    pub rails: Vec<Rail>,
    /// Width of the box. Rail columns of 3 characters follow it.
    pub box_width: usize,
}

impl Picture {
    pub fn to_text(&self) -> String {
        let lines = self.lines.iter().map(|line| line.text.as_str());
        let all: Vec<&str> = std::iter::once(self.header.as_str())
            .chain(lines)
            .chain(self.legend.iter().map(String::as_str))
            .collect();
        all.join("\n")
    }
}

/// Cuts `text` to `width` columns, with `cut` as the last character when something is missing.
fn clip(text: &str, width: usize, cut: char) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut used, mut fits) = (0, 0);
    for ch in text.chars() {
        let ch = if ch.is_control() { ' ' } else { ch };
        used += ch.width().unwrap_or(0);
        if used < width {
            fits = out.len() + ch.len_utf8();
        }
        if used > width {
            out.truncate(fits);
            if width > 0 {
                out.push(cut);
            }
            return out;
        }
        out.push(ch);
    }
    out
}

/// `text` in exactly `width` columns.
fn fill(text: &str, width: usize, cut: char) -> String {
    let mut out = clip(text, width, cut);
    let used: usize = out.chars().filter_map(UnicodeWidthChar::width).sum();
    out.extend(std::iter::repeat_n(' ', width.saturating_sub(used)));
    out
}

/// At most 4 characters: `476`, `12k`, `3M`.
fn short_count(count: u64) -> String {
    match count {
        0..=9_999 => count.to_string(),
        10_000..=999_999 => format!("{}k", count / 1_000),
        _ => format!("{}M", count / 1_000_000),
    }
}

fn size_text(size: NodeSize) -> String {
    match size {
        NodeSize::Revision(revision @ 0..=999) => format!("r{revision}"),
        NodeSize::Revision(revision) => format!("r{}k", revision / 1000),
        NodeSize::Records(count) => short_count(count as u64),
    }
}

/// Draws `graph` in at most `width` columns. The error says why there is no drawing.
pub fn draw_graph(graph: &Graph, width: usize, glyphs: Glyphs) -> Result<Picture, String> {
    if width < MIN_WIDTH {
        return Err(format!("graph needs {MIN_WIDTH} columns, this has {width}"));
    }
    if let Some(text) = &graph.empty_text {
        return Err(text.clone());
    }
    let name_width = match width {
        96.. => 28,
        40.. => 22,
        _ => 12,
    };
    let max_columns = (width - name_width - FIXED_WIDTH) / RAIL_WIDTH;
    let rows = lay_out_rows(&graph.nodes);
    let rails = place_rails(&graph.ties, &rows, max_columns);
    let column_count = rails.iter().map(|rail| rail.column + 1).max().unwrap_or(0);

    let free = width - RAIL_WIDTH * column_count - name_width - FIXED_WIDTH;
    let summary_width = Some(free.saturating_sub(2)).filter(|w| *w >= MIN_SUMMARY_WIDTH);
    let shape = BoxShape {
        width: name_width + FIXED_WIDTH + summary_width.map_or(0, |w| w + 2),
        name_width,
        summary_width,
        glyphs,
    };
    let lines = rows
        .iter()
        .enumerate()
        .map(|(at, row)| {
            let mut text = shape.row_text(graph, row);
            let node = match row {
                Row::Node(node) => Some(*node),
                _ => None,
            };
            let cells = draw_rails(&mut text, at, node, &rails, column_count, glyphs);
            PictureLine {
                text,
                node,
                rails: cells,
            }
        })
        .collect();

    let drawn: usize = rails.iter().map(|rail| rail.rail.members.len()).sum();
    let mut header = graph.header.clone();
    if drawn < graph.ties.len() {
        let left_out = super::count_of(graph.ties.len() - drawn, "tie");
        header.push_str(&format!(", {left_out} not drawn"));
    }
    Ok(Picture {
        header: clip(&header, width, glyphs.cut),
        lines,
        legend: legend_lines(graph, drawn > 0, width, glyphs),
        rails: rails.into_iter().map(|placed| placed.rail).collect(),
        box_width: shape.width,
    })
}

enum Row {
    /// Border above the node with this number, which names the group. True for the first one.
    Group(usize, bool),
    Node(usize),
    Bottom,
}

fn lay_out_rows(nodes: &[Node]) -> Vec<Row> {
    let mut rows = Vec::with_capacity(nodes.len() * 2 + 1);
    for (at, node) in nodes.iter().enumerate() {
        if at == 0 || nodes[at - 1].group != node.group {
            rows.push(Row::Group(at, at == 0));
        }
        rows.push(Row::Node(at));
    }
    rows.push(Row::Bottom);
    rows
}

struct BoxShape {
    width: usize,
    name_width: usize,
    summary_width: Option<usize>,
    glyphs: Glyphs,
}

impl BoxShape {
    fn border(&self, corners: [char; 2], title: &str) -> String {
        let glyphs = self.glyphs;
        let mut text = String::from(corners[0]);
        if !title.is_empty() {
            let title = clip(title, self.width - 5, glyphs.cut);
            text.push_str(&format!("{} {title} ", glyphs.wire));
        }
        let used: usize = text.chars().filter_map(UnicodeWidthChar::width).sum();
        text.extend(std::iter::repeat_n(glyphs.wire, self.width - 1 - used));
        text.push(corners[1]);
        text
    }

    fn row_text(&self, graph: &Graph, row: &Row) -> String {
        let glyphs = self.glyphs;
        let node = match row {
            Row::Group(node, true) => {
                return self.border(glyphs.top, &graph.nodes[*node].group);
            }
            Row::Group(node, false) => {
                return self.border(glyphs.middle, &graph.nodes[*node].group);
            }
            Row::Bottom => return self.border(glyphs.bottom, ""),
            Row::Node(node) => &graph.nodes[*node],
        };
        let summary = self.summary_width.map_or(String::new(), |width| {
            format!("  {}", fill(&node.summary, width, glyphs.cut))
        });
        format!(
            "{rail}{mark} {name} {size:>4} {tokens:>4}{summary} {rail}",
            rail = glyphs.rail,
            mark = if node.is_marked { glyphs.mark } else { ' ' },
            name = fill(&node.name, self.name_width, glyphs.cut),
            size = size_text(node.size),
            tokens = short_count(node.tokens),
        )
    }
}

struct PlacedRail {
    rail: Rail,
    /// First and last row.
    top: usize,
    bottom: usize,
    column: usize,
}

/// Gives the rails with the most ties a column. A rail that finds none is left out.
fn place_rails(ties: &[Tie], rows: &[Row], max_columns: usize) -> Vec<PlacedRail> {
    let row_of = |node: usize| {
        let is_row = |row: &Row| matches!(row, Row::Node(other) if *other == node);
        rows.iter().position(is_row).unwrap_or(0)
    };
    // The ties are sorted by `to`.
    let mut rails: Vec<Rail> = ties
        .chunk_by(|a, b| a.to == b.to)
        .map(|ties| Rail {
            owner: ties[0].to,
            members: ties
                .iter()
                .map(|tie| (tie.from, matches!(tie.kind, TieKind::Alike(_))))
                .collect(),
        })
        .collect();
    rails.sort_by_key(|rail| std::cmp::Reverse(rail.members.len()));
    rails.truncate(MAX_RAILS);

    let mut waiting: Vec<PlacedRail> = rails
        .into_iter()
        .map(|rail| {
            let ends = rail.members.iter().map(|(member, _)| row_of(*member));
            let ends = ends.chain([row_of(rail.owner)]);
            let (top, bottom) = ends.fold((usize::MAX, 0), |(top, bottom), row| {
                (top.min(row), bottom.max(row))
            });
            PlacedRail {
                rail,
                top,
                bottom,
                column: 0,
            }
        })
        .collect();
    waiting.sort_by_key(|rail| (rail.bottom - rail.top, rail.top));
    let mut placed: Vec<PlacedRail> = Vec::new();
    for mut rail in waiting {
        // One row between two rails in a column, or they look like one.
        let is_free = |column: usize| {
            let mut others = placed.iter().filter(|other| other.column == column);
            others.all(|other| rail.top > other.bottom + 1 || rail.bottom + 1 < other.top)
        };
        if let Some(column) = (0..max_columns).find(|column| is_free(*column)) {
            rail.column = column;
            placed.push(rail);
        }
    }
    placed
}

/// Adds the rail columns to the row at place `at`, and returns the rail in each column.
fn draw_rails(
    text: &mut String,
    at: usize,
    node: Option<usize>,
    rails: &[PlacedRail],
    column_count: usize,
    glyphs: Glyphs,
) -> Vec<Option<usize>> {
    let mut cells = vec![None; column_count];
    for (number, rail) in rails.iter().enumerate() {
        if (rail.top..=rail.bottom).contains(&at) {
            cells[rail.column] = Some(number);
        }
    }
    let own_symbol = |number: usize| -> Option<char> {
        let rail = &rails[number].rail;
        if node == Some(rail.owner) {
            return Some(glyphs.owner);
        }
        let member = rail
            .members
            .iter()
            .find(|(member, _)| node == Some(*member));
        member.map(|(_, is_alike)| {
            if *is_alike {
                glyphs.alike
            } else {
                glyphs.names
            }
        })
    };
    // The wire of the row ends at its last own rail.
    let wire_end = cells
        .iter()
        .rposition(|cell| cell.is_some_and(|number| own_symbol(number).is_some()));
    for (column, cell) in cells.iter().enumerate() {
        let is_wire = wire_end.is_some_and(|end| column <= end);
        let blank = if is_wire { glyphs.wire } else { ' ' };
        text.extend([blank, blank]);
        text.push(match cell {
            Some(number) => own_symbol(*number).unwrap_or(glyphs.rail),
            None => blank,
        });
    }
    text.truncate(text.trim_end().len());
    cells
}

/// Meaning of the characters, in as many lines as `width` needs.
fn legend_lines(graph: &Graph, has_rails: bool, width: usize, glyphs: Glyphs) -> Vec<String> {
    let mut items: Vec<String> = Vec::new();
    if has_rails {
        items.push(format!("{} names", glyphs.names));
        items.push(format!("{} alike", glyphs.alike));
        items.push(format!("{} the record a rail belongs to", glyphs.owner));
    }
    if let Some(text) = graph.mark_text {
        items.push(format!("{} {text}", glyphs.mark));
    }
    let is_store = matches!(
        graph.nodes.first().map(|node| node.size),
        Some(NodeSize::Records(_))
    );
    items.push(if is_store {
        "numbers: records, tokens".to_string()
    } else {
        "rN revision, then tokens".to_string()
    });
    let mut lines: Vec<String> = Vec::new();
    if graph.ties.is_empty() {
        lines.push("No ties in view.".to_string());
    }
    let mut line = String::new();
    for item in items {
        if !line.is_empty() && line.chars().count() + 2 + item.chars().count() > width {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push_str("  ");
        }
        line.push_str(&item);
    }
    lines.push(clip(&line, width, glyphs.cut));
    lines
        .iter()
        .map(|line| clip(line, width, glyphs.cut))
        .collect()
}
