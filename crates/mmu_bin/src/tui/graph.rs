//! The graph on the screen: moves over records, opens the one under the cursor, and goes back.
use crate::render::{fg, CYAN, GREEN, ORANGE, RED_DELETE, TEXT};
use crate::text::{put_cell, truncate_cells};
use crate::tui::topology::Side;
use crate::tui::TuiApp;
use crate::tui_state::TreeEntryKind;
use crossterm::event::KeyCode;
use mmu_core::graph::picture::{draw_graph, Glyphs, Picture, PictureLine};
use mmu_core::graph::{build_graph, Graph, Scope};
use mmu_core::{MemoryStore, PathPolicy, SearchCache};
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Widget};
use unicode_width::UnicodeWidthChar;

const MIN_WIDTH: u16 = 80;
const MIN_HEIGHT: u16 = 24;
const MAX_RECORDS: usize = 200;
const PAGE: usize = 10;
/// Header, path, summary and the two borders. The legend and the picture get the rest.
const FIXED_ROWS: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    Store,
    Folder(String),
    Record(String),
}

impl Place {
    fn scope(&self) -> Scope<'_> {
        match self {
            Place::Store => Scope::Store,
            Place::Folder(path) => Scope::Folder(path),
            Place::Record(path) => Scope::Record(path),
        }
    }
}

/// What the caller has to do after a key.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum GraphKey {
    Stay,
    Leave,
    ToggleHelp,
}

/// The open graph. Dropped when the user leaves it, with its search index.
pub struct GraphView {
    search: SearchCache,
    /// Places on the way here, each with the path under the cursor.
    way: Vec<(Place, Option<String>)>,
    place: Place,
    graph: Result<Graph, String>,
    cursor: usize,
}

impl GraphView {
    /// Opens the graph of the selected folder or record, else of the whole store.
    pub(crate) fn open(app: &TuiApp) -> Self {
        let entry = app
            .tree
            .selected_entry()
            .filter(|entry| app.tree.selected_path_str() == Some(entry.path.as_str()));
        let place = match entry {
            None => Place::Store,
            Some(entry) if entry.kind == TreeEntryKind::Memory => Place::Record(entry.path.clone()),
            Some(entry) => Place::Folder(entry.path.clone()),
        };
        let mut view = GraphView {
            search: SearchCache::default(),
            way: Vec::new(),
            place,
            graph: Err(String::new()),
            cursor: 0,
        };
        view.build(&app.store, &app.policy, None);
        view
    }

    /// Reads the graph again. The cursor goes to `path`, else to the record of the place.
    fn build(&mut self, store: &MemoryStore, policy: &PathPolicy, path: Option<&str>) {
        let index = self.search.fresh(store, policy).map(|(index, _, _)| index);
        self.graph = index.map(|index| build_graph(index, self.place.scope(), MAX_RECORDS));
        let path = path.or(match &self.place {
            Place::Record(path) => Some(path),
            _ => None,
        });
        self.cursor = self
            .graph
            .as_ref()
            .ok()
            .and_then(|graph| {
                graph
                    .nodes
                    .iter()
                    .position(|n| Some(n.path.as_str()) == path)
            })
            .unwrap_or(0);
    }

    fn path_at_cursor(&self) -> Option<String> {
        let graph = self.graph.as_ref().ok()?;
        Some(graph.nodes.get(self.cursor)?.path.clone())
    }

    fn move_down(&mut self, rows: usize) {
        let count = self.graph.as_ref().map_or(0, |graph| graph.nodes.len());
        self.cursor = (self.cursor + rows).min(count.saturating_sub(1));
    }

    fn open_at_cursor(&mut self, store: &MemoryStore, policy: &PathPolicy) {
        let Some(path) = self.path_at_cursor() else {
            return;
        };
        let next = match self.place {
            Place::Store => Place::Folder(path.clone()),
            _ => Place::Record(path.clone()),
        };
        if next == self.place {
            return;
        }
        let before = std::mem::replace(&mut self.place, next);
        self.way.push((before, Some(path)));
        self.build(store, policy, None);
    }

