use crate::activity;
use crate::activity::BlinkPhase;
use crate::layout::{ResponsiveMode, ScreenLayout};
use crate::map::{render_core_at, render_map_content};
use crate::panels::{render_footer, render_panels};
use crate::terminal::InputMode;
use crate::text::put_cell;
use crate::tui::graph::render_graph;
use crate::tui::inspector::help_text;
use crate::tui::topology::DisplayTopology;
use crate::tui::TuiApp;
use ratatui::layout::Alignment;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use std::time::Instant;

// ── Reference Palette ─────────────────────────────────────────────────────
// Derived from the 1568×980 reference composition.
pub(crate) const BACKGROUND: Color = Color::Rgb(0x08, 0x0D, 0x10);
pub(crate) const FRAME: Color = Color::Rgb(0x1A, 0x36, 0x3A);
pub(crate) const CYAN: Color = Color::Rgb(0x63, 0xD7, 0xED);
pub(crate) const GREEN: Color = Color::Rgb(0x78, 0xB8, 0x86);
pub(crate) const TEXT: Color = Color::Rgb(0x8A, 0xA7, 0x9C);
pub(crate) const MUTED: Color = Color::Rgb(0x34, 0x54, 0x50);
// Retained event colors only for write/delete activity.
pub(crate) const ORANGE: Color = Color::Rgb(0xFF, 0x7D, 0x27);
pub(crate) const AMBER_ACTIVITY: Color = Color::Rgb(0xFF, 0x9D, 0x3D);
pub(crate) const AMBER_ACTIVITY_DIM: Color = Color::Rgb(0x80, 0x4E, 0x1E);
pub(crate) const VIOLET_SEARCH: Color = Color::Rgb(0xC7, 0x92, 0xEA);
pub(crate) const RED_DELETE: Color = Color::Rgb(0xFF, 0x6B, 0x6B);
/// Restrained idle-spoke color for all topology lanes.
pub(crate) const LANE_IDLE: Color = Color::Rgb(0x3D, 0x2B, 0x22);

pub(crate) fn fg(c: Color, tc: bool) -> Color {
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

/// Render a single TUI frame onto the given terminal frame.
/// Uses ScreenLayout for deterministic geometry.
pub(crate) fn render_tui(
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

    if let Some(view) = &app.graph {
        render_graph(frame.buffer_mut(), area, app, view, tc);
        return;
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
    let blink = if app.config.animation_enabled && app.is_moving() {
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

/// The key list over the present screen.
pub(crate) fn render_help(frame: &mut ratatui::Frame<'_>, supports_truecolor: bool) {
    let style = |color| Style::default().fg(fg(color, supports_truecolor));
    let block = Block::default()
        .borders(Borders::ALL)
        .title(" help ")
        .border_style(style(CYAN));
    let area = frame.area();
    frame.render_widget(Clear, area);
    let text = Paragraph::new(help_text()).style(style(TEXT)).block(block);
    frame.render_widget(text, area);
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
