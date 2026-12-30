use crate::activity;
use crate::activity::{BlinkPhase, DeploymentFrame, DeploymentIntensity};
use crate::layout::{ScreenLayout, SectorSide};
use crate::render::{fg, AMBER_ACTIVITY_DIM, CYAN, FRAME, GREEN, LANE_IDLE, MUTED, ORANGE, TEXT};
use crate::text::{format_compact_quantity, put_cell, truncate_cells};
use crate::tui::topology::{DisplayTopology, Side};
use crate::tui::TuiApp;
use mmu_core::{ActivityEventType, DEFAULT_MEMORY_ROOT};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use std::time::Instant;

// ── Map content renderer (core, lanes, groups, activity indicators) ──────
pub(crate) fn render_map_content(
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
pub(crate) fn render_core_at(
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