    pub(crate) fn press(
        &mut self,
        key: KeyCode,
        store: &MemoryStore,
        policy: &PathPolicy,
    ) -> GraphKey {
        match key {
            KeyCode::Esc | KeyCode::Char('q' | 'g') => return GraphKey::Leave,
            KeyCode::Char('?') => return GraphKey::ToggleHelp,
            KeyCode::Backspace | KeyCode::Left => {
                let Some((place, path)) = self.way.pop() else {
                    return GraphKey::Leave;
                };
                self.place = place;
                self.build(store, policy, path.as_deref());
            }
            KeyCode::Down | KeyCode::Char('j') => self.move_down(1),
            KeyCode::PageDown => self.move_down(PAGE),
            KeyCode::Up | KeyCode::Char('k') => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::PageUp => self.cursor = self.cursor.saturating_sub(PAGE),
            KeyCode::Enter | KeyCode::Char('l') => self.open_at_cursor(store, policy),
            KeyCode::Char('r') => {
                let path = self.path_at_cursor();
                self.build(store, policy, path.as_deref());
            }
            _ => {}
        }
        GraphKey::Stay
    }
}

/// Writes `text` from column `x` on and returns the column after it.
fn write_text(buf: &mut Buffer, clip: Rect, x: u16, y: u16, text: &str, style: Style) -> u16 {
    let mut x = x;
    for ch in text.chars() {
        let width = ch.width().unwrap_or(0) as u16;
        if width > 0 {
            put_cell(buf, clip, x, y, ch.encode_utf8(&mut [0; 4]), style);
            x += width;
        }
    }
    x
}

pub(crate) fn render_graph(buf: &mut Buffer, area: Rect, app: &TuiApp, view: &GraphView, tc: bool) {
    let style = |color| Style::default().fg(fg(color, tc));
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        let size = format!("{} x {}", area.width, area.height);
        let text = format!("graph needs {MIN_WIDTH} x {MIN_HEIGHT}, this terminal is {size}");
        write_text(buf, area, area.x, area.y, &text, style(RED_DELETE));
        write_text(buf, area, area.x, area.y + 1, "esc back", style(TEXT));
        return;
    }
    let right_title = format!(" agent://local · {} memories ", app.total_memories);
    Block::default()
        .borders(Borders::ALL)
        .title(Line::from(Span::styled(" MEMORY GRAPH ", style(CYAN))))
        .title(Line::from(Span::styled(right_title, style(TEXT))).alignment(Alignment::Right))
        .border_style(style(GREEN))
        .render(area, buf);
    let hints = " j/k move · enter open · backspace back · r refresh · ? help · esc close ";
    write_text(buf, area, area.x + 1, area.bottom() - 1, hints, style(TEXT));

    // One column free on each side.
    let inner = Rect::new(area.x + 2, area.y + 1, area.width - 4, area.height - 2);
    let drawing = view
        .graph
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|graph| Ok((graph, draw_graph(graph, inner.width.into(), Glyphs::LINES)?)));
    let (graph, picture) = match drawing {
        Ok(drawing) => drawing,
        Err(reason) => {
            write_text(buf, inner, inner.x, inner.y, &reason, style(TEXT));
            return;
        }
    };

    write_text(buf, inner, inner.x, inner.y, &picture.header, style(CYAN));
    let rows = (area.height as usize).saturating_sub(FIXED_ROWS + picture.legend.len());
    let cursor_row = picture
        .lines
        .iter()
        .position(|l| l.node == Some(view.cursor));
    // The cursor stays in the middle, except near both ends.
    let last_top = picture.lines.len().saturating_sub(rows);
    let top = cursor_row
        .unwrap_or(0)
        .saturating_sub(rows / 2)
        .min(last_top);
    for (row, line) in picture.lines.iter().skip(top).take(rows).enumerate() {
        let y = inner.y + 1 + row as u16;
        render_line(buf, inner, y, line, &picture, view.cursor, tc);
    }

    let width = inner.width as usize;
    let below = inner.bottom() - 2;
    for (row, line) in picture.legend.iter().rev().enumerate() {
        write_text(
            buf,
            inner,
            inner.x,
            below - 1 - row as u16,
            line,
            style(TEXT),
        );
    }
    if let Some(node) = graph.nodes.get(view.cursor) {
        let path = truncate_cells(&node.path, width, Side::Right);
        let bold = style(ORANGE).add_modifier(Modifier::BOLD);
        write_text(buf, inner, inner.x, below, &path, bold);
        let summary = truncate_cells(&node.summary, width, Side::Right);
        write_text(buf, inner, inner.x, below + 1, &summary, style(TEXT));
    }
}

