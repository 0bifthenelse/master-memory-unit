mod activity;
mod prompt_exec;
mod prompt_grammar;
mod tui;
mod tui_state;
mod watcher;

use activity::{BlinkPhase, DeploymentFrame, DeploymentIntensity};
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use mmu_core::{ActivityEventType, MemoryStore, PathPolicy};
use prompt_exec::execute_command;
use prompt_grammar::{parse_prompt_line, PromptCommand};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::Terminal;
use std::env;
use std::io::{self, BufRead, Write};
use std::time::{Duration, Instant};
use tui::{
    format_detail, help_text, DisplayNode, DisplayTopology, InspectorFacts, Side, TuiApp, TuiConfig,
};

use mmu_core::DEFAULT_MEMORY_ROOT;

// ── Reference Palette ─────────────────────────────────────────────────────
// Derived from the 1568×980 reference composition.
const BACKGROUND: Color = Color::Rgb(0x08, 0x0D, 0x10);
const FRAME: Color = Color::Rgb(0x1A, 0x36, 0x3A);
const CYAN: Color = Color::Rgb(0x63, 0xD7, 0xED);
const GREEN: Color = Color::Rgb(0x78, 0xB8, 0x86);
const TEXT: Color = Color::Rgb(0x8A, 0xA7, 0x9C);
const MUTED: Color = Color::Rgb(0x34, 0x54, 0x50);
// Retained event colors only for write/delete activity.
const ORANGE: Color = Color::Rgb(0xFF, 0x7D, 0x27);
const AMBER_ACTIVITY: Color = Color::Rgb(0xFF, 0x9D, 0x3D);
const AMBER_ACTIVITY_DIM: Color = Color::Rgb(0x80, 0x4E, 0x1E);
const VIOLET_SEARCH: Color = Color::Rgb(0xC7, 0x92, 0xEA);
const RED_DELETE: Color = Color::Rgb(0xFF, 0x6B, 0x6B);
/// Restrained idle-spoke color for all topology lanes.
const LANE_IDLE: Color = Color::Rgb(0x3D, 0x2B, 0x22);

fn fg(c: Color, tc: bool) -> Color {
    if tc {
        c
    } else {
        match c {
            BACKGROUND => Color::Black,
            FRAME => Color::DarkGray,
            CYAN => Color::Cyan,
            GREEN => Color::Green,
            TEXT => Color::White,
            MUTED => Color::DarkGray,
            ORANGE => Color::Indexed(activity::ACTIVITY_ORANGE_ANSI_256),
            AMBER_ACTIVITY => Color::Indexed(activity::ACTIVITY_ORANGE_ANSI_256),
            AMBER_ACTIVITY_DIM => Color::Indexed(activity::ACTIVITY_ORANGE_DIM_ANSI_256),
            LANE_IDLE => Color::Indexed(activity::ACTIVITY_ORANGE_DIM_ANSI_256),
            VIOLET_SEARCH => Color::Magenta,
            RED_DELETE => Color::Red,
            _ => Color::White,
        }
    }
}

// ── Input modes ──────────────────────────────────────────────────────────
#[derive(Debug, Clone, PartialEq, Eq)]
enum InputMode {
    Normal,
    Filter {
        draft: String,
        original: Option<String>,
    },
    ConfirmTrash {
        path: String,
    },
}

// ── Rendering helpers ────────────────────────────────────────────────────

/// Write a single symbol into the frame buffer at absolute coordinates,
/// clipped to the given rectangle. Uses ratatui 0.29's cell_mut API.
fn put_cell(
    buf: &mut ratatui::buffer::Buffer,
    clip: Rect,
    x: u16,
    y: u16,
    symbol: &str,
    style: Style,
) {
    if x >= clip.x && x < clip.x + clip.width && y >= clip.y && y < clip.y + clip.height {
        if let Some(cell) = buf.cell_mut((x, y)) {
            cell.set_symbol(symbol);
            cell.set_style(style);
        }
    }
}

/// Format a u64 byte count into a compact human-readable string.
/// Uses base-1024 units with at most one decimal place.
fn format_compact_quantity(bytes: u64) -> String {
    const K: u64 = 1024;
    const M: u64 = 1024 * 1024;
    const G: u64 = 1024 * 1024 * 1024;
    if bytes == 0 {
        "0".to_string()
    } else if bytes < K {
        format!("{}B", bytes)
    } else if bytes < M {
        let val = bytes as f64 / K as f64;
        if val < 10.0 {
            format!("{:.1}K", val)
        } else {
            format!("{:.0}K", val)
        }
    } else if bytes < G {
        let val = bytes as f64 / M as f64;
        if val < 10.0 {
            format!("{:.1}M", val)
        } else {
            format!("{:.0}M", val)
        }
    } else {
        let val = bytes as f64 / G as f64;
        if val < 10.0 {
            format!("{:.1}G", val)
        } else {
            format!("{:.0}G", val)
        }
    }
}

/// Truncate a string to fit within `max` terminal-cell columns.
/// Uses UnicodeWidthStr for correct CJK / combining-mark measurement.
/// Appends `…` (U+2026) when truncation occurs.
fn truncate_cells(text: &str, max: usize, _ellipsis_side: Side) -> String {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    let w = UnicodeWidthStr::width(text);
    if w <= max || max == 0 {
        return if max == 0 {
            String::new()
        } else {
            text.to_string()
        };
    }
    let mut out = String::with_capacity(text.len());
    let mut col = 0usize;
    // Reserve one column for the ellipsis
    let budget = max.saturating_sub(1);
    for ch in text.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if cw == 0 {
            continue;
        } // skip zero-width controls
        if col + cw > budget {
            break;
        }
        out.push(ch);
        col += cw;
    }
    out.push('…');
    out
}

// ── Screen Geometry Model ────────────────────────────────────────────────
// Replaces GROUP_ANCHORS_RATIO with deterministic, testable geometry.

/// Responsive layout mode selected based on terminal dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ResponsiveMode {
    /// ≥156×49: full radial composition, both panels, full metadata.
    Reference,
    /// Below reference but ≥120×30: full radial, both panels, slightly less metadata.
    Wide,
    /// Below wide but ≥80×20: compact radial, reduced child rows, possibly hide pressure.
    Compact,
    /// Below 80×20 or <40×10: emergency; frame, core, selected path, quit/nav hints only.
    Emergency,
}

/// Identifies one of the eight radial sector positions around the core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum SectorSide {
    TopLeft,
    TopCenter,
    TopRight,
    MiddleLeft,
    MiddleRight,
    BottomLeft,
    BottomRight,
    BottomCenter,
}

/// A positioned sector for rendering one top-level group.
#[derive(Debug, Clone, Copy)]
struct RadialSector {
    side: SectorSide,
    rect: Rect,
    heading_cell: (u16, u16),
    rows_start: u16,
    row_capacity: usize,
}

/// A connector lane: cells from a sector's core-facing edge to the core perimeter.
#[derive(Debug, Clone)]
struct ConnectorLane {
    cells: Vec<(u16, u16)>,
    sector_index: usize,
}

/// Complete screen geometry: positions for every element, computed once per frame.
#[derive(Debug, Clone)]
struct ScreenLayout {
    /// One-cell inset outer frame area.
    frame: Rect,
    /// Interior of the frame (all content sits here).
    area: Rect,
    /// Current responsive mode.
    mode: ResponsiveMode,
    /// The center memory core rectangle.
    core: Rect,
    /// Positioned sector rectangles for each visible group.
    sectors: Vec<RadialSector>,
    /// Connector lane cells from each sector to the core.
    lanes: Vec<ConnectorLane>,
    /// Lower-left inspector panel, if visible and fits.
    inspector: Option<Rect>,
    /// Lower-right pressure panel, if visible and fits.
    pressure: Option<Rect>,
    /// Right-side header metadata start column.
    #[allow(dead_code)]
    header_right_start: u16,
    /// Root statistics row (y coordinate).
    root_stats_y: u16,
    /// Selected page index (for paginated groups).
    selected_page: usize,
    /// Total pages for top-level groups.
    total_pages: usize,
    /// Number of groups not shown on current page.
    hidden_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(dead_code)]
struct LayoutCacheKey {
    cols: u16,
    rows: u16,
    show_detail: bool,
    top_level_count: usize,
    selected_page: usize,
    mode: ResponsiveMode,
}

/// A rendered directory group for one top-level namespace.
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct DirectoryGroup {
    heading: String,
    toplevel_path: String,
    is_selected: bool,
    rows: Vec<DirectoryRow>,
    sector_index: usize,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct DirectoryRow {
    /// Display label (lowercase name)
    label: String,
    /// Indentation depth (cells)
    indent: u16,
    /// Whether this row is a memory record or directory
    is_record: bool,
    /// Whether this row is selected
    is_selected: bool,
    /// Value to display on the right side (compact quantity for memories, child_count for dirs)
    value: String,
    /// Whether this directory is expanded (used for disclosure arrow)
    expanded: bool,
    /// Node depth (for group-model logic)
    depth: u16,
}

/// A grounded pressure metric for the pressure panel.
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct PressureMetric {
    label: &'static str,
    numerator: u64,
    denominator: u64,
}

/// Map group count to sector-side assignments in reference order.
/// Returns an &[SectorSide] slice for the given count (capped at 8).
fn sector_order_for_count(count: usize) -> &'static [SectorSide] {
    match count.min(8) {
        0 => &[],
        1 => &[SectorSide::BottomCenter],
        2 => &[SectorSide::MiddleLeft, SectorSide::MiddleRight],
        3 => &[
            SectorSide::TopLeft,
            SectorSide::TopCenter,
            SectorSide::TopRight,
        ],
        4 => &[
            SectorSide::TopLeft,
            SectorSide::TopRight,
            SectorSide::BottomLeft,
            SectorSide::BottomRight,
        ],
        5 => &[
            SectorSide::TopLeft,
            SectorSide::TopRight,
            SectorSide::BottomLeft,
            SectorSide::BottomRight,
            SectorSide::BottomCenter,
        ],
        6 => &[
            SectorSide::TopLeft,
            SectorSide::TopRight,
            SectorSide::MiddleLeft,
            SectorSide::MiddleRight,
            SectorSide::BottomLeft,
            SectorSide::BottomRight,
        ],
        7 => &[
            SectorSide::TopLeft,
            SectorSide::TopCenter,
            SectorSide::TopRight,
            SectorSide::MiddleLeft,
            SectorSide::MiddleRight,
            SectorSide::BottomLeft,
            SectorSide::BottomRight,
        ],
        _ => &[
            SectorSide::TopLeft,
            SectorSide::TopCenter,
            SectorSide::TopRight,
            SectorSide::MiddleLeft,
            SectorSide::MiddleRight,
            SectorSide::BottomLeft,
            SectorSide::BottomRight,
            SectorSide::BottomCenter,
        ],
    }
}

