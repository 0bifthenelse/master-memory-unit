use super::*;
use crate::activity;
use crate::layout::ScreenLayout;
use crate::render::{fg, LANE_IDLE, ORANGE};
use crate::terminal::InputMode;
use crate::tui::topology::DisplayTopology;
use crate::tui::TuiApp;
use mmu_core::{ActivityEvent, ActivityEventType};
use ratatui::layout::Rect;
use ratatui::style::Color;
use std::collections::BTreeMap;
use std::time::Instant;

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