fn render_line(
    buf: &mut Buffer,
    clip: Rect,
    y: u16,
    line: &PictureLine,
    picture: &Picture,
    cursor: usize,
    tc: bool,
) {
    let style = |color| Style::default().fg(fg(color, tc));
    let selected = style(ORANGE).add_modifier(Modifier::BOLD);
    let is_cursor = line.node == Some(cursor);
    let glyphs = Glyphs::LINES;
    let mut column = 0;
    for ch in line.text.chars() {
        let width = ch.width().unwrap_or(0);
        if width == 0 {
            continue;
        }
        let ch_style = if column >= picture.box_width {
            let place = column - picture.box_width;
            // The third character of a rail column is the rail, the others are the wire of the row.
            let is_rail_cell = place % 3 == 2;
            let rail = line.rails.get(place / 3).copied().flatten();
            let rail = rail
                .filter(|_| is_rail_cell)
                .map(|number| &picture.rails[number]);
            match rail {
                Some(rail) if rail.touches(cursor) => selected,
                Some(_) if ch == glyphs.names => style(TEXT),
                Some(_) if ch == glyphs.alike => style(GREEN),
                None if is_cursor => selected,
                _ => style(CYAN),
            }
        } else if line.node.is_none() || column == 0 || column + 1 == picture.box_width {
            style(GREEN)
        } else if is_cursor {
            selected
        } else {
            style(TEXT)
        };
        let x = clip.x + column as u16;
        put_cell(buf, clip, x, y, ch.encode_utf8(&mut [0; 4]), ch_style);
        column += width;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::render_tui;
    use crate::terminal::InputMode;
    use crate::tui::TuiConfig;
    use mmu_core::MemoryRecord;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::path::Path;

    #[test]
    fn keys_walk_the_graph_and_a_small_terminal_gets_the_reason() {
        let dir = std::env::temp_dir().join(format!("mmu_graph_view_{}", std::process::id()));
        let store = MemoryStore::open(&dir).unwrap();
        for (path, content) in [
            ("project/shop/CART", "see project/shop/PRICE"),
            ("project/shop/PRICE", "cents"),
        ] {
            let record = MemoryRecord::new(
                path.to_string(),
                "agent:test".to_string(),
                "S".to_string(),
                vec![],
                content.to_string(),
            );
            store.write_record_atomic(Path::new(path), &record).unwrap();
        }
        let policy = PathPolicy::new(&dir);
        let mut app = TuiApp::new(store, policy, TuiConfig::default());
        let mut view = GraphView::open(&app);
        assert_eq!(view.place, Place::Store);
        let press = |view: &mut GraphView, key| view.press(key, &app.store, &app.policy);
        press(&mut view, KeyCode::Enter);
        assert_eq!(view.place, Place::Folder("project/shop".to_string()));
        press(&mut view, KeyCode::Char('j'));
        press(&mut view, KeyCode::Enter);
        assert_eq!(view.place, Place::Record("project/shop/PRICE".to_string()));
        assert_eq!(press(&mut view, KeyCode::Backspace), GraphKey::Stay);
        assert_eq!(view.path_at_cursor().as_deref(), Some("project/shop/PRICE"));

        app.graph = Some(view);
        for (width, height, expected) in [
            (80, 24, "project/shop/PRICE"),
            (60, 20, "graph needs 80 x 24, this terminal is 60 x 20"),
        ] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|frame| render_tui(frame, &mut app, &InputMode::Normal, true))
                .unwrap();
            let cells = &terminal.backend().buffer().content;
            let text: String = cells.iter().map(|cell| cell.symbol()).collect();
            assert!(text.contains(expected), "{text}");
        }
        let mut view = app.graph.take().unwrap();
        press_twice_back(&mut view, &app);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Back to the store, then out.
    fn press_twice_back(view: &mut GraphView, app: &TuiApp) {
        let mut back = || view.press(KeyCode::Backspace, &app.store, &app.policy);
        assert_eq!(back(), GraphKey::Stay);
        assert_eq!(back(), GraphKey::Leave);
    }
}