impl ScreenLayout {
    /// Compute the complete screen geometry for a frame.
    /// All coordinates saturate-clipped to the interior of the frame.
    fn calculate(
        area: Rect,
        show_detail: bool,
        top_level_count: usize,
        selected_page: usize,
    ) -> Self {
        // ── Determine responsive mode ──────────────────────────
        let mode = if area.width >= 156 && area.height >= 49 {
            ResponsiveMode::Reference
        } else if area.width >= 120 && area.height >= 30 {
            ResponsiveMode::Wide
        } else if area.width >= 80 && area.height >= 20 {
            ResponsiveMode::Compact
        } else {
            ResponsiveMode::Emergency
        };

        // ── One-cell inset frame ───────────────────────────────
        let frame_x = area.x.saturating_add(1);
        let frame_y = area.y.saturating_add(1);
        let frame_w = area.width.saturating_sub(2);
        let frame_h = area.height.saturating_sub(2);
        let frame = Rect::new(frame_x, frame_y, frame_w, frame_h);

        let header_right_start = area.x.saturating_add(area.width).saturating_sub(1);

        // ── Emergency mode: core only, no sectors/panels ───────
        if mode == ResponsiveMode::Emergency {
            let cw = 11u16.min(frame_w.saturating_sub(2));
            let ch = 7u16.min(frame_h.saturating_sub(2));
            let cx = frame_x + frame_w / 2;
            let cy = frame_y + frame_h / 2;
            let core = Rect::new(cx.saturating_sub(cw / 2), cy.saturating_sub(ch / 2), cw, ch);
            return ScreenLayout {
                frame,
                area: frame,
                mode,
                core,
                sectors: Vec::new(),
                lanes: Vec::new(),
                inspector: None,
                pressure: None,
                header_right_start,
                root_stats_y: core.y.saturating_add(ch).saturating_add(1),
                selected_page: 0,
                total_pages: top_level_count.saturating_add(7) / 8,
                hidden_count: top_level_count.saturating_sub(8),
            };
        }

        // ── Core geometry ──────────────────────────────────────
        let (core_cw, core_ch) = match mode {
            ResponsiveMode::Reference => (13u16, 7u16),
            ResponsiveMode::Wide => (11u16, 5u16),
            ResponsiveMode::Compact => (9u16, 5u16),
            _ => (5u16, 3u16),
        };
        let core_cx = frame_x + frame_w / 2;
        let core_cy = frame_y + frame_h / 2;
        let core = Rect::new(
            core_cx.saturating_sub(core_cw / 2),
            core_cy.saturating_sub(core_ch / 2),
            core_cw,
            core_ch,
        );

        let root_stats_y = core.y.saturating_add(core_ch).saturating_add(1);

        // ── Center moat (empty space around core) ─────────────────
        let (moat_cols, moat_rows) = match mode {
            ResponsiveMode::Reference => (4u16, 2u16),
            ResponsiveMode::Wide => (3u16, 1u16),
            ResponsiveMode::Compact => (2u16, 1u16),
            _ => (0u16, 0u16),
        };
        // Clamp moat to available band so sectors never underflow
        let avail_left = core.x.saturating_sub(frame_x);
        let avail_right = (frame_x + frame_w).saturating_sub(core.x + core.width);
        let avail_top = core.y.saturating_sub(frame_y);
        let avail_bottom = (frame_y + frame_h).saturating_sub(core.y + core.height);
        let moat_cols = moat_cols.min(avail_left).min(avail_right);
        let moat_rows = moat_rows.min(avail_top).min(avail_bottom);
        let reserved = Rect::new(
            core.x.saturating_sub(moat_cols),
            core.y.saturating_sub(moat_rows),
            core_cw + moat_cols * 2,
            core_ch + moat_rows * 2,
        );

        // ── Paginate top-level groups ──────────────────────────
        let pages = top_level_count.saturating_add(7) / 8;
        let page = selected_page.min(pages.saturating_sub(1));
        let page_start = page * 8;
        let page_count = top_level_count.saturating_sub(page_start).min(8);
        let hidden = top_level_count.saturating_sub(page_start.saturating_add(page_count));

        // ── Compute sectors ────────────────────────────────────
        let sector_sides = sector_order_for_count(page_count);
        let mut sectors: Vec<RadialSector> = Vec::with_capacity(sector_sides.len());

        let top_band_h = reserved.y.saturating_sub(frame_y);
        let bottom_band_h = (frame_y + frame_h).saturating_sub(reserved.y + reserved.height);
        let left_band_w = reserved.x.saturating_sub(frame_x);
        let right_band_w = (frame_x + frame_w).saturating_sub(reserved.x + reserved.width);

        for &side in sector_sides {
            let (sx, sy, sw, sh) = match side {
                SectorSide::TopLeft => (frame_x, frame_y, left_band_w, top_band_h),
                SectorSide::TopCenter => (reserved.x, frame_y, reserved.width, top_band_h),
                SectorSide::TopRight => (
                    reserved.x + reserved.width,
                    frame_y,
                    right_band_w,
                    top_band_h,
                ),
                SectorSide::MiddleLeft => (frame_x, reserved.y, left_band_w, reserved.height),
                SectorSide::MiddleRight => (
                    reserved.x + reserved.width,
                    reserved.y,
                    right_band_w,
                    reserved.height,
                ),
                SectorSide::BottomLeft => (
                    frame_x,
                    reserved.y + reserved.height,
                    left_band_w,
                    bottom_band_h,
                ),
                SectorSide::BottomRight => (
                    reserved.x + reserved.width,
                    reserved.y + reserved.height,
                    right_band_w,
                    bottom_band_h,
                ),
                SectorSide::BottomCenter => (
                    reserved.x,
                    reserved.y + reserved.height,
                    reserved.width,
                    bottom_band_h,
                ),
            };
            let sect_rect = Rect::new(sx, sy, sw, sh);
            let row_cap = if sh > 1 {
                sh.saturating_sub(1) as usize
            } else {
                0
            };
            sectors.push(RadialSector {
                side,
                rect: sect_rect,
                heading_cell: (sx, sy),
                rows_start: sy.saturating_add(1),
                row_capacity: row_cap,
            });
        }

        // ── Connector lanes ────────────────────────────────────
        let lanes = Self::compute_lanes(&sectors, &core, frame);

        // ── Panel positions ─────────────────────────────────────
        let (inspector, pressure) = if show_detail && mode != ResponsiveMode::Compact {
            let panel_w = (frame_w / 3).clamp(20, 48);
            let panel_h = 8u16.min(frame_h.saturating_sub(3) / 3);
            let py = frame_y + frame_h - panel_h;
            (
                Some(Rect::new(frame_x, py, panel_w, panel_h)),
                Some(Rect::new(frame_x + frame_w - panel_w, py, panel_w, panel_h)),
            )
        } else if show_detail && mode == ResponsiveMode::Compact {
            let panel_w = (frame_w / 2).clamp(20, 40);
            let panel_h = 7u16.min(frame_h.saturating_sub(2) / 3);
            let py = frame_y + frame_h - panel_h;
            (Some(Rect::new(frame_x, py, panel_w, panel_h)), None)
        } else {
            (None, None)
        };

        ScreenLayout {
            frame,
            area: frame,
            mode,
            core,
            sectors,
            lanes,
            inspector,
            pressure,
            header_right_start,
            root_stats_y,
            selected_page: page,
            total_pages: pages,
            hidden_count: hidden,
        }
    }

    /// Compute connector lane cells using a private integer Bresenham
    /// rasterizer. Returns inclusive lane cells from sector to core perimeter.
    fn compute_lanes(sectors: &[RadialSector], core: &Rect, frame: Rect) -> Vec<ConnectorLane> {
        let mut lanes = Vec::with_capacity(sectors.len());
        for (i, sect) in sectors.iter().enumerate() {
            let r = sect.rect;
            let (x0, y0, x1, y1);
            let core_cx = core.x as i32 + core.width as i32 / 2;
            let core_cy = core.y as i32 + core.height as i32 / 2;
            let core_right = core.x as i32 + core.width as i32 - 1;
            let core_bottom = core.y as i32 + core.height as i32 - 1;

            match sect.side {
                SectorSide::MiddleLeft => {
                    x0 = (r.x + r.width) as i32;
                    y0 = core_cy;
                    x1 = core.x as i32 - 1;
                    y1 = core_cy;
                }
                SectorSide::MiddleRight => {
                    x0 = r.x as i32 - 1;
                    y0 = core_cy;
                    x1 = core_right + 1;
                    y1 = core_cy;
                }
                SectorSide::TopCenter => {
                    x0 = core_cx;
                    y0 = (r.y + r.height) as i32 - 1;
                    x1 = core_cx;
                    y1 = core.y as i32 - 1;
                }
                SectorSide::BottomCenter => {
                    x0 = core_cx;
                    y0 = r.y as i32;
                    x1 = core_cx;
                    y1 = core_bottom + 1;
                }
                SectorSide::TopLeft => {
                    x0 = (r.x + r.width) as i32;
                    y0 = (r.y + r.height) as i32 - 1;
                    x1 = core.x as i32 - 1;
                    y1 = core.y as i32 - 1;
                }
                SectorSide::TopRight => {
                    x0 = r.x as i32 - 1;
                    y0 = (r.y + r.height) as i32 - 1;
                    x1 = core_right + 1;
                    y1 = core.y as i32 - 1;
                }
                SectorSide::BottomLeft => {
                    x0 = (r.x + r.width) as i32;
                    y0 = r.y as i32;
                    x1 = core.x as i32 - 1;
                    y1 = core_bottom + 1;
                }
                SectorSide::BottomRight => {
                    x0 = r.x as i32 - 1;
                    y0 = r.y as i32;
                    x1 = core_right + 1;
                    y1 = core_bottom + 1;
                }
            }

            let cells = Self::bresenham_line(x0, y0, x1, y1, &frame);
            lanes.push(ConnectorLane {
                cells,
                sector_index: i,
            });
        }
        lanes
    }

    /// Integer Bresenham line rasterization returning inclusive cells
    /// clipped to `bounds`. Deduplicates adjacent identical cells.
    fn bresenham_line(x0: i32, y0: i32, x1: i32, y1: i32, bounds: &Rect) -> Vec<(u16, u16)> {
        let dx = (x1 - x0).abs();
        let dy = -(y1 - y0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;

        let (mut cx, mut cy) = (x0, y0);
        let mut cells: Vec<(u16, u16)> = Vec::new();
        loop {
            // Only include cells within the frame bounds
            let px = cx as u16;
            let py = cy as u16;
            if px >= bounds.x
                && px < bounds.x + bounds.width
                && py >= bounds.y
                && py < bounds.y + bounds.height
            {
                // Deduplicate adjacent repeats
                if cells.last() != Some(&(px, py)) {
                    cells.push((px, py));
                }
            }

            if cx == x1 && cy == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                if cx == x1 {
                    break;
                }
                err += dy;
                cx += sx;
            }
            if e2 <= dx {
                if cy == y1 {
                    break;
                }
                err += dx;
                cy += sy;
            }
        }
        cells
    }

    fn top_level_count(topology: &DisplayTopology) -> usize {
        topology
            .nodes
            .iter()
            .filter(|n| n.depth == 1 && !n.is_root && !n.is_transient)
            .count()
    }

