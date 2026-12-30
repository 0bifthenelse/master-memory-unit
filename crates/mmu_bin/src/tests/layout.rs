use super::*;
use crate::layout::{ResponsiveMode, ScreenLayout, SectorSide};
use crate::terminal::InputMode;
use crate::tui::topology::DisplayTopology;
use ratatui::layout::Rect;
use std::collections::BTreeMap;
use std::path::Path;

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
    let (index, _, _) = app.search.fresh(&app.store, &app.policy).unwrap();
    app.tree.reveal_path(index, "kernel");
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
            let adjacent_to_sector =
                (lx >= sr.x && lx < sr.x + sr.width && (ly == sr.y + sr.height || ly + 1 == sr.y))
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
                    cx >= layout.frame.x && cx < layout.frame.x.saturating_add(layout.frame.width),
                    "lane cell ({},{}) outside frame x at {}x{}",
                    cx,
                    cy,
                    w,
                    h
                );
                assert!(
                    cy >= layout.frame.y && cy < layout.frame.y.saturating_add(layout.frame.height),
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
