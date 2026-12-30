use crate::tui::topology::Side;
use ratatui::layout::Rect;
use ratatui::style::Style;

// ── Rendering helpers ────────────────────────────────────────────────────

/// Write a single symbol into the frame buffer at absolute coordinates,
/// clipped to the given rectangle. Uses ratatui 0.29's cell_mut API.
pub(crate) fn put_cell(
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
pub(crate) fn format_compact_quantity(bytes: u64) -> String {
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
pub(crate) fn truncate_cells(text: &str, max: usize, _ellipsis_side: Side) -> String {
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