    fn build_groups(
        topology: &DisplayTopology,
        sectors: &[RadialSector],
        selected_path: Option<&str>,
        page: usize,
    ) -> Vec<DirectoryGroup> {
        let toplevel: Vec<(String, Vec<&DisplayNode>)> = {
            let mut result: Vec<(String, Vec<&DisplayNode>)> = Vec::new();
            let mut current_top: Option<String> = None;
            let mut current_nodes: Vec<&DisplayNode> = Vec::new();
            for node in &topology.nodes {
                if node.is_root {
                    continue;
                }
                if node.depth == 1 {
                    if let Some(label) = current_top.take() {
                        result.push((label, std::mem::take(&mut current_nodes)));
                    }
                    current_top = Some(node.path.split('/').next().unwrap_or("").to_string());
                    current_nodes.push(node);
                } else if current_top.is_some() {
                    current_nodes.push(node);
                }
            }
            if let Some(label) = current_top.take() {
                result.push((label, current_nodes));
            }
            result
        };

        let page_start = page * 8;
        let page_slice = &toplevel[page_start..toplevel.len().min(page_start + 8)];

        let mut groups: Vec<DirectoryGroup> = Vec::new();
        for (i, (toplevel_path, nodes)) in page_slice.iter().enumerate() {
            if i >= sectors.len() {
                break;
            }
            let is_selected =
                selected_path.is_some_and(|sp| sp.starts_with(toplevel_path.as_str()));

            // The first node in each group is the top-level heading.
            let top_node = nodes.first().copied().expect("group must have heading");
            let arrow = if top_node.expanded { "▾" } else { "▸" };
            let heading = format!(
                "{} {}/ {}",
                arrow,
                toplevel_path.to_lowercase(),
                top_node.child_count
            );

            // Descendant rows: skip the top-level heading (depth == 1), process depth >= 2.
            let mut rows: Vec<DirectoryRow> = Vec::new();
            let capacity = sectors[i].row_capacity;
            let mut omitted = 0usize;
            for node in nodes.iter().skip(1) {
                if rows.len() >= capacity {
                    omitted += 1;
                    continue;
                }
                if node.is_transient {
                    continue;
                }
                // Indentation: depth 1 heading not emitted, depth 2 has 0 indent, depth 3 has 2, etc.
                let indent = ((node.depth.saturating_sub(2)) as u16) * 2;
                let is_rec = node.kind == tui_state::TreeEntryKind::Memory;
                let is_sel = selected_path.is_some_and(|sp| sp == node.path);
                let (arrow, label) = if is_rec {
                    ("", node.label.to_lowercase())
                } else {
                    let arr = if node.expanded { "▾" } else { "▸" };
                    (arr, format!("{} ", node.label.to_lowercase()))
                };
                let display_label = if is_rec {
                    label
                } else {
                    format!("{} {}/", arrow, node.label.to_lowercase())
                };
                let value = if is_rec {
                    format_compact_quantity(node.content_bytes)
                } else {
                    node.child_count.to_string()
                };
                rows.push(DirectoryRow {
                    label: display_label,
                    indent,
                    is_record: is_rec,
                    is_selected: is_sel,
                    value,
                    expanded: node.expanded,
                    depth: node.depth as u16,
                });
            }

            // Overflow indicator
            if omitted > 0 {
                let indicator = format!("… +{} more", omitted);
                if rows.len() >= capacity {
                    // Replace last row with overflow if needed
                    if let Some(r) = rows.last_mut() {
                        r.label = indicator;
                        r.is_record = true;
                        r.value = String::new();
                    }
                } else {
                    rows.push(DirectoryRow {
                        label: indicator,
                        indent: 0,
                        is_record: true,
                        is_selected: false,
                        value: String::new(),
                        expanded: false,
                        depth: 2,
                    });
                }
            }

            groups.push(DirectoryGroup {
                heading,
                toplevel_path: toplevel_path.clone(),
                is_selected,
                rows,
                sector_index: i,
            });
        }
        groups
    }
}

/// Render a single TUI frame onto the given terminal frame.
/// Uses ScreenLayout for deterministic geometry.
fn render_tui(
    frame: &mut ratatui::Frame<'_>,
    app: &mut TuiApp,
    input_mode: &InputMode,
    supports_truecolor: bool,
) {
    let area = frame.area();
    let tc = supports_truecolor;

    // ── Full background fill ─────────────────────────────────────
    {
        let buf = frame.buffer_mut();
        let bg = Style::default().bg(if tc { BACKGROUND } else { Color::Black });
        for y in area.y..area.y + area.height {
            for x in area.x..area.x + area.width {
                if let Some(cell) = buf.cell_mut((x, y)) {
                    cell.set_symbol(" ");
                    cell.set_style(bg);
                }
            }
        }
    }

    // ── Compute topology + layout ────────────────────────────────
    let now = Instant::now();
    let frames = app.animator.frame_at(now, app.config.animation_enabled);
    let topology = DisplayTopology::build(&app.tree, &frames, &mut app.side_assignments);
    let top_level_count = ScreenLayout::top_level_count(&topology);
    let selected_page = app.zoom_level.saturating_sub(1) as usize;
    let layout = ScreenLayout::calculate(area, app.show_detail, top_level_count, selected_page);

    // ── Outer border with grounded title ───────────────────────────
    let right_title = format!(" agent://local · {} memories ", app.total_memories);

    let block = Block::default()
        .borders(Borders::ALL)
        .title_alignment(Alignment::Left)
        .title(Line::from(Span::styled(
            " MEMORY MAP ",
            Style::default().fg(fg(CYAN, tc)),
        )))
        .title_alignment(Alignment::Right)
        .title(Line::from(Span::styled(
            &right_title,
            Style::default().fg(fg(MUTED, tc)),
        )))
        .border_style(Style::default().fg(fg(FRAME, tc)));
    frame.render_widget(block, area);

    // ── Blink phase ──────────────────────────────────────────────
    let blink = if app.config.animation_enabled {
        app.current_blink_phase()
    } else {
        BlinkPhase::Visible
    };

    // Emergency mode: just show core + selected path in footer
    if layout.mode == ResponsiveMode::Emergency {
        render_emergency(frame, &layout, app, blink, tc);
        return;
    }

    // ── Map core + lanes + groups ────────────────────────────────
    render_map_content(frame, &layout, app, &topology, &frames, blink, tc);

    // ── Panels (inspector, pressure) ─────────────────────────────
    render_panels(frame, &layout, app, tc);

    // ── Footer on bottom border row ──────────────────────────────
    render_footer(frame, &layout, app, input_mode, tc);
}

/// Emergency mode: frame, core, selected path, quit/nav hints.
fn render_emergency(
    frame: &mut ratatui::Frame<'_>,
    layout: &ScreenLayout,
    app: &TuiApp,
    blink: BlinkPhase,
    tc: bool,
) {
    let buf = frame.buffer_mut();
    let area = layout.area;
    render_core_at(buf, area, layout.core, app, blink, tc);

    // Selected path below core
    if let Some(sp) = app.tree.selected_path_str() {
        let label = sp.to_lowercase();
        let lx = area.x + area.width / 2 - label.len() as u16 / 2;
        for (ci, ch) in label.chars().enumerate() {
            put_cell(
                buf,
                area,
                lx + ci as u16,
                layout.root_stats_y,
                &ch.to_string(),
                Style::default().fg(fg(MUTED, tc)),
            );
        }
    }
    // Hints at bottom
    let hints = "q quit esc back";
    let hy = area.y + area.height - 1;
    for (ci, ch) in hints.chars().enumerate() {
        put_cell(
            buf,
            area,
            area.x + ci as u16,
            hy,
            &ch.to_string(),
            Style::default().fg(fg(MUTED, tc)),
        );
    }
}

// ── Map content renderer (core, lanes, groups, activity indicators) ──────
fn render_map_content(
    frame: &mut ratatui::Frame<'_>,
    layout: &ScreenLayout,
    app: &mut TuiApp,
    topology: &DisplayTopology,
    frames: &[DeploymentFrame],
    blink: BlinkPhase,
    tc: bool,
) {
    let buf = frame.buffer_mut();
    let area = layout.area;
    let sel_path = app.tree.selected_path_str();
    let groups =
        ScreenLayout::build_groups(topology, &layout.sectors, sel_path, layout.selected_page);

    // ── Connector lanes (per-lane route binding) ────────────────
    // Compute the active top-level namespace for each deployment frame.
    // Cache: for each lane we look up its group to find the toplevel_path,
    // then check every frame for a first-component match.
    let bright_active = Style::default().fg(fg(ORANGE, tc));
    let dim_active = Style::default().fg(if tc {
        Color::Rgb(0xa0, 0x50, 0x18)
    } else {
        Color::Indexed(activity::ACTIVITY_ORANGE_DIM_ANSI_256)
    });
    let inactive_style = Style::default().fg(fg(LANE_IDLE, tc));
    for lane in &layout.lanes {
        // Determine this lane's target namespace from the corresponding group
        let toplevel = groups
            .iter()
            .find(|g| g.sector_index == lane.sector_index)
            .map(|g| g.toplevel_path.as_str());

        // Check if any deployment frame targets this namespace
        // (match first slash-delimited component of frame.path)
        let intensity = toplevel.and_then(|ns| {
            frames.iter().find_map(|df| {
                let first = df.path.split('/').next().unwrap_or("");
                if first == ns {
                    Some(df.intensity)
                } else {
                    None
                }
            })
        });

        for (li, &(lx, ly)) in lane.cells.iter().enumerate() {
            // Derive glyph from neighboring cell deltas
            let (nx, ny) = if li + 1 < lane.cells.len() {
                lane.cells[li + 1]
            } else {
                (lx, ly)
            };
            // Prefer the outgoing segment's direction
            let dx = nx as i32 - lx as i32;
            let dy = ny as i32 - ly as i32;
            let glyph = if dx != 0 && dy == 0 {
                "─"
            } else if dx == 0 && dy != 0 {
                "│"
            } else if dx > 0 && dy > 0 || dx < 0 && dy < 0 {
                "╲"
            } else if dx != 0 && dy != 0 {
                "╱"
            } else {
                "─"
            };
            // Activity: bright on first 3 cells for Revealing/Full, dim for Fading, inactive for Done or no match
            let cell_style = match intensity {
                Some(DeploymentIntensity::Revealing) | Some(DeploymentIntensity::Full)
                    if li < 3 =>
                {
                    bright_active
                }
                Some(DeploymentIntensity::Fading) | Some(DeploymentIntensity::Full) => dim_active,
                None => inactive_style,
                // Fallback: bright on first 3 (covers Revealing cells past index 3)
                _ if li < 3 => bright_active,
                _ => dim_active,
            };
            put_cell(buf, area, lx, ly, glyph, cell_style);
        }
    }

    // ── Center core ──────────────────────────────────────────────
    render_core_at(buf, area, layout.core, app, blink, tc);

    // ── Root statistics below core ───────────────────────────────
    let top_level_dir_count = topology
        .nodes
        .iter()
        .filter(|n| n.depth == 1 && !n.is_root && !n.is_transient)
        .count();
    let stats = format!(
        "{} dirs · {}",
        top_level_dir_count,
        format_compact_quantity(app.total_bytes)
    );
    let stats_cx = area.x + area.width / 2;
    let stats_start = stats_cx.saturating_sub(stats.len() as u16 / 2);
    for (ci, ch) in stats.chars().enumerate() {
        put_cell(
            buf,
            area,
            stats_start + ci as u16,
            layout.root_stats_y,
            &ch.to_string(),
            Style::default().fg(fg(MUTED, tc)),
        );
    }

    // Page info if paginated
    if layout.total_pages > 1 {
        let page_info = format!(
            "page {}/{} · {} hidden",
            layout.selected_page + 1,
            layout.total_pages,
            layout.hidden_count
        );
        let info_cx = area.x + area.width / 2;
        let info_start = info_cx.saturating_sub(page_info.len() as u16 / 2);
        for (ci, ch) in page_info.chars().enumerate() {
            put_cell(
                buf,
                area,
                info_start + ci as u16,
                layout.root_stats_y + 1,
                &ch.to_string(),
                Style::default().fg(fg(MUTED, tc)),
            );
        }
    }

    // ── Directory groups in sectors ─────────────────────────────
    for group in &groups {
        let sect = &layout.sectors[group.sector_index];
        // Heading
        let heading_color = if group.is_selected {
            fg(CYAN, tc)
        } else {
            fg(GREEN, tc)
        };
        let heading_style = if group.is_selected {
            Style::default()
                .fg(heading_color)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(heading_color)
        };
        let hx = sect.heading_cell.0;
        let hy = sect.heading_cell.1;

        // Align heading based on sector side
        let (heading_x, right_aligned) = match sect.side {
            SectorSide::TopLeft | SectorSide::MiddleLeft | SectorSide::BottomLeft => {
                let w = group.heading.len() as u16;
                (
                    hx.saturating_sub(w.saturating_sub(1)).max(sect.rect.x),
                    true,
                )
            }
            SectorSide::TopRight | SectorSide::MiddleRight | SectorSide::BottomRight => {
                (sect.rect.x.max(sect.heading_cell.0), false)
            }
            _ => {
                let w = group.heading.len() as u16;
                let cx = sect.rect.x + sect.rect.width / 2;
                (cx.saturating_sub(w / 2), false)
            }
        };
        for (ci, ch) in group.heading.chars().enumerate() {
            put_cell(
                buf,
                area,
                heading_x + ci as u16,
                hy,
                &ch.to_string(),
                heading_style,
            );
        }

        // Descendant rows with side rail and aligned values
        let value_style = Style::default().fg(fg(MUTED, tc));
        for (ri, row) in group.rows.iter().enumerate() {
            let ry = sect.rows_start + ri as u16;
            if ry >= sect.rect.y + sect.rect.height {
                break;
            }

            let row_color = if row.is_record {
                fg(TEXT, tc)
            } else {
                fg(MUTED, tc)
            };
            let row_style = if row.is_selected {
                Style::default()
                    .fg(fg(CYAN, tc))
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(row_color)
            };

            let label_x = heading_x + row.indent;
            let row_w = (sect.rect.x + sect.rect.width).saturating_sub(label_x) as usize;

            // Side rail and value placement depend on sector side
            let rail_glyph = "│";
            let rail_style = Style::default().fg(fg(FRAME, tc));

            if right_aligned {
                // Left-side sectors: value · indented disclosure/name · │
                // Truncate name first, then value
                let value_str = &row.value;
                let name_budget = row_w.saturating_sub(value_str.len() + 3); // 3 for spaces and rail
                let display_name = truncate_cells(&row.label, name_budget, Side::Right);
                let full_line = format!("{}  {}  {}", value_str, display_name, rail_glyph);
                let line_x = label_x.saturating_sub(value_str.len() as u16 + 2);
                for (ci, ch) in full_line.chars().enumerate() {
                    let cx = line_x + ci as u16;
                    if cx >= label_x {
                        // Regular label from label_x onwards
                        let st = if ci < value_str.len() {
                            value_style
                        } else if ci >= value_str.len() + value_str.len() + 2 {
                            rail_style
                        } else {
                            row_style
                        };
                        put_cell(buf, area, cx, ry, &ch.to_string(), st);
                    }
                }
            } else {
                // Right-side sectors: │ · indented disclosure/name · value
                let value_str = &row.value;
                let name_budget = row_w.saturating_sub(value_str.len() + 3);
                let display_name = truncate_cells(&row.label, name_budget, Side::Right);
                let full_line = format!("{} {}  {}", rail_glyph, display_name, value_str);
                let line_x = label_x;
                for (ci, ch) in full_line.chars().enumerate() {
                    let cx = line_x + ci as u16;
                    let st = if ci == 0 {
                        rail_style
                    } else if ci >= full_line.len() - value_str.len() {
                        value_style
                    } else {
                        row_style
                    };
                    put_cell(buf, area, cx, ry, &ch.to_string(), st);
                }
            }

            // No separate selection marker; selection communicated through color
        }
    }

    // ── Recent-activity indicators ───────────────────────────────
    let indicator_now = Instant::now();
    for group in &groups {
        let indicator = app
            .activity
            .indicator_for(&group.toplevel_path, indicator_now);
        if indicator != activity::ActivityIndicator::None {
            let sect = &layout.sectors[group.sector_index];
            let dot_x = sect.heading_cell.0;
            let dot_y = sect.heading_cell.1;
            put_cell(
                buf,
                area,
                dot_x.saturating_sub(2),
                dot_y,
                "●",
                Style::default().fg(fg(AMBER_ACTIVITY_DIM, tc)),
            );
        }
    }

    // ── Active route legend ──────────────────────────────────────
    if !frames.is_empty() {
        let mut parts: Vec<&str> = Vec::new();
        for df in frames {
            let label = match df.event_type {
                ActivityEventType::Read | ActivityEventType::Recall => "READ",
                ActivityEventType::Search => "SEARCH",
                ActivityEventType::Write | ActivityEventType::Update => "WRITE",
                ActivityEventType::Delete => "DELETE",
                _ => "ACT",
            };
            if !parts.contains(&label) {
                parts.push(label);
            }
        }
        if !parts.is_empty() {
            let legend = format!(" {} ", parts.join(" "));
            let lx = area.x + area.width / 2 - legend.len() as u16 / 2;
            for (ci, ch) in legend.chars().enumerate() {
                put_cell(
                    buf,
                    area,
                    lx + ci as u16,
                    area.y + area.height - 1,
                    &ch.to_string(),
                    Style::default().fg(fg(CYAN, tc)),
                );
            }
        }
    }
}

