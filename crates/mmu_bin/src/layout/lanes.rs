use crate::layout::{ConnectorLane, RadialSector, ScreenLayout, SectorSide};
use ratatui::layout::Rect;

impl ScreenLayout {
    /// Compute connector lane cells using a private integer Bresenham
    /// rasterizer. Returns inclusive lane cells from sector to core perimeter.
    pub(super) fn compute_lanes(
        sectors: &[RadialSector],
        core: &Rect,
        frame: Rect,
    ) -> Vec<ConnectorLane> {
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
}
