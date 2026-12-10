//! Pure scroll arithmetic for the horizontal board viewport and per-column
//! card lists. No terminal types here, so it's trivially unit-testable.

/// Width of the left/right scroll-indicator gutters beside the columns.
pub const GUTTER: u16 = 1;
/// Columns never get narrower than this; extra columns scroll horizontally.
pub const MIN_COL_WIDTH: u16 = 28;
/// Height of one card: title line + description line. Cards have no borders;
/// neighbours are told apart by alternating background shading.
pub const CARD_HEIGHT: u16 = 2;

/// Width of a collapsed column: borders plus a 3-cell strip for its card
/// count and its name written top to bottom.
pub const COLLAPSED_WIDTH: u16 = 5;

/// The space a column needs on the board.
pub fn col_width(collapsed: bool) -> u16 {
    if collapsed {
        COLLAPSED_WIDTH
    } else {
        MIN_COL_WIDTH
    }
}

/// How many columns, starting at `start`, fit side by side in `avail` cells.
/// At least 1 while any remain, so a too-narrow terminal still shows one.
pub fn fit(widths: &[u16], start: usize, avail: u16) -> usize {
    let mut used = 0u32;
    let n = widths
        .iter()
        .skip(start)
        .take_while(|&&w| {
            used += w as u32;
            used <= avail as u32
        })
        .count();
    n.max(1).min(widths.len().saturating_sub(start))
}

/// Keep the board scroll small enough that the last column is reached but
/// no space is wasted after it: never past the first start from which all
/// remaining columns fit.
pub fn clamp_board(scroll: usize, widths: &[u16], avail: u16) -> usize {
    let n = widths.len();
    let max = (0..n)
        .find(|&s| s + fit(widths, s, avail) >= n)
        .unwrap_or(0);
    scroll.min(max)
}

/// Minimal board scroll change that keeps column `sel` in view.
pub fn follow_board(scroll: usize, sel: usize, widths: &[u16], avail: u16) -> usize {
    let mut s = scroll.min(sel);
    while s < sel && sel >= s + fit(widths, s, avail) {
        s += 1;
    }
    clamp_board(s, widths, avail)
}

/// How many cards fit in a column body of `height` rows (at least 1).
pub fn visible_cards(height: u16) -> usize {
    (height / CARD_HEIGHT).max(1) as usize
}

/// Keep `scroll` within `0..=total - visible`.
pub fn clamp(scroll: usize, total: usize, visible: usize) -> usize {
    scroll.min(total.saturating_sub(visible.max(1)))
}

/// Minimal scroll change that keeps index `sel` inside the viewport.
pub fn follow(scroll: usize, sel: usize, visible: usize, total: usize) -> usize {
    let visible = visible.max(1);
    let s = if sel < scroll {
        sel
    } else if sel >= scroll + visible {
        sel + 1 - visible
    } else {
        scroll
    };
    clamp(s, total, visible)
}

/// "Grab the board and slide it": dragging right by one column width reveals
/// the column to the left. Rounds to the nearest whole column; the caller
/// clamps the result.
pub fn pan(start_scroll: usize, anchor_x: u16, x: u16, col_width: u16) -> usize {
    let dx = x as f32 - anchor_x as f32;
    let shift = (-dx / col_width.max(1) as f32).round() as isize;
    start_scroll.saturating_add_signed(shift)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Start,
    End,
}

/// Is `pos` within `margin` cells of either end of the span `[start, start+len)`?
/// Positions outside the span count as being in the nearer edge zone.
pub fn edge_zone(pos: u16, start: u16, len: u16, margin: u16) -> Option<Edge> {
    if len == 0 {
        return None;
    }
    let end = start.saturating_add(len);
    if pos < start.saturating_add(margin) {
        Some(Edge::Start)
    } else if pos.saturating_add(margin) >= end {
        Some(Edge::End)
    } else {
        None
    }
}

/// Scroll one step toward `edge`, clamped.
pub fn step(scroll: usize, edge: Edge, total: usize, visible: usize) -> usize {
    match edge {
        Edge::Start => scroll.saturating_sub(1),
        Edge::End => clamp(scroll + 1, total, visible),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u16 = MIN_COL_WIDTH;
    const C: u16 = COLLAPSED_WIDTH;

    #[test]
    fn fit_bounds() {
        assert_eq!(fit(&[W; 5], 0, 10), 1, "always at least one");
        assert_eq!(fit(&[W; 8], 0, W * 3 + 5), 3);
        assert_eq!(fit(&[W; 4], 0, 500), 4, "never more than exist");
        assert_eq!(fit(&[W; 4], 3, 500), 1, "counts from start");
        assert_eq!(fit(&[], 0, 500), 0);
        // Collapsed columns take less room, so more fit.
        assert_eq!(fit(&[W, C, C, W, W], 0, W * 3), 4);
    }

    #[test]
    fn board_scroll_with_mixed_widths() {
        let widths = [W, W, C, C, W];
        // From 1, W+C+C+W = 2W+2C fit in 3W, so 1 is as far as it goes.
        assert_eq!(clamp_board(9, &widths, W * 3), 1);
        assert_eq!(clamp_board(9, &[W; 4], W * 3), 1);
        assert_eq!(clamp_board(3, &[W; 2], W * 3), 0, "everything fits");
        // Following the last column scrolls just far enough.
        assert_eq!(follow_board(0, 4, &widths, W * 3), 1);
        assert_eq!(follow_board(1, 0, &widths, W * 3), 0);
        assert_eq!(follow_board(0, 2, &widths, W * 3), 0, "already visible");
        assert_eq!(follow_board(0, 3, &[W; 6], W * 2), 2);
    }

    #[test]
    fn clamp_after_shrink() {
        assert_eq!(clamp(5, 8, 3), 5);
        assert_eq!(clamp(7, 8, 3), 5);
        assert_eq!(clamp(3, 2, 3), 0, "everything fits");
    }

    #[test]
    fn follow_selection() {
        assert_eq!(follow(0, 1, 3, 8), 0, "already visible");
        assert_eq!(follow(0, 5, 3, 8), 3, "scroll right just enough");
        assert_eq!(follow(4, 2, 3, 8), 2, "scroll left just enough");
    }

    #[test]
    fn pan_rounds() {
        // Drag left by 1.6 columns => reveal ~2 columns to the right.
        assert_eq!(pan(0, 100, 52, 30), 2);
        // Drag right past the start stops at 0.
        assert_eq!(pan(1, 10, 200, 30), 0);
        // Small jiggle does nothing.
        assert_eq!(pan(2, 50, 55, 30), 2);
    }

    #[test]
    fn edge_zones() {
        assert_eq!(edge_zone(0, 0, 100, 3), Some(Edge::Start));
        assert_eq!(edge_zone(2, 0, 100, 3), Some(Edge::Start));
        assert_eq!(edge_zone(50, 0, 100, 3), None);
        assert_eq!(edge_zone(97, 0, 100, 3), Some(Edge::End));
        assert_eq!(edge_zone(150, 0, 100, 3), Some(Edge::End), "past the end");
        assert_eq!(step(0, Edge::Start, 8, 3), 0);
        assert_eq!(step(5, Edge::End, 8, 3), 5);
    }
}