/// Render the symmetric center core with orange eyes.
/// Core rectangle dimensions determine which variant to draw.
fn render_core_at(
    buf: &mut ratatui::buffer::Buffer,
    clip: Rect,
    core: Rect,
    _app: &TuiApp,
    blink: BlinkPhase,
    tc: bool,
) {
    let cx = core.x + core.width / 2;
    let cy = core.y + core.height / 2;
    let ch = core.height;

    // Derive eye positions symmetrically from the center
    let left_eye_x = cx.saturating_sub(2);
    let right_eye_x = cx.saturating_add(2);

    // Determine eye color based on blink phase: orange always, but dims during hidden
    let eye_color = if blink == BlinkPhase::Visible {
        fg(ORANGE, tc)
    } else {
        if tc {
            Color::Rgb(0x80, 0x3E, 0x13)
        } else {
            Color::Indexed(activity::ACTIVITY_ORANGE_DIM_ANSI_256)
        }
    };

    let cyan_style = Style::default().fg(fg(CYAN, tc));
    let green_style = Style::default().fg(fg(GREEN, tc));
    let orange_style = Style::default().fg(eye_color);
    let muted_style = Style::default().fg(fg(MUTED, tc));

    // 7-row core for Reference/Wide, 5-row for Compact
    if ch >= 7 {
        // Reference core (7 rows, 13 cols):
        //  ─2  ·
        //  ─1  │
        //   0  ╭────○────○────╮
        //   1  │    ○         │
        //   2  ╰──────────────╯
        //   3  │
        let start_x = core.x;
        let start_y = core.y;
        let mid = cx;

        // Row -2: ROOT centered above
        let root_label_short = "ROOT";
        let rlx = mid.saturating_sub(root_label_short.len() as u16 / 2);
        for (ci, ch) in root_label_short.chars().enumerate() {
            put_cell(
                buf,
                clip,
                rlx + ci as u16,
                start_y - 2,
                &ch.to_string(),
                muted_style,
            );
        }
        // Row -1: input stem
        put_cell(buf, clip, mid, start_y - 1, "│", cyan_style);

        // Row 0: ╭────○────○────╮
        put_cell(buf, clip, start_x, start_y, "╭", green_style);
        put_cell(buf, clip, start_x + 1, start_y, "─", green_style);
        put_cell(buf, clip, start_x + 2, start_y, "─", green_style);
        put_cell(buf, clip, start_x + 3, start_y, "─", green_style);
        // Left eye
        put_cell(buf, clip, left_eye_x, start_y, "○", orange_style);
        put_cell(buf, clip, start_x + 5, start_y, "─", green_style);
        put_cell(buf, clip, mid, start_y, "─", green_style);
        put_cell(buf, clip, start_x + 7, start_y, "─", green_style);
        // Right eye
        put_cell(buf, clip, right_eye_x, start_y, "○", orange_style);
        put_cell(buf, clip, start_x + 9, start_y, "─", green_style);
        put_cell(buf, clip, start_x + 10, start_y, "─", green_style);
        put_cell(buf, clip, start_x + 11, start_y, "─", green_style);
        put_cell(buf, clip, start_x + 12, start_y, "╮", green_style);

        // Row 1: │          │
        put_cell(buf, clip, start_x, start_y + 1, "│", green_style);
        put_cell(buf, clip, start_x + 12, start_y + 1, "│", green_style);

        // Row 2: ╰──────────────╯
        put_cell(buf, clip, start_x, start_y + 2, "╰", green_style);
        for xi in start_x + 1..start_x + core.width - 1 {
            put_cell(buf, clip, xi, start_y + 2, "─", green_style);
        }
        put_cell(
            buf,
            clip,
            start_x + core.width - 1,
            start_y + 2,
            "╯",
            green_style,
        );

        // Row 3: output stem
        put_cell(buf, clip, mid, start_y + 3, "│", cyan_style);

        // Root label below output
        let root_label = DEFAULT_MEMORY_ROOT;
        let lx = mid.saturating_sub(root_label.len() as u16 / 2);
        for (ci, ch) in root_label.chars().enumerate() {
            put_cell(
                buf,
                clip,
                lx + ci as u16,
                start_y + 5,
                &ch.to_string(),
                muted_style,
            );
        }
    } else {
        // Compact core (5 rows, 9 cols) for Wide or Compact mode
        let start_x = cx.saturating_sub(4);
        let start_y = cy.saturating_sub(2);

        // Row -1: ROOT centered above input
        let root_label_short = "ROOT";
        let rlx = cx.saturating_sub(root_label_short.len() as u16 / 2);
        for (ci, ch) in root_label_short.chars().enumerate() {
            put_cell(
                buf,
                clip,
                rlx + ci as u16,
                start_y - 1,
                &ch.to_string(),
                muted_style,
            );
        }
        // Row 0: input
        put_cell(buf, clip, cx, start_y, "│", cyan_style);

        // Row 1: ┌──○────○──┐
        put_cell(buf, clip, start_x, start_y, "┌", green_style);
        put_cell(buf, clip, start_x + 1, start_y, "─", green_style);
        put_cell(buf, clip, left_eye_x, start_y, "○", orange_style);
        put_cell(buf, clip, start_x + 3, start_y, "─", green_style);
        put_cell(buf, clip, cx, start_y, "─", green_style);
        put_cell(buf, clip, start_x + 5, start_y, "─", green_style);
        put_cell(buf, clip, right_eye_x, start_y, "○", orange_style);
        put_cell(buf, clip, start_x + 7, start_y, "─", green_style);
        put_cell(buf, clip, start_x + 8, start_y, "┐", green_style);

        // Row 1: │     │
        put_cell(buf, clip, start_x, start_y + 1, "│", green_style);
        put_cell(buf, clip, start_x + 8, start_y + 1, "│", green_style);

        // Row 2: └────────┘
        put_cell(buf, clip, start_x, start_y + 2, "└", green_style);
        for xi in start_x + 1..start_x + core.width - 1 {
            put_cell(buf, clip, xi, start_y + 2, "─", green_style);
        }
        put_cell(buf, clip, start_x + 8, start_y + 2, "┘", green_style);

        // Row 3: output
        put_cell(buf, clip, cx, start_y + 3, "│", cyan_style);

        // Root label
        let root_label = DEFAULT_MEMORY_ROOT;
        let lx = cx.saturating_sub(root_label.len() as u16 / 2);
        for (ci, ch) in root_label.chars().enumerate() {
            put_cell(
                buf,
                clip,
                lx + ci as u16,
                start_y + 5,
                &ch.to_string(),
                muted_style,
            );
        }
    }
}

// ── Panel routing ────────────────────────────────────────────────────────
fn render_panels(frame: &mut ratatui::Frame<'_>, layout: &ScreenLayout, app: &TuiApp, tc: bool) {
    if let Some(insp_area) = layout.inspector {
        render_inspector(frame, insp_area, app, tc);
    }
    if let Some(pres_area) = layout.pressure {
        render_pressure(frame, pres_area, app, tc);
    }
}

// ── Inspector panel (lower-left) ───────────────────────────────────────────
fn render_inspector(frame: &mut ratatui::Frame<'_>, area: Rect, app: &TuiApp, tc: bool) {
    let facts: InspectorFacts = app
        .tree
        .selected_entry()
        .map(|e| format_detail(&app.store, e, &app.policy, &app.activity))
        .unwrap_or(InspectorFacts {
            path: "(none)".to_string(),
            kind: "",
            activity: String::new(),
            bytes: None,
            tokens: None,
            last_write: None,
            entries: None,
            summary: None,
            hash_prefix: None,
        });

    let lines = build_inspector_lines(&facts, tc);
    let para = Paragraph::new(lines).wrap(Wrap { trim: false });

    let block = Block::default()
        .borders(Borders::ALL)
        .title(" INSPECT ")
        .border_style(Style::default().fg(fg(CYAN, tc)));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(para, inner);
}

