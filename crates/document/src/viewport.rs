//! Virtualized viewport row-window math.
//!
//! The editor and hex pane materialize only the rows near the viewport,
//! positioned by spacers inside a content element with an explicit height.
//! gpui applies wheel deltas to the shared scroll offset *without* clamping and
//! clamps to the scrollable range later in prepaint (without re-notifying), so
//! a view can observe an offset past the end of its content while rendering.
//! Clamping the offset here — rather than trusting the handle — keeps the
//! materialized rows consistent with what the next paint will actually show.

/// Inclusive range of rows visible at `scroll_top`, plus rows to materialize
/// around them.
///
/// `scroll_top` is the positive distance scrolled from the top; it is clamped
/// to `[0, content_height - viewport_height]`, where
/// `content_height = total_rows * line_height + 2 * content_padding`. The
/// first row is the row at the clamped offset; `last` is `first` plus
/// `(viewport_height / line_height).ceil() + extra_rows`, capped at the last
/// row. `extra_rows` is the overscan the view wants painted beyond the
/// viewport (0 for on-screen-only queries).
pub fn visible_row_window(
    scroll_top: f32,
    line_height: f32,
    total_rows: u32,
    viewport_height: f32,
    extra_rows: u32,
    content_padding: f32,
) -> (u32, u32) {
    if total_rows == 0 || line_height <= 0.0 {
        return (0, 0);
    }
    let last_row = total_rows - 1;
    let content_height = total_rows as f32 * line_height + 2.0 * content_padding;
    let max_scroll_top = (content_height - viewport_height).max(0.0);
    let scroll_top = scroll_top.clamp(0.0, max_scroll_top);
    let first = ((scroll_top / line_height).floor() as u32).min(last_row);
    let count = (viewport_height / line_height).ceil() as u32 + extra_rows;
    let last = first.saturating_add(count).min(last_row);
    (first, last)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE_HEIGHT: f32 = 20.0;
    const PADDING: f32 = 16.0;

    fn window(scroll_top: f32, total_rows: u32, viewport_height: f32, extra: u32) -> (u32, u32) {
        visible_row_window(scroll_top, LINE_HEIGHT, total_rows, viewport_height, extra, PADDING)
    }

    #[test]
    fn clamps_negative_scroll_to_the_top() {
        // Overscroll upward (e.g. a rubber-band fling) must not shift the window.
        assert_eq!(window(-500.0, 10, 100.0, 0), window(0.0, 10, 100.0, 0));
        let (first, _) = window(-500.0, 10, 100.0, 0);
        assert_eq!(first, 0);
    }

    #[test]
    fn clamps_overscroll_past_the_end_to_the_last_rows() {
        // 10 rows * 20 + 32 padding = 232 content; viewport 100 -> max scroll 132.
        // A wheel fling can leave the offset far past that; the window must
        // still end at the document's last row.
        let (first, last) = window(1000.0, 10, 100.0, 0);
        assert_eq!(first, 6); // 132 / 20 = 6.6 -> row 6
        assert_eq!(last, 9);
        assert_eq!(window(1000.0, 10, 100.0, 0), window(132.0, 10, 100.0, 0));
    }

    #[test]
    fn fractional_scroll_floors_to_its_row() {
        let (first, _) = window(1.5 * LINE_HEIGHT, 10, 100.0, 0);
        assert_eq!(first, 1);
        let (first, _) = window(2.0 * LINE_HEIGHT, 10, 100.0, 0);
        assert_eq!(first, 2);
    }

    #[test]
    fn last_includes_extra_rows_capped_at_document_end() {
        // ceil(100/20) = 5 visible rows + 5 extra = 10 rows from 0, capped at 9.
        let (_, last) = window(0.0, 10, 100.0, 5);
        assert_eq!(last, 9);
        // Plenty of rows below: 5 + 5 = 10.
        let (_, last) = window(0.0, 100, 100.0, 5);
        assert_eq!(last, 10);
    }

    #[test]
    fn empty_document_has_no_rows() {
        assert_eq!(window(0.0, 0, 100.0, 3), (0, 0));
    }

    #[test]
    fn matches_the_unclamped_formula_for_in_range_offsets() {
        // Differential check against the view's original inline math (which
        // only clamped at 0): inside the scrollable range the results agree.
        for scroll_top in [0.0, 7.5, 20.0, 63.0, 131.9, 132.0] {
            let (first, last) = window(scroll_top, 10, 100.0, 5);
            let first_ref = ((scroll_top.max(0.0) / LINE_HEIGHT).floor() as u32).min(9);
            let last_ref =
                first_ref.saturating_add((100.0 / LINE_HEIGHT).ceil() as u32 + 5).min(9);
            assert_eq!((first, last), (first_ref, last_ref), "{scroll_top}");
        }
    }
}
