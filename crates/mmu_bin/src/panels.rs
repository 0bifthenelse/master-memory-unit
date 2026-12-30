use crate::layout::ScreenLayout;
use crate::render::{fg, AMBER_ACTIVITY, CYAN, GREEN, MUTED, TEXT};
use crate::terminal::InputMode;
use crate::text::{format_compact_quantity, put_cell, truncate_cells};
use crate::tui::inspector::{format_detail, InspectorFacts};
use crate::tui::topology::Side;
use crate::tui::TuiApp;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use std::path::Path;

// ── Panel routing ────────────────────────────────────────────────────────
pub(crate) fn render_panels(
    frame: &mut ratatui::Frame<'_>,
    layout: &ScreenLayout,
    app: &TuiApp,
    tc: bool,
) {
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

    let lines = build_inspector_lines(app.store.root(), &facts, tc);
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
pub(crate) fn build_inspector_lines(
    root: &Path,
    facts: &InspectorFacts,
    tc: bool,
) -> Vec<Line<'static>> {
    let label_c = fg(MUTED, tc);
    let value_c = fg(TEXT, tc);
    let green_c = fg(GREEN, tc);

    let mut lines: Vec<Line<'static>> = Vec::new();

    // Absolute path: memory root plus relative path
    let abs_path = if facts.path.is_empty() || facts.path == "(none)" {
        facts.path.clone()
    } else {
        root.join(&facts.path).display().to_string()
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

pub(crate) fn render_footer(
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
                let hints = "j/k select · enter expand · g graph · / search · d inspect · x delete · q quit";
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