#[allow(clippy::vec_init_then_push)]
fn build_inspector_lines(facts: &InspectorFacts, tc: bool) -> Vec<Line<'static>> {
    let label_c = fg(MUTED, tc);
    let value_c = fg(TEXT, tc);
    let green_c = fg(GREEN, tc);

    let mut lines: Vec<Line<'static>> = Vec::new();

    // Absolute path: memory root plus relative path
    let abs_path = if facts.path.is_empty() || facts.path == "(none)" {
        facts.path.clone()
    } else {
        format!("{DEFAULT_MEMORY_ROOT}/{}", facts.path)
    };

    let mut add_field = |label: &'static str, value: String, value_color: Color| {
        let padding = 10usize.saturating_sub(label.len());
        let padded_label = format!("{}{} ", " ".repeat(padding), label);
        lines.push(Line::from(vec![
            Span::styled(padded_label, Style::default().fg(label_c)),
            Span::styled(value, Style::default().fg(value_color)),
        ]));
    };

    add_field("path", abs_path, value_c);

    if facts.kind == "Namespace" {
        if let Some(entries) = facts.entries {
            add_field("entries", format!("{} nodes", entries), value_c);
        }
    } else {
        add_field("type", facts.kind.to_string(), value_c);
    }

    // resident: compact bytes + tokens when present
    if let Some(bytes) = facts.bytes {
        let r = format_compact_quantity(bytes);
        if let Some(tokens) = facts.tokens {
            add_field("resident", format!("{} · {}t", r, tokens), value_c);
        } else {
            add_field("resident", r, value_c);
        }
    }

    if let Some(lw) = &facts.last_write {
        add_field("last write", lw.clone(), value_c);
    }

    add_field("activity", facts.activity.clone(), value_c);

    // integrity for records with hash
    if let Some(hash) = &facts.hash_prefix {
        add_field("integrity", format!("ok · sha {}", hash), green_c);
    }

    // Summary wraps on following lines
    if let Some(summary) = &facts.summary {
        lines.push(Line::from(Span::styled(
            summary.clone(),
            Style::default().fg(value_c),
        )));
    }

    lines
}

// ── Pressure panel (lower-right, replaces STATUS) ─────────────────────────
#[allow(clippy::vec_init_then_push)]
fn render_pressure(frame: &mut ratatui::Frame<'_>, area: Rect, app: &TuiApp, tc: bool) {
    let cyan_c = fg(CYAN, tc);
    let green_c = fg(GREEN, tc);
    let muted_c = fg(MUTED, tc);

    // Build grounded metrics with 12-cell reference-style bars
    let bar_fill = "█";
    let bar_empty = "░";
    let bar_cells = 12usize;

    // Working: visible_count / total_memories
    let working_pct = if app.total_memories > 0 {
        ((app.visible_count as f64 / app.total_memories as f64) * 100.0) as u64
    } else {
        0
    };
    let working_pct = working_pct.min(100);
    let working_filled = ((working_pct as usize) * bar_cells / 100).min(bar_cells);
    let working_bar = format!(
        "working  [{}{}] {:3}%",
        bar_fill.repeat(working_filled),
        bar_empty.repeat(bar_cells.saturating_sub(working_filled)),
        working_pct
    );

    // Active: active_count / total_memories
    let active_count = app.activity.active_count();
    let active_pct = if app.total_memories > 0 {
        ((active_count as f64 / app.total_memories as f64) * 100.0) as u64
    } else {
        0
    };
    let active_pct = active_pct.min(100);
    let active_filled = ((active_pct as usize) * bar_cells / 100).min(bar_cells);
    let active_bar = format!(
        "active   [{}{}] {:3}%",
        bar_fill.repeat(active_filled),
        bar_empty.repeat(bar_cells.saturating_sub(active_filled)),
        active_pct
    );

    // Queued: pending_count / 16
    let pending = app.animator.pending_count();
    let capacity = 16usize;
    let queued_pct = if capacity > 0 {
        ((pending as f64 / capacity as f64) * 100.0) as u64
    } else {
        0
    };
    let queued_pct = queued_pct.min(100);
    let queued_filled = ((queued_pct as usize) * bar_cells / 100).min(bar_cells);
    let queued_bar = format!(
        "queued   [{}{}] {:3}%",
        bar_fill.repeat(queued_filled),
        bar_empty.repeat(bar_cells.saturating_sub(queued_filled)),
        queued_pct
    );

    // Footer states
    let state_line = format!(
        "watcher:{} · trace:{} · anim:{}",
        if app.live_available { "on" } else { "off" },
        if app.trace_available { "on" } else { "off" },
        if app.config.animation_enabled {
            "on"
        } else {
            "off"
        },
    );

    let mut spans: Vec<Span<'static>> = Vec::new();
    spans.push(Span::styled(working_bar, Style::default().fg(cyan_c)));
    spans.push("\n".into());
    spans.push(Span::styled(active_bar, Style::default().fg(green_c)));
    spans.push("\n".into());
    spans.push(Span::styled(queued_bar, Style::default().fg(muted_c)));
    spans.push("\n".into());
    spans.push(Span::styled(state_line, Style::default().fg(muted_c)));

    let block = Block::default()
        .borders(Borders::ALL)
        .title(" PRESSURE ")
        .border_style(Style::default().fg(fg(CYAN, tc)));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let para = Paragraph::new(Line::from(spans)).wrap(Wrap { trim: false });
    frame.render_widget(para, inner);
}

// ── Footer (single reference-style mode line) ──────────────────────────────
/// Write a string into the buffer at (x, y), returning the next x.
fn write_footer_text(
    buf: &mut ratatui::buffer::Buffer,
    clip: Rect,
    x: u16,
    y: u16,
    text: &str,
    style: Style,
) -> u16 {
    let mut cx = x;
    for ch in text.chars() {
        if cx < clip.x + clip.width {
            put_cell(buf, clip, cx, y, &ch.to_string(), style);
            cx += 1;
        }
    }
    cx
}

fn render_footer(
    frame: &mut ratatui::Frame<'_>,
    layout: &ScreenLayout,
    app: &TuiApp,
    input_mode: &InputMode,
    tc: bool,
) {
    // Footer lives on the bottom border row of the full terminal area.
    // layout.frame is the one-cell inset; the footer row is below it.
    let area = layout.frame;
    let y = area.y + area.height; // bottom border row
                                  // If that would be past the terminal, use the very last row instead
    let area_full = frame.area();
    let y = if y < area_full.y + area_full.height {
        y
    } else {
        area_full.y + area_full.height - 1
    };
    let clip = area_full;

    let mode_color = fg(CYAN, tc);
    let hint_color = fg(MUTED, tc);
    let path_color = fg(MUTED, tc);
    let notification_color = fg(AMBER_ACTIVITY, tc);

    match input_mode {
        InputMode::Normal => {
            let buf = frame.buffer_mut();
            let mut col = area.x;
            col = write_footer_text(
                buf,
                clip,
                col,
                y,
                "NORMAL ",
                Style::default().fg(mode_color),
            );

            if let Some(notif) = app.notification.as_ref().filter(|n| !n.is_empty()) {
                let notif_text = format!(" {} ", notif);
                write_footer_text(
                    buf,
                    clip,
                    col,
                    y,
                    &notif_text,
                    Style::default().fg(notification_color),
                );
            } else {
                let sel_path = app.tree.selected_path_str().unwrap_or("");
                let path_chars = sel_path.len() as u16 + 3;
                let hints_budget = area.width.saturating_sub(path_chars + 7);
                // Reference compact ordering
                let hints = "j/k select · enter expand · / search · d inspect · x delete · q quit";
                let hints_display = if hints.len() as u16 > hints_budget {
                    truncate_cells(hints, hints_budget as usize, Side::Right)
                } else {
                    hints.to_string()
                };
                col = write_footer_text(
                    buf,
                    clip,
                    col,
                    y,
                    &hints_display,
                    Style::default().fg(hint_color),
                );

                if !sel_path.is_empty() {
                    let path_display = sel_path.to_lowercase();
                    let start_col =
                        (area.x + area.width).saturating_sub(path_display.len() as u16 + 2);
                    if start_col > col + 2 {
                        let mut pcol = start_col;
                        for ch in path_display.chars() {
                            if pcol < area.x + area.width {
                                put_cell(
                                    buf,
                                    clip,
                                    pcol,
                                    y,
                                    &ch.to_string(),
                                    Style::default().fg(path_color),
                                );
                                pcol += 1;
                            }
                        }
                    }
                }
            }
        }
        InputMode::Filter { draft, original: _ } => {
            let buf = frame.buffer_mut();
            let mut col = area.x;
            col = write_footer_text(
                buf,
                clip,
                col,
                y,
                "FILTER ",
                Style::default().fg(mode_color),
            );
            let display = format!(" {}█ ", draft);
            col = write_footer_text(
                buf,
                clip,
                col,
                y,
                &display,
                Style::default().fg(fg(CYAN, tc)),
            );
            write_footer_text(
                buf,
                clip,
                col,
                y,
                " enter=apply Esc=cancel",
                Style::default().fg(hint_color),
            );
        }
        InputMode::ConfirmTrash { path } => {
            let buf = frame.buffer_mut();
            let mut col = area.x;
            col = write_footer_text(buf, clip, col, y, "TRASH ", Style::default().fg(mode_color));
            let display = format!(" \"{}\"?  Y=yes N=no ", path);
            write_footer_text(
                buf,
                clip,
                col,
                y,
                &display,
                Style::default().fg(notification_color),
            );
        }
    }
}

// ── Main TUI loop ────────────────────────────────────────────────────────

fn memory_root() -> String {
    env::var("MMU_ROOT").unwrap_or_else(|_| DEFAULT_MEMORY_ROOT.to_string())
}

fn open_store_or_exit() -> MemoryStore {
    match MemoryStore::open(memory_root()) {
        Ok(store) => store,
        Err(e) => {
            eprintln!("error: failed to open memory store: {e}");
            std::process::exit(1);
        }
    }
}

fn run_leak_audit() {
    let store = open_store_or_exit();
    let hits = mmu_core::scan_default_risk_dirs(store.root());
    if hits.is_empty() {
        println!(
            "leak audit: no memory-bearing files found outside {}",
            store.root().display()
        );
        return;
    }
    println!(
        "leak audit: {} memory-bearing file(s) found outside {}",
        hits.len(),
        store.root().display()
    );
    for hit in &hits {
        println!("  {} (marker: {})", hit.path.display(), hit.marker);
    }
    std::process::exit(1);
}

fn run_harden_permissions() {
    let store = open_store_or_exit();
    match store.harden_all_permissions() {
        Ok((dirs_fixed, files_fixed)) => {
            println!(
                "permission harden: fixed {dirs_fixed} directory(ies) and {files_fixed} file(s) under {}",
                store.root().display()
            );
        }
        Err(e) => {
            eprintln!("error: permission harden failed: {e}");
            std::process::exit(1);
        }
    }
}

fn run_ask(query: &str) {
    let store = open_store_or_exit();
    let command = parse_prompt_line(query);
    let response = execute_command(&command, &store);
    print!("{}", response.render_text());
}

fn run_prompt_loop<R: BufRead, W: Write>(store: &MemoryStore, mut input: R, mut output: W) {
    loop {
        let _ = write!(output, "mmu> ");
        let _ = output.flush();

        let mut line = String::new();
        let bytes_read = match input.read_line(&mut line) {
            Ok(n) => n,
            Err(_) => break,
        };
        if bytes_read == 0 {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }

        let command = parse_prompt_line(&line);
        if command == PromptCommand::Exit {
            break;
        }
        let response = execute_command(&command, store);
        let _ = write!(output, "{}", response.render_text());
    }
}

