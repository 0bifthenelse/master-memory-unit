mod groups;
mod lanes;

use crate::tui::topology::DisplayTopology;
use ratatui::layout::Rect;

// ── Screen Geometry Model ────────────────────────────────────────────────
// Replaces GROUP_ANCHORS_RATIO with deterministic, testable geometry.

/// Responsive layout mode selected based on terminal dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ResponsiveMode {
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
pub(crate) enum SectorSide {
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
pub(crate) struct RadialSector {
    pub(crate) side: SectorSide,
    pub(crate) rect: Rect,
    pub(crate) heading_cell: (u16, u16),
    pub(crate) rows_start: u16,
    pub(crate) row_capacity: usize,
}

/// A connector lane: cells from a sector's core-facing edge to the core perimeter.
#[derive(Debug, Clone)]
pub(crate) struct ConnectorLane {
    pub(crate) cells: Vec<(u16, u16)>,
    pub(crate) sector_index: usize,
}

/// Complete screen geometry: positions for every element, computed once per frame.
#[derive(Debug, Clone)]
pub(crate) struct ScreenLayout {
    /// One-cell inset outer frame area.
    pub(crate) frame: Rect,
    /// Interior of the frame (all content sits here).
    pub(crate) area: Rect,
    /// Current responsive mode.
    pub(crate) mode: ResponsiveMode,
    /// The center memory core rectangle.
    pub(crate) core: Rect,
    /// Positioned sector rectangles for each visible group.
    pub(crate) sectors: Vec<RadialSector>,
    /// Connector lane cells from each sector to the core.
    pub(crate) lanes: Vec<ConnectorLane>,
    /// Lower-left inspector panel, if visible and fits.
    pub(crate) inspector: Option<Rect>,
    /// Lower-right pressure panel, if visible and fits.
    pub(crate) pressure: Option<Rect>,
    /// Right-side header metadata start column.
    #[allow(dead_code)]
    pub(crate) header_right_start: u16,
    /// Root statistics row (y coordinate).
    pub(crate) root_stats_y: u16,
    /// Selected page index (for paginated groups).
    pub(crate) selected_page: usize,
    /// Total pages for top-level groups.
    pub(crate) total_pages: usize,
    /// Number of groups not shown on current page.
    pub(crate) hidden_count: usize,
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
    pub(crate) fn calculate(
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
}

impl ScreenLayout {
    pub(crate) fn top_level_count(topology: &DisplayTopology) -> usize {
        topology
            .nodes
            .iter()
            .filter(|n| n.depth == 1 && !n.is_root && !n.is_transient)
            .count()
    }
}