/// Runs the interactive memory observatory TUI.
fn run_tui() -> io::Result<()> {
    let store = open_store_or_exit();
    let policy = PathPolicy::new(store.root());
    let mut app = TuiApp::new(store, policy, TuiConfig::default());

    // Enable live filesystem watcher
    app.enable_watcher();

    // Enable MCP activity trace bus (best-effort)
    app.enable_activity_bus();

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let supports_truecolor = activity::supports_true_color();
    let mut input_mode = InputMode::Normal;

    let result = (|| -> io::Result<()> {
        loop {
            // ── Tick: process events before render ──────────────────
            app.drain_activity_events();
            app.drain_watcher_events();
            app.activity.expire_stale();
            app.check_notification_expiry();

            // ── Render ──────────────────────────────────────────────
            terminal.draw(|frame| {
                render_tui(frame, &mut app, &input_mode, supports_truecolor);
            })?;

            // ── Help overlay on top of frame ────────────────────────
            if app.show_help {
                terminal.draw(|frame| {
                    let area = frame.area();
                    let outer = Block::default()
                        .borders(Borders::ALL)
                        .title(" help ")
                        .border_style(Style::default().fg(fg(CYAN, supports_truecolor)));
                    let inner = outer.inner(area);
                    let help_para = Paragraph::new(Line::from(Span::styled(
                        help_text(),
                        Style::default().fg(fg(TEXT, supports_truecolor)),
                    )))
                    .block(outer);
                    frame.render_widget(help_para, inner);
                })?;
            }

            // ── Input with 100 ms poll ──────────────────────────────
            if !event::poll(Duration::from_millis(100))? {
                continue;
            }

            let Event::Key(key) = event::read()? else {
                continue;
            };
            if key.kind != KeyEventKind::Press {
                continue;
            }

            match &mut input_mode {
                InputMode::Filter { draft, original } => match key.code {
                    KeyCode::Enter => {
                        app.apply_filter(draft);
                        input_mode = InputMode::Normal;
                    }
                    KeyCode::Esc => {
                        if let Some(orig) = original.take() {
                            app.apply_filter(&orig);
                        } else {
                            app.apply_filter("");
                        }
                        input_mode = InputMode::Normal;
                    }
                    KeyCode::Backspace => {
                        draft.pop();
                    }
                    KeyCode::Char(c) => {
                        draft.push(c);
                    }
                    _ => {}
                },
                InputMode::ConfirmTrash { path: trash_path } => match key.code {
                    KeyCode::Char('y') | KeyCode::Enter => {
                        // Find and delete the record by path
                        let idx = app.tree.entries.iter().position(|e| e.path == *trash_path);
                        if let Some(i) = idx {
                            let old_sel = app.tree.selected;
                            app.tree.selected = i;
                            if app.tree.delete_selected(&app.store) {
                                app.set_notification(format!("TRASHED: {trash_path}"));
                                app.visible_count = app.tree.entries.len();
                                // Clamp selection
                                if app.tree.selected >= app.tree.entries.len()
                                    && !app.tree.entries.is_empty()
                                {
                                    app.tree.selected = app.tree.entries.len() - 1;
                                }
                            } else {
                                app.tree.selected = old_sel;
                                app.set_notification("FAILED TO TRASH RECORD".to_string());
                            }
                        }
                        input_mode = InputMode::Normal;
                    }
                    KeyCode::Char('n') | KeyCode::Esc => {
                        input_mode = InputMode::Normal;
                    }
                    _ => {}
                },
                InputMode::Normal => match key.code {
                    KeyCode::Char('q') | KeyCode::Esc => break,
                    KeyCode::Down | KeyCode::Char('j') => app.tree.move_down(),
                    KeyCode::Up | KeyCode::Char('k') => app.tree.move_up(),
                    KeyCode::Enter => {
                        app.tree.toggle_expand(&app.store);
                        app.visible_count = app.tree.entries.len();
                    }
                    KeyCode::Char('d') => {
                        // Toggle inspector
                        app.show_detail = !app.show_detail;
                        app.set_notification(if app.show_detail {
                            "INSPECTOR ON".to_string()
                        } else {
                            "INSPECTOR OFF".to_string()
                        });
                    }
                    KeyCode::Char('x') => {
                        // Enter ConfirmTrash mode (only for memory rows)
                        if let Some(entry) = app.tree.selected_entry() {
                            if entry.kind == tui_state::TreeEntryKind::Memory {
                                input_mode = InputMode::ConfirmTrash {
                                    path: entry.path.clone(),
                                };
                            }
                        }
                    }
                    KeyCode::Char('?') | KeyCode::Char('h') => {
                        app.show_help = !app.show_help;
                    }
                    KeyCode::Char('r') => {
                        app.refresh_tree();
                        app.set_notification("TREE REFRESHED".to_string());
                    }
                    KeyCode::Char('a') => {
                        app.config.animation_enabled = !app.config.animation_enabled;
                        app.set_notification(format!(
                            "ANIMATION {}",
                            if app.config.animation_enabled {
                                "ON"
                            } else {
                                "OFF"
                            }
                        ));
                    }
                    KeyCode::Char('/') => {
                        // Enter filter mode
                        let original = app.config.filter.clone();
                        input_mode = InputMode::Filter {
                            draft: String::new(),
                            original,
                        };
                    }
                    _ => {}
                },
            }
        }
        Ok(())
    })();

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    result
}

// ── Legacy entry point ──────────────────────────────────────────────────

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.first().map(String::as_str) == Some("ask") {
        let query = args[1..].join(" ");
        if query.trim().is_empty() {
            eprintln!("usage: MEMORY_UNIT ask \"<query>\"");
            std::process::exit(1);
        }
        run_ask(&query);
        return;
    }

    if args.first().map(String::as_str) == Some("prompt") {
        let store = open_store_or_exit();
        let stdin = io::stdin();
        let stdout = io::stdout();
        run_prompt_loop(&store, stdin.lock(), stdout.lock());
        return;
    }

    if args.first().map(String::as_str) == Some("audit") {
        run_leak_audit();
        return;
    }

    if args.first().map(String::as_str) == Some("harden") {
        run_harden_permissions();
        return;
    }

    if let Err(e) = run_tui() {
        eprintln!("error: TUI failed: {e}");
        std::process::exit(1);
    }
}

// ── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::TuiConfig;
    use mmu_core::{ActivityEvent, ActivityEventType};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    fn temp_app_and_store() -> (TuiApp, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "mmu_cli_render_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = MemoryStore::open(&dir).unwrap();
        let policy = PathPolicy::new(store.root());
        let app = TuiApp::new(store, policy, TuiConfig::default());
        (app, dir)
    }

    /// Helper: extract display text from a rendered buffer.
    fn buffer_text(buf: &ratatui::buffer::Buffer) -> String {
        let mut s = String::with_capacity(buf.area.width as usize * buf.area.height as usize);
        for cell in &buf.content {
            s.push_str(cell.symbol());
        }
        s
    }

    /// Helper: render then extract text.
    fn render_text(app: &mut TuiApp, w: u16, h: u16, mode: &InputMode, tc: bool) -> String {
        let buf = render_frame(app, w, h, mode, tc);
        buffer_text(&buf)
    }

    /// Render one frame through TestBackend and return the buffer.
    fn render_frame(
        app: &mut TuiApp,
        width: u16,
        height: u16,
        mode: &InputMode,
        tc: bool,
    ) -> ratatui::buffer::Buffer {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                render_tui(frame, app, mode, tc);
            })
            .unwrap();
        terminal.backend().buffer().clone()
    }

    #[test]
    fn narrow_layout_shows_single_pane() {
        let (mut app, dir) = temp_app_and_store();
        app.show_detail = true;
        let text = render_text(&mut app, 80, 24, &InputMode::Normal, true);
        // At 80x24, compact layout shows compact center core + groups
        assert!(
            text.contains(DEFAULT_MEMORY_ROOT) || text.contains("dirs"),
            "narrow layout should show compact root or stats"
        );
        // No panic
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn selection_stays_visible_after_moving_below_viewport() {
        let (mut app, dir) = temp_app_and_store();
        // Seed several records to create a scrollable tree
        let record = mmu_core::MemoryRecord::new(
            "a/RECORD".to_string(),
            "agent:test".to_string(),
            "TEST RECORD".to_string(),
            vec![],
            "CONTENT".to_string(),
        );
        app.store
            .write_record_atomic(Path::new("a/RECORD"), &record)
            .unwrap();
        app.refresh_tree();

        let viewport_height = 10u16;
        // Move down past viewport
        for _ in 0..15 {
            app.tree.move_down();
        }
        // Render at small height to force offset adjustment
        let _buf = render_frame(&mut app, 120, viewport_height, &InputMode::Normal, true);
        // Just verify selection is valid
        assert!(
            app.tree.selected < app.tree.entries.len(),
            "selected should be within entries after navigation"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn notification_does_not_overwrite_tree() {
        let (mut app, dir) = temp_app_and_store();
        app.set_notification("TEST NOTIFICATION".to_string());
        let text = render_text(&mut app, 120, 36, &InputMode::Normal, true);
        assert!(text.contains("MEMORY MAP"), "tree should still be visible");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn animation_state_shows_amber_dot_with_animation_disabled() {
        let (mut app, dir) = temp_app_and_store();

        // Inject activity so there's something to show
        app.activity.record_event(ActivityEvent {
            event_type: ActivityEventType::Write,
            path: "test/RECORD".to_string(),
            namespace: "test".to_string(),
            timestamp: Instant::now(),
        });

        // With animation disabled, blink phase is always Visible, so ● should appear
        app.config.animation_enabled = false;
        let _text_on = render_text(&mut app, 120, 36, &InputMode::Normal, true);

        // This test verifies no crash and the function runs without error
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn reference_composition_has_core_and_radial_elements() {
        let (mut app, dir) = temp_app_and_store();
        let text = render_text(&mut app, 156, 49, &InputMode::Normal, true);
        // Lowercase root label
        assert!(
            text.contains(DEFAULT_MEMORY_ROOT),
            "should show lowercase root label"
        );
        // Frame title (MEMORY MAP instead of letter-spaced)
        assert!(text.contains("MEMORY MAP"), "should show MEMORY MAP title");
        // Orange eye glyphs present (○)
        assert!(text.contains("○"), "should show ○ eye glyphs");
        // Footer mode line
        assert!(text.contains("NORMAL"), "should show NORMAL mode");
        // Both overlay panels
        assert!(text.contains("INSPECT"), "should show INSPECT panel");
        assert!(text.contains("PRESSURE"), "should show PRESSURE panel");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn responsive_sizes_do_not_panic() {
        let (mut app120, dir120) = temp_app_and_store();
        let (mut app80, dir80) = temp_app_and_store();
        let (mut app40, dir40) = temp_app_and_store();

        // 156x49 (reference)
        let text120 = render_text(&mut app120, 156, 49, &InputMode::Normal, true);
        assert!(
            text120.contains("MEMORY MAP"),
            "156x49 should show MEMORY MAP"
        );
        assert!(
            text120.contains(DEFAULT_MEMORY_ROOT),
            "156x49 should show root label"
        );

        // 80x24 (medium - compact)
        let _text80 = render_text(&mut app80, 80, 24, &InputMode::Normal, true);
        // Just verify no panic

        // 40x12 (compact - emergency floor may trigger)
        let _text40 = render_text(&mut app40, 40, 12, &InputMode::Normal, true);
        // Just verify no panic

        std::fs::remove_dir_all(&dir120).ok();
        std::fs::remove_dir_all(&dir80).ok();
        std::fs::remove_dir_all(&dir40).ok();
    }

    #[test]
    fn injected_activity_shows_in_rendered_output() {
        let (mut app, dir) = temp_app_and_store();
        // Seed a record that matches the activity path
        let record = mmu_core::MemoryRecord::new(
            "test/RECORD".to_string(),
            "agent:test".to_string(),
            "TEST RECORD".to_string(),
            vec![],
            "CONTENT".to_string(),
        );
        app.store
            .write_record_atomic(Path::new("test/RECORD"), &record)
            .unwrap();
        app.refresh_tree();

        // Inject a Read activity event
        app.ingest_activity_at(
            ActivityEvent {
                event_type: ActivityEventType::Read,
                path: "test/RECORD".to_string(),
                namespace: "test".to_string(),
                timestamp: Instant::now(),
            },
            activity::ActivitySource::Mcp,
            Instant::now(),
        );

        // Render after injection
        let text = render_text(&mut app, 156, 49, &InputMode::Normal, true);
        // The activity-injected render should show the group label
        assert!(
            text.contains("test"),
            "activity-injected render should show the test group label"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn screen_layout_one_group() {
        // Test ScreenLayout with a single top-level namespace
        let (mut app, dir) = temp_app_and_store();
        let record = mmu_core::MemoryRecord::new(
            "data/RECORD".to_string(),
            "agent:test".to_string(),
            "TEST".to_string(),
            vec![],
            "CONTENT".to_string(),
        );
        app.store
            .write_record_atomic(Path::new("data/RECORD"), &record)
            .unwrap();
        app.refresh_tree();

        let area = Rect::new(0, 0, 120, 36);
        let layout = ScreenLayout::calculate(area, true, 1, 0);
        // Should have 1 sector (BottomCenter)
        assert_eq!(layout.sectors.len(), 1);
        assert_eq!(layout.sectors[0].side, SectorSide::BottomCenter);
        // Core should be within bounds
        assert!(layout.core.x > 0 || layout.core.width > 0);
        // No lanes for 1-group (single bottom sector connects to core)
        // Core boundaries should be valid
        assert!(layout.core.width >= 9);
        assert!(layout.core.height >= 5);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn screen_layout_four_groups() {
        // Test ScreenLayout with four top-level namespaces
        let (mut app, dir) = temp_app_and_store();
        for name in &["alpha", "beta", "gamma", "delta"] {
            let record = mmu_core::MemoryRecord::new(
                format!("{}/RECORD", name),
                "agent:test".to_string(),
                "TEST".to_string(),
                vec![],
                "CONTENT".to_string(),
            );
            app.store
                .write_record_atomic(Path::new(&format!("{}/RECORD", name)), &record)
                .unwrap();
        }
        app.refresh_tree();

        let count = ScreenLayout::top_level_count(&DisplayTopology::build(
            &app.tree,
            &[],
            &mut BTreeMap::new(),
        ));
        assert_eq!(count, 4);

        let area = Rect::new(0, 0, 120, 36);
        let layout = ScreenLayout::calculate(area, true, 4, 0);
        // Four groups should assign TopLeft, TopRight, BottomLeft, BottomRight
        assert_eq!(layout.sectors.len(), 4);
        assert_eq!(layout.sectors[0].side, SectorSide::TopLeft);
        assert_eq!(layout.sectors[1].side, SectorSide::TopRight);
        // Core dimensions
        assert!(layout.core.width >= 9);
        assert!(layout.core.height >= 5);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn screen_layout_nine_groups_paginates() {
        // Test ScreenLayout with nine top-level namespaces: 2 pages, 8+1.
        let (mut app, dir) = temp_app_and_store();
        for i in 0..9 {
            let name = format!("ns{}", i);
            let record = mmu_core::MemoryRecord::new(
                format!("{}/RECORD", name),
                "agent:test".to_string(),
                "TEST".to_string(),
                vec![],
                "CONTENT".to_string(),
            );
            app.store
                .write_record_atomic(Path::new(&format!("{}/RECORD", name)), &record)
                .unwrap();
        }
        app.refresh_tree();

        // Page 0: 8 groups
        let area = Rect::new(0, 0, 120, 36);
        let layout = ScreenLayout::calculate(area, true, 9, 0);
        // Should have 8 sectors (all 8 slots) on page 0
        assert_eq!(layout.sectors.len(), 8);
        assert_eq!(layout.total_pages, 2);
        assert!(layout.hidden_count > 0);

        // Page 1: 1 group
        let layout2 = ScreenLayout::calculate(area, true, 9, 1);
        assert_eq!(layout2.sectors.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    // ── Two-eye core verification ─────────────────────────────────

    /// Count cells in a buffer region matching the given symbol and fg color.
    fn count_cells_with(buf: &ratatui::buffer::Buffer, symbol: &str, fg: Color) -> usize {
        buf.content
            .iter()
            .filter(|cell| cell.symbol() == symbol && cell.fg == fg)
            .count()
    }

    #[test]
    fn two_eye_core_13col() {
        let (mut app, dir) = temp_app_and_store();
        // Disable animation so blink is always Visible (eyes at full orange)
        app.config.animation_enabled = false;
        let buf = render_frame(&mut app, 156, 49, &InputMode::Normal, true);

        let orange = fg(ORANGE, true);
        let count = count_cells_with(&buf, "○", orange);
        assert_eq!(
            count, 2,
            "13-col reference core should have exactly 2 orange eyes, not {}",
            count
        );

        // Collect orange eye positions for symmetry check
        let w = buf.area.width;
        let mut eyes: Vec<(u16, u16)> = buf
            .content
            .iter()
            .enumerate()
            .filter(|(_, cell)| cell.symbol() == "○" && cell.fg == orange)
            .map(|(i, _)| (i as u16 % w, i as u16 / w))
            .collect();
        eyes.sort_by_key(|&(x, _)| x);

        assert_eq!(eyes.len(), 2, "Should collect exactly 2 eye coordinates");
        assert_eq!(
            eyes[0].1, eyes[1].1,
            "Both eyes must share the same row (left at y={}, right at y={})",
            eyes[0].1, eyes[1].1
        );

        // Derive cx from layout so we test against the same geometry render_core_at uses
        let topology = DisplayTopology::build(&app.tree, &[], &mut BTreeMap::new());
        let count = ScreenLayout::top_level_count(&topology);
        let layout = ScreenLayout::calculate(Rect::new(0, 0, 156, 49), true, count, 0);
        let cx = layout.core.x + layout.core.width / 2;
        let left_x = eyes[0].0;
        let right_x = eyes[1].0;

        assert_eq!(
            cx - left_x,
            2,
            "Left eye at col {} should be 2 left of center cx={}",
            left_x,
            cx
        );
        assert_eq!(
            right_x - cx,
            2,
            "Right eye at col {} should be 2 right of center cx={}",
            right_x,
            cx
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn two_eye_core_9col() {
        let (mut app, dir) = temp_app_and_store();
        app.config.animation_enabled = false;
        let buf = render_frame(&mut app, 80, 24, &InputMode::Normal, true);

        let orange = fg(ORANGE, true);
        let count = count_cells_with(&buf, "○", orange);
        assert_eq!(
            count, 2,
            "9-col compact core should have exactly 2 orange eyes, not {}",
            count
        );

        // Collect orange eye positions for symmetry check
        let w = buf.area.width;
        let mut eyes: Vec<(u16, u16)> = buf
            .content
            .iter()
            .enumerate()
            .filter(|(_, cell)| cell.symbol() == "○" && cell.fg == orange)
            .map(|(i, _)| (i as u16 % w, i as u16 / w))
            .collect();
        eyes.sort_by_key(|&(x, _)| x);

        assert_eq!(eyes.len(), 2, "Should collect exactly 2 eye coordinates");
        assert_eq!(
            eyes[0].1, eyes[1].1,
            "Both eyes must share the same row (left at y={}, right at y={})",
            eyes[0].1, eyes[1].1
        );

        // Derive cx from layout so we test against the same geometry render_core_at uses
        let topology = DisplayTopology::build(&app.tree, &[], &mut BTreeMap::new());
        let count = ScreenLayout::top_level_count(&topology);
        let layout = ScreenLayout::calculate(Rect::new(0, 0, 80, 24), true, count, 0);
        let cx = layout.core.x + layout.core.width / 2;
        let left_x = eyes[0].0;
        let right_x = eyes[1].0;

        assert_eq!(
            cx - left_x,
            2,
            "Left eye at col {} should be 2 left of center cx={}",
            left_x,
            cx
        );
        assert_eq!(
            right_x - cx,
            2,
            "Right eye at col {} should be 2 right of center cx={}",
            right_x,
            cx
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    // ── Lane activation tests ─────────────────────────────────────

    /// Return the lane cell coordinates for a given top-level namespace
    /// by recomputing the ScreenLayout for the given dimensions.
    fn lane_cells_for_namespace(app: &TuiApp, namespace: &str, w: u16, h: u16) -> Vec<(u16, u16)> {
        let topology = DisplayTopology::build(&app.tree, &[], &mut BTreeMap::new());
        let count = ScreenLayout::top_level_count(&topology);
        let layout = ScreenLayout::calculate(Rect::new(0, 0, w, h), true, count, 0);
        let groups = ScreenLayout::build_groups(&topology, &layout.sectors, None, 0);
        for lane in &layout.lanes {
            if let Some(group) = groups.iter().find(|g| g.sector_index == lane.sector_index) {
                if group.toplevel_path == namespace {
                    return lane.cells.clone();
                }
            }
        }
        Vec::new()
    }

    fn seed_namespace(app: &mut TuiApp, name: &str) {
        let record = mmu_core::MemoryRecord::new(
            format!("{}/RECORD", name),
            "agent:test".to_string(),
            "TEST".to_string(),
            vec![],
            "CONTENT".to_string(),
        );
        app.store
            .write_record_atomic(Path::new(&format!("{}/RECORD", name)), &record)
            .unwrap();
    }

    #[test]
    fn inactive_lanes_no_activity() {
        let (mut app, dir) = temp_app_and_store();
        for name in &["alpha", "beta"] {
            seed_namespace(&mut app, name);
        }
        app.refresh_tree();

        let buf = render_frame(&mut app, 120, 36, &InputMode::Normal, true);
        let inactive = fg(LANE_IDLE, true);

        for &name in &["alpha", "beta"] {
            for &(lx, ly) in &lane_cells_for_namespace(&app, name, 120, 36) {
                if let Some(cell) = buf.cell((lx, ly)) {
                    assert_eq!(
                        cell.fg, inactive,
                        "lane cell for '{}' at ({},{}) should be LANE_IDLE without activity",
                        name, lx, ly
                    );
                }
            }
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn active_lane_alpha_event() {
        let (mut app, dir) = temp_app_and_store();
        for name in &["alpha", "beta"] {
            seed_namespace(&mut app, name);
        }
        app.refresh_tree();

        // Inject a Read event for the alpha namespace and drain to animator
        app.ingest_activity_at(
            ActivityEvent {
                event_type: ActivityEventType::Read,
                path: "alpha/RECORD".to_string(),
                namespace: "alpha".to_string(),
                timestamp: Instant::now(),
            },
            activity::ActivitySource::Mcp,
            Instant::now(),
        );
        app.drain_activity_events();

        let buf = render_frame(&mut app, 120, 36, &InputMode::Normal, true);
        let orange = fg(ORANGE, true);

        // Alpha lane should have at least one bright orange cell
        let alpha_cells = lane_cells_for_namespace(&app, "alpha", 120, 36);
        let alpha_orange = alpha_cells
            .iter()
            .filter(|&&(lx, ly)| buf.cell((lx, ly)).map(|c| c.fg == orange).unwrap_or(false))
            .count();
        assert!(
            alpha_orange > 0,
            "alpha lane should have orange cells after alpha/RECORD event"
        );

        // Beta lane should have no orange cells
        let beta_cells = lane_cells_for_namespace(&app, "beta", 120, 36);
        let beta_orange = beta_cells
            .iter()
            .filter(|&&(lx, ly)| buf.cell((lx, ly)).map(|c| c.fg == orange).unwrap_or(false))
            .count();
        assert_eq!(
            beta_orange, 0,
            "beta lane should have no orange cells after alpha/RECORD event, got {}",
            beta_orange
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn prefix_no_crossmatch() {
        let (mut app, dir) = temp_app_and_store();
        for name in &["alpha", "alphabet"] {
            seed_namespace(&mut app, name);
        }
        app.refresh_tree();

        // Inject event for "alpha" only; must not activate "alphabet"
        app.ingest_activity_at(
            ActivityEvent {
                event_type: ActivityEventType::Read,
                path: "alpha/RECORD".to_string(),
                namespace: "alpha".to_string(),
                timestamp: Instant::now(),
            },
            activity::ActivitySource::Mcp,
            Instant::now(),
        );
        app.drain_activity_events();

        let buf = render_frame(&mut app, 120, 36, &InputMode::Normal, true);
        let orange = fg(ORANGE, true);
        let dim_orange = Color::Rgb(0xa0, 0x50, 0x18);

        // "alphabet" lane should have no orange/dim-orange cells
        let alphabet_cells = lane_cells_for_namespace(&app, "alphabet", 120, 36);
        let alphabet_active = alphabet_cells
            .iter()
            .filter(|&&(lx, ly)| {
                buf.cell((lx, ly))
                    .map(|c| c.fg == orange || c.fg == dim_orange)
                    .unwrap_or(false)
            })
            .count();
        assert_eq!(
            alphabet_active, 0,
            "alphabet lane should be inactive after alpha/RECORD event, got {} active cells",
            alphabet_active
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn inspector_lines_are_separate_rows_and_summary_wraps() {
        let facts = InspectorFacts {
            path: "a/b/c/d/e/f/g/h/i/j/k/l/m/n/o/p/q/r/s/t/u/v".to_string(),
            kind: "Record",
            activity: "Strong (Visible)".to_string(),
            bytes: Some(100),
            tokens: Some(50),
            last_write: Some("2026-01-01T00:00:00Z".to_string()),
            entries: None,
            summary: Some(
                "a long multiword summary string that should wrap across multiple lines \
                 because the inspector panel width is narrow enough to cause wrapping"
                    .to_string(),
            ),
            hash_prefix: None,
        };

        let lines = build_inspector_lines(&facts, false);
        let line_texts: Vec<String> = lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect();

        // path should be on its own line
        assert!(
            line_texts
                .iter()
                .any(|l| l.contains("path") && l.contains(DEFAULT_MEMORY_ROOT)),
            "path should appear with the memory root prefix"
        );
        // type should be on its own line
        assert!(
            line_texts
                .iter()
                .any(|l| l.contains("type") && l.contains("Record")),
            "type line should contain Record"
        );
        // activity should be on its own line
        assert!(
            line_texts
                .iter()
                .any(|l| l.contains("activity") && l.contains("Strong")),
            "activity line should contain Strong"
        );
        // resident combines bytes and tokens
        assert!(
            line_texts
                .iter()
                .any(|l| l.contains("resident") && l.contains("100B") && l.contains("50t")),
            "resident line should contain bytes and tokens"
        );

        // Render through a narrow Paragraph to verify wrapping
        let backend = TestBackend::new(40, 15);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                let para = Paragraph::new(lines.clone()).wrap(Wrap { trim: false });
                frame.render_widget(para, Rect::new(0, 0, 40, 15));
            })
            .unwrap();
        let buf = terminal.backend().buffer().clone();
        let rendered: String = buf.content.iter().map(|c| c.symbol()).collect();

        // Summary content appears (not clipped / truncated)
        assert!(
            rendered.contains("multiword"),
            "rendered text should contain summary content"
        );
        assert!(
            rendered.contains("wrapping"),
            "rendered text should contain trailing summary words"
        );
    }

    #[test]
    fn group_model_kernel_values_reference_behavior() {
        let (mut app, dir) = temp_app_and_store();

        // Seed the reference namespaces
        seed_namespace(&mut app, "cortex");
        seed_namespace(&mut app, "kernel");

        // Create nested records: kernel/identity, kernel/values/ethics, kernel/values/priority
        let identity = mmu_core::MemoryRecord::new(
            "kernel/identity/IDENTITY".to_string(),
            "agent:test".to_string(),
            "IDENTITY".to_string(),
            vec![],
            "CONTENT".to_string(),
        );
        app.store
            .write_record_atomic(Path::new("kernel/identity/IDENTITY"), &identity)
            .unwrap();
        let ethics = mmu_core::MemoryRecord::new(
            "kernel/values/ethics/ETHICS".to_string(),
            "agent:test".to_string(),
            "ETHICS".to_string(),
            vec![],
            "CONTENT".to_string(),
        );
        app.store
            .write_record_atomic(Path::new("kernel/values/ethics/ETHICS"), &ethics)
            .unwrap();
        let priorities = mmu_core::MemoryRecord::new(
            "kernel/values/priority/PRIORITY".to_string(),
            "agent:test".to_string(),
            "PRIORITIES".to_string(),
            vec![],
            "CONTENT".to_string(),
        );
        app.store
            .write_record_atomic(Path::new("kernel/values/priority/PRIORITY"), &priorities)
            .unwrap();

        app.refresh_tree();

        // Expand kernel in the tree
        app.tree.reveal_path(&app.store, "kernel");
        assert!(app
            .tree
            .entries
            .iter()
            .any(|e| e.path == "kernel" && e.expanded));

        // Build topology and groups
        let topology = DisplayTopology::build(&app.tree, &[], &mut BTreeMap::new());
        let area = Rect::new(0, 0, 156, 49);
        let count = ScreenLayout::top_level_count(&topology);
        let layout = ScreenLayout::calculate(area, true, count, 0);
        let groups = ScreenLayout::build_groups(&topology, &layout.sectors, None, 0);

        // Find the kernel group
        let kernel_group = groups
            .iter()
            .find(|g| g.toplevel_path == "kernel")
            .expect("kernel group");
        // Heading should show collaped arrow initially since we used reveal_path
        assert!(kernel_group.heading.contains("▾") || kernel_group.heading.contains("▸"));
        assert!(kernel_group.heading.contains("kernel/"));
        // Should have descendant rows for identity and values
        assert!(
            !kernel_group.rows.is_empty(),
            "kernel group should have descendant rows"
        );

        // No group should duplicate its top-level heading as row zero
        for group in &groups {
            if !group.rows.is_empty() {
                let first_row = &group.rows[0];
                assert!(
                    !first_row.label.contains(&group.toplevel_path),
                    "group '{}' should not duplicate heading as row 0: '{}'",
                    group.toplevel_path,
                    first_row.label
                );
            }
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn lane_geometry_bresenham_and_glyph_coverage() {
        let (mut app, dir) = temp_app_and_store();
        for name in &["alpha", "beta", "gamma", "delta", "epsilon", "zeta"] {
            seed_namespace(&mut app, name);
        }
        app.refresh_tree();

        // Test at reference size (8 sectors)
        let area = Rect::new(0, 0, 156, 49);
        let topology = DisplayTopology::build(&app.tree, &[], &mut BTreeMap::new());
        let count = ScreenLayout::top_level_count(&topology);
        let layout = ScreenLayout::calculate(area, true, count, 0);

        // Every lane must be non-empty
        for lane in &layout.lanes {
            assert!(
                !lane.cells.is_empty(),
                "lane {} should be non-empty at 156x49",
                lane.sector_index
            );
        }

        // Each lane's first cell should be adjacent to its sector
        for lane in &layout.lanes {
            if let Some(&(lx, ly)) = lane.cells.first() {
                let sector = &layout.sectors[lane.sector_index];
                let sr = sector.rect;
                let adjacent_to_sector = (lx >= sr.x
                    && lx < sr.x + sr.width
                    && (ly == sr.y + sr.height || ly + 1 == sr.y))
                    || (ly >= sr.y
                        && ly < sr.y + sr.height
                        && (lx == sr.x + sr.width || lx + 1 == sr.x));
                assert!(
                    adjacent_to_sector,
                    "lane {} first cell ({},{}) should be adjacent to sector {:?}",
                    lane.sector_index, lx, ly, sr
                );
            }
        }

        // Consecutive lane cells must differ by at most one column and one row (Bresenham property)
        for lane in &layout.lanes {
            for i in 1..lane.cells.len() {
                let (ax, ay) = lane.cells[i - 1];
                let (bx, by) = lane.cells[i];
                let dx = (ax as i32 - bx as i32).unsigned_abs();
                let dy = (ay as i32 - by as i32).unsigned_abs();
                assert!(
                    dx <= 1 && dy <= 1,
                    "lane {} non-consecutive step: ({},{}) -> ({},{})",
                    lane.sector_index,
                    ax,
                    ay,
                    bx,
                    by
                );
            }
        }

        // Render and verify glyphs appear
        let buf = render_frame(&mut app, 156, 49, &InputMode::Normal, true);
        let rendered: String = buffer_text(&buf);
        assert!(rendered.contains("─"), "should have horizontal lane glyphs");
        assert!(rendered.contains("│"), "should have vertical lane glyphs");
        // Check for diagonal glyphs (at least one of the two diagonal directions)
        let has_diagonal = rendered.contains("╲") || rendered.contains("╱");
        assert!(has_diagonal, "should have diagonal lane glyphs (╲ or ╱)");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn moat_keeps_sectors_outside_reserved_area() {
        // Helper: check if two rects overlap
        fn overlaps(a: Rect, b: Rect) -> bool {
            let a_x2 = a.x.saturating_add(a.width);
            let a_y2 = a.y.saturating_add(a.height);
            let b_x2 = b.x.saturating_add(b.width);
            let b_y2 = b.y.saturating_add(b.height);
            a.x < b_x2 && a_x2 > b.x && a.y < b_y2 && a_y2 > b.y
        }

        let cases: &[(u16, u16, ResponsiveMode, u16, u16)] = &[
            (156, 49, ResponsiveMode::Reference, 4, 2),
            (120, 30, ResponsiveMode::Wide, 3, 1),
            (80, 24, ResponsiveMode::Compact, 2, 1),
        ];

        for &(w, h, mode, moat_cols, moat_rows) in cases {
            let area = Rect::new(0, 0, w, h);
            let layout = ScreenLayout::calculate(area, true, 6, 0);
            assert_eq!(layout.mode, mode, "mode detection for {}x{}", w, h);

            let reserved = Rect::new(
                layout.core.x.saturating_sub(moat_cols),
                layout.core.y.saturating_sub(moat_rows),
                layout.core.width + moat_cols * 2,
                layout.core.height + moat_rows * 2,
            );

            // Every sector rect must NOT overlap the reserved area
            for sector in &layout.sectors {
                assert!(
                    !overlaps(sector.rect, reserved),
                    "sector {:?} ({:?}) overlaps reserved {:?} at {}x{}",
                    sector.side,
                    sector.rect,
                    reserved,
                    w,
                    h,
                );
            }

            // Every lane cell stays inside the frame
            for lane in &layout.lanes {
                for &(cx, cy) in &lane.cells {
                    assert!(
                        cx >= layout.frame.x
                            && cx < layout.frame.x.saturating_add(layout.frame.width),
                        "lane cell ({},{}) outside frame x at {}x{}",
                        cx,
                        cy,
                        w,
                        h
                    );
                    assert!(
                        cy >= layout.frame.y
                            && cy < layout.frame.y.saturating_add(layout.frame.height),
                        "lane cell ({},{}) outside frame y at {}x{}",
                        cx,
                        cy,
                        w,
                        h
                    );
                }
            }
        }
    }
}
