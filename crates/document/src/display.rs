//! Display-aware text layout.
//!
//! When invisibles are escaped, the on-screen width of a grapheme is no longer
//! the width of its glyph: `\x18` occupies four cells. Soft wrapping, caret x,
//! and hit-testing therefore have to work in *display* width, not glyph width.
//!
//! This module keeps that math pure. The view injects a `width_of` function so
//! the same code can be exercised in tests with a synthetic metric.

use std::borrow::Cow;

use crate::LineEnding;
use crate::escape::display_for_cluster;
use crate::grapheme::grapheme_ranges;

/// How clusters are made visible.
///
/// `show_invisibles` escapes every non-printing cluster (`\n`, `\t`, ...) using
/// the standard notation. `show_line_endings` additionally renders each `\n` as
/// the document's line-ending style (`\n`, `\r\n`, or `\r`), so the stored style
/// is visible even when `show_invisibles` is off. When both are set, line
/// endings use the style-specific form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayOptions {
    pub show_invisibles: bool,
    pub show_line_endings: bool,
    pub line_ending: LineEnding,
}

impl DisplayOptions {
    pub fn new(show_invisibles: bool, show_line_endings: bool, line_ending: LineEnding) -> Self {
        Self {
            show_invisibles,
            show_line_endings,
            line_ending,
        }
    }
}

/// A grapheme plus the text that should actually be drawn for it.
pub struct DisplayGrapheme<'a> {
    /// Byte range within the text passed to [`display_graphemes`].
    pub text_range: (usize, usize),
    /// The cluster itself, or an escape sequence such as `\x18`.
    pub display: Cow<'a, str>,
    /// Whether `display` is an escape (draw it in the non-printing color).
    pub escaped: bool,
}

/// Iterates the display form of each grapheme in `text`.
pub fn display_graphemes(
    text: &str,
    options: DisplayOptions,
) -> impl Iterator<Item = DisplayGrapheme<'_>> {
    grapheme_ranges(text).map(move |(start, end)| {
        let cluster = &text[start..end];
        // A line ending is a single `\n` in the buffer, but its visible form
        // depends on the document's stored style.
        let (display, escaped) = if cluster == "\n" && options.show_line_endings {
            (Cow::Borrowed(options.line_ending.display_escape()), true)
        } else {
            display_for_cluster(cluster, options.show_invisibles)
        };
        DisplayGrapheme {
            text_range: (start, end),
            display,
            escaped,
        }
    })
}

/// Whether a cluster is whitespace and can end a word for wrapping.
///
/// Whitespace runs (plain spaces, tabs, other Unicode spaces) are break
/// opportunities; escaped controls and zero-width format characters are not,
/// so the test runs over the text cluster, not its display form.
fn is_whitespace_cluster(cluster: &str) -> bool {
    !cluster.is_empty() && cluster.chars().all(|c| c.is_whitespace())
}

/// Wrapping state for one line, shared by [`wrap_line`] and [`wrap_count`] so
/// the two can never disagree about where the line breaks.
struct WrapState {
    /// Start of the chunk currently being laid out.
    chunk_start: usize,
    /// Display width consumed by the current chunk.
    chunk_width: f32,
    /// Start of the word being laid out (the run of non-whitespace clusters),
    /// or `None` inside a whitespace run. A cluster that does not fit moves
    /// its whole word to the next chunk by breaking here.
    word_start: Option<usize>,
    /// Display width of the current word's clusters laid out so far, *not*
    /// including the cluster being fed. A word-move break lands the word's
    /// leading clusters on the new chunk, and their width was counted on the
    /// old one, so the new chunk is re-populated with this instead of zero.
    word_width: f32,
}

impl WrapState {
    fn new(start: usize) -> Self {
        Self {
            chunk_start: start,
            chunk_width: 0.0,
            word_start: None,
            word_width: 0.0,
        }
    }

    /// Accounts for one cluster and returns the start(s) of new chunks when the
    /// cluster does not fit the current one: the word-move break, plus a second
    /// break splitting the word when it is wider than the whole line.
    ///
    /// The break prefers the start of the cluster's word, so a word that does
    /// not fit moves whole to the next chunk instead of being split; the chunk
    /// ends after the preceding word, keeping its trailing whitespace. It falls
    /// back to the cluster itself when the cluster is whitespace (starting a
    /// new run on the next line) or when the word starts at the chunk's
    /// beginning, i.e. the word is wider than the whole chunk.
    ///
    /// A word-move break re-populates the new chunk with the word's leading
    /// clusters ([`Self::word_width`]). If the cluster still does not fit there,
    /// the word is wider than the entire line and gets split at the cluster, so
    /// the second element of the pair is `Some(grapheme_start)`.
    fn feed(
        &mut self,
        grapheme_start: usize,
        whitespace: bool,
        width: f32,
        wrap_width: f32,
    ) -> (Option<usize>, Option<usize>) {
        let mut break_at = None;
        let mut split_at = None;
        // A cluster wider than the chunk only breaks once the chunk has
        // content, so a single over-wide cluster starts its own chunk.
        if self.chunk_width > 0.0 && self.chunk_width + width > wrap_width {
            let at = if whitespace {
                grapheme_start
            } else {
                self.word_start
                    .filter(|&ws| ws > self.chunk_start)
                    .unwrap_or(grapheme_start)
            };
            self.chunk_start = at;
            // A word-move break (at < grapheme_start) lands the word's leading
            // clusters on the new chunk; re-populate its width with them
            // instead of resetting to zero, or they are never re-counted.
            self.chunk_width = if at < grapheme_start {
                self.word_width
            } else {
                0.0
            };
            break_at = Some(at);
            // Re-check the cluster against the re-populated chunk. If it still
            // does not fit, the word is wider than the whole line and must be
            // split here rather than moved.
            if self.chunk_width > 0.0 && self.chunk_width + width > wrap_width {
                self.chunk_start = grapheme_start;
                self.chunk_width = 0.0;
                split_at = Some(grapheme_start);
            }
        }
        if whitespace {
            self.word_start = None;
            self.word_width = 0.0;
        } else {
            if self.word_start.is_none() {
                self.word_start = Some(grapheme_start);
                self.word_width = 0.0;
            }
            self.word_width += width;
        }
        self.chunk_width += width;
        (break_at, split_at)
    }
}

/// Splits `text[start..end]` (a single source line) into wrapped chunks whose
/// display width fits `wrap_width`.
///
/// Chunks break at word boundaries when one exists: a word that does not fit
/// moves whole to the next chunk instead of being split, and a word wider than
/// `wrap_width` is split at grapheme boundaries as a last resort. Always
/// returns at least one chunk, so an empty line stays an empty row.
pub fn wrap_line<F: Fn(&str) -> f32>(
    text: &str,
    start: usize,
    end: usize,
    wrap_width: f32,
    options: DisplayOptions,
    width_of: &F,
) -> Vec<(usize, usize)> {
    let mut state = WrapState::new(start);
    let mut breaks = Vec::new();

    for grapheme in display_graphemes(&text[start..end], options) {
        let grapheme_start = start + grapheme.text_range.0;
        let grapheme_end = start + grapheme.text_range.1;
        let width = width_of(&grapheme.display);
        let whitespace = is_whitespace_cluster(&text[grapheme_start..grapheme_end]);
        let (break_at, split_at) = state.feed(grapheme_start, whitespace, width, wrap_width);
        if let Some(break_at) = break_at {
            breaks.push(break_at);
        }
        if let Some(split_at) = split_at {
            breaks.push(split_at);
        }
    }

    let mut rows = Vec::with_capacity(breaks.len() + 1);
    let mut chunk_start = start;
    for break_at in breaks {
        rows.push((chunk_start, break_at));
        chunk_start = break_at;
    }
    rows.push((chunk_start, end));
    rows
}

/// Number of wrapped rows `text[start..end]` occupies at `wrap_width`.
///
/// Matches [`wrap_line`] exactly (always at least one row) but counts without
/// allocating the chunk list, so a full-document wrap index can be built in one
/// pass without per-line allocations.
pub fn wrap_count<F: Fn(&str) -> f32>(
    text: &str,
    start: usize,
    end: usize,
    wrap_width: f32,
    options: DisplayOptions,
    width_of: &F,
) -> usize {
    let mut state = WrapState::new(start);
    let mut count = 1usize;

    for grapheme in display_graphemes(&text[start..end], options) {
        let grapheme_start = start + grapheme.text_range.0;
        let grapheme_end = start + grapheme.text_range.1;
        let width = width_of(&grapheme.display);
        let whitespace = is_whitespace_cluster(&text[grapheme_start..grapheme_end]);
        let (break_at, split_at) = state.feed(grapheme_start, whitespace, width, wrap_width);
        count += usize::from(break_at.is_some()) + usize::from(split_at.is_some());
    }
    count
}

/// Display width from the start of the row to `offset`.
///
/// An offset inside a grapheme is treated as the start of that grapheme, so the
/// result never lands in the middle of a drawn escape.
pub fn x_in_row<F: Fn(&str) -> f32>(
    text: &str,
    start: usize,
    offset: usize,
    options: DisplayOptions,
    width_of: &F,
) -> f32 {
    let mut x = 0.0f32;
    if start >= offset {
        return x;
    }
    for grapheme in display_graphemes(&text[start..], options) {
        let grapheme_start = start + grapheme.text_range.0;
        if grapheme_start >= offset {
            break;
        }
        let grapheme_end = start + grapheme.text_range.1;
        if grapheme_end <= offset {
            x += width_of(&grapheme.display);
        } else {
            // The cursor is inside this cluster; report the position at its
            // start rather than after its (possibly escaped) display text.
            break;
        }
    }
    x
}

/// Byte offset nearest to display x `target_x` within `text[start..end]`.
pub fn offset_for_x_in_row<F: Fn(&str) -> f32>(
    text: &str,
    start: usize,
    end: usize,
    target_x: f32,
    options: DisplayOptions,
    width_of: &F,
) -> usize {
    let mut x = 0.0f32;
    for grapheme in display_graphemes(&text[start..end], options) {
        let width = width_of(&grapheme.display);
        if target_x < x + width * 0.5 {
            return start + grapheme.text_range.0;
        }
        x += width;
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Invisibles only, LF style: the common case the original tests assumed.
    fn invisibles(escape: bool) -> DisplayOptions {
        DisplayOptions::new(escape, false, LineEnding::Lf)
    }

    /// One unit per displayed character, so an escape like `\x18` is 4 wide.
    fn unit_width(display: &str) -> f32 {
        display.chars().count() as f32
    }

    #[test]
    fn wrapping_uses_display_width_for_escapes() {
        // Four escaped controls are four cells wide each, but one glyph wide raw.
        let text = "\u{18}\u{18}\u{18}\u{18}";
        let rows = wrap_line(text, 0, text.len(), 5.0, invisibles(true), &unit_width);
        assert_eq!(rows.len(), 4);
    }

    #[test]
    fn wrapping_without_escapes_uses_glyph_width() {
        let text = "abcd";
        let rows = wrap_line(text, 0, text.len(), 2.0, invisibles(false), &unit_width);
        assert_eq!(rows, vec![(0, 2), (2, 4)]);
    }

    #[test]
    fn word_wrap_moves_the_whole_word_to_the_next_row() {
        // "world" does not fit after "hello ", so it moves whole; the row ends
        // after the preceding word, keeping its trailing space.
        let text = "hello world";
        let rows = wrap_line(text, 0, text.len(), 6.0, invisibles(false), &unit_width);
        assert_eq!(rows, vec![(0, 6), (6, 11)]);
    }

    #[test]
    fn word_wrap_keeps_words_that_fit_on_the_row() {
        // The overflowing space starts the next row; "cd" stays put.
        let text = "ab cd ef";
        let rows = wrap_line(text, 0, text.len(), 5.0, invisibles(false), &unit_width);
        assert_eq!(rows, vec![(0, 5), (5, 8)]);
    }

    #[test]
    fn word_wider_than_the_row_still_splits() {
        let text = "abcdefgh";
        let rows = wrap_line(text, 0, text.len(), 3.0, invisibles(false), &unit_width);
        assert_eq!(rows, vec![(0, 3), (3, 6), (6, 8)]);
    }

    #[test]
    fn tab_ends_a_word_for_wrapping() {
        // The tab displays as `\t` (two cells) and ends the word "ab".
        let text = "ab\tcdef";
        let rows = wrap_line(text, 0, text.len(), 4.0, invisibles(true), &unit_width);
        assert_eq!(rows, vec![(0, 3), (3, 7)]);
    }

    #[test]
    fn word_break_moves_the_word_out_of_a_whitespace_run() {
        // The word does not fit after the leading space, so it moves whole and
        // the whitespace run stays behind as its own (empty-looking) row.
        let text = " ab";
        let rows = wrap_line(text, 0, text.len(), 2.0, invisibles(false), &unit_width);
        assert_eq!(rows, vec![(0, 1), (1, 3)]);
    }

    #[test]
    fn escaped_controls_do_not_end_words() {
        // `\x18` is invisible but not whitespace, so it creates no wrap
        // opportunity; the break happens at the real word boundary instead.
        let text = "a\u{18}b cdef";
        let rows = wrap_line(text, 0, text.len(), 5.0, invisibles(true), &unit_width);
        assert_eq!(rows, vec![(0, 2), (2, 4), (4, 8)]);
    }

    #[test]
    fn word_move_recounts_the_moved_leading_clusters() {
        // Regression: a word-move break lands the word's leading clusters on the
        // new row, so their width must be re-counted there. "cd" moves whole to
        // row 3..5; before the fix its leading cluster's width was lost and the
        // row was measured too narrow, letting the trailing space overflow it.
        let text = "ab cd ef";
        let rows = wrap_line(text, 0, text.len(), 2.0, invisibles(false), &unit_width);
        assert_eq!(rows, vec![(0, 2), (2, 3), (3, 5), (5, 6), (6, 8)]);
    }

    #[test]
    fn over_wide_word_splits_after_the_move() {
        // Regression: after a word-move break the cluster is re-checked against
        // the re-populated row. `\x18` (4 wide) still does not fit after the
        // moved "a" (1 + 4 > 4), so the word splits instead of overflowing the
        // row. Before the fix the fit check ran against the pre-break width and
        // the cluster was added anyway.
        let text = " a\u{18}";
        let rows = wrap_line(text, 0, text.len(), 4.0, invisibles(true), &unit_width);
        assert_eq!(rows, vec![(0, 1), (1, 2), (2, 3)]);
    }

    /// Asserts that wrapping `text` at `wrap_width` produces rows that tile
    /// `[start, end)` exactly, that `wrap_count` agrees with `wrap_line`, and
    /// that no row is wider than `wrap_width` unless it contains a single
    /// cluster that is over-wide on its own (which can never fit).
    fn assert_rows_fit(
        text: &str,
        wrap_width: f32,
        escape: bool,
        context: &str,
    ) {
        let options = invisibles(escape);
        let rows = wrap_line(text, 0, text.len(), wrap_width, options, &unit_width);
        let count = wrap_count(text, 0, text.len(), wrap_width, options, &unit_width);
        assert_eq!(count, rows.len(), "{context}: count differs");

        let mut cursor = 0;
        for &(start, end) in &rows {
            assert_eq!(start, cursor, "{context}: rows do not tile at {start}");
            let mut row_width = 0.0f32;
            let mut over_wide = false;
            for grapheme in display_graphemes(&text[start..end], options) {
                let w = unit_width(&grapheme.display);
                row_width += w;
                if w > wrap_width {
                    over_wide = true;
                }
            }
            assert!(
                row_width <= wrap_width || over_wide,
                "{context}: row {start}..{end} is {row_width} wide (limit {wrap_width})"
            );
            cursor = end;
        }
        assert_eq!(cursor, text.len(), "{context}: rows do not reach the end");
    }

    #[test]
    fn exhaustive_small_strings_never_overflow_a_row() {
        // Every string up to length 6 over an alphabet of letters, spaces,
        // tabs, and an escaped control (4 cells wide with invisibles on), at
        // every width from 1 to 8, in both display modes.
        let alphabet = ['a', 'b', ' ', '\t', '\u{18}'];
        let widths = [1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0];
        fn walk(prefix: &mut String, alphabet: &[char], length: usize, widths: &[f32]) {
            if prefix.len() == length {
                for &width in widths {
                    let context = format!("{prefix:?} at {width}");
                    assert_rows_fit(prefix, width, true, &context);
                    assert_rows_fit(prefix, width, false, &context);
                }
                return;
            }
            for &ch in alphabet {
                prefix.push(ch);
                walk(prefix, alphabet, length, widths);
                prefix.pop();
            }
        }
        for length in 0..=6 {
            let mut prefix = String::new();
            walk(&mut prefix, &alphabet, length, &widths);
        }
    }

    #[test]
    fn curated_texts_never_overflow_a_row() {
        let cases = [
            "hello world",
            "ab cd ef",
            "abcdefgh",
            "abc  def",
            " ab",
            "a\u{18}b cdef",
            "x",
            " ",
            "   ",
            "\t\tab",
            "e\u{301}x y\u{301}",
            "\u{1F600}\u{1F600} ab",
            "aa bb cccc dddd",
            "supercalifragilistic expialidocious",
            "a b c d e f g h i j",
            "\u{200B}abc def",
            "word1 word2 word3 word4 word5",
            "  leading and trailing  ",
            "tab\there and\u{a0}nbsp",
            "short averyveryverylongword",
            "x \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} y",
        ];
        for text in cases {
            for &width in &[1.0f32, 2.0, 3.0, 5.0, 8.0, 13.0] {
                let context = format!("{text:?} at {width}");
                assert_rows_fit(text, width, true, &context);
                assert_rows_fit(text, width, false, &context);
            }
        }
    }

    #[test]
    fn empty_line_is_one_row() {
        assert_eq!(
            wrap_line("", 0, 0, 10.0, invisibles(true), &unit_width),
            vec![(0, 0)]
        );
    }

    #[test]
    fn wrap_count_matches_line_count() {
        let cases = [
            ("", 10.0, true),
            ("abcd", 2.0, false),
            ("abcd", 10.0, false),
            ("\u{18}\u{18}\u{18}\u{18}", 5.0, true),
            ("a\u{18}b", 3.0, true),
            // Word-boundary wrapping must count the same as it splits.
            ("hello world", 6.0, false),
            ("ab cd ef", 5.0, false),
            ("abcdefgh", 3.0, false),
            ("ab\tcdef", 4.0, true),
            (" ab", 2.0, false),
            ("hello world", 3.0, false),
        ];
        for (text, width, escape) in cases {
            let options = invisibles(escape);
            let rows = wrap_line(text, 0, text.len(), width, options, &unit_width);
            let count = wrap_count(text, 0, text.len(), width, options, &unit_width);
            assert_eq!(count, rows.len(), "{text:?} at {width}");
        }
    }

    #[test]
    fn x_in_row_accounts_for_escape_width() {
        let text = "a\u{18}b";
        let after_a = 1;
        let after_control = 2;
        assert_eq!(
            x_in_row(text, 0, after_a, invisibles(true), &unit_width),
            1.0
        );
        assert_eq!(
            x_in_row(text, 0, after_control, invisibles(true), &unit_width),
            5.0
        );
    }

    #[test]
    fn offset_round_trips_at_grapheme_starts() {
        let text = "a\u{18}b";
        let options = invisibles(true);
        let target = x_in_row(text, 0, 2, options, &unit_width);
        assert_eq!(
            offset_for_x_in_row(text, 0, text.len(), target, options, &unit_width),
            2
        );
        assert_eq!(
            offset_for_x_in_row(text, 0, text.len(), 0.0, options, &unit_width),
            0
        );
        assert_eq!(
            offset_for_x_in_row(text, 0, text.len(), 100.0, options, &unit_width),
            text.len()
        );
    }

    #[test]
    fn line_endings_render_their_style() {
        let text = "a\nb";
        let crlf = DisplayOptions::new(false, true, LineEnding::Crlf);
        let lf = DisplayOptions::new(false, true, LineEnding::Lf);
        let cr = DisplayOptions::new(false, true, LineEnding::Cr);

        let shown = |options| {
            display_graphemes(text, options)
                .map(|grapheme| grapheme.display.into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(crlf), vec!["a", "\\r\\n", "b"]);
        assert_eq!(shown(lf), vec!["a", "\\n", "b"]);
        assert_eq!(shown(cr), vec!["a", "\\r", "b"]);
        // Off without invisibles: the newline stays a plain line break.
        assert_eq!(
            shown(DisplayOptions::new(false, false, LineEnding::Crlf)),
            vec!["a", "\n", "b"]
        );
    }

    #[test]
    fn line_endings_wide_glyph_affects_wrapping() {
        // `\r\n` is four displayed characters; at width 3 it must wrap.
        let text = "a\nb";
        let options = DisplayOptions::new(false, true, LineEnding::Crlf);
        let rows = wrap_line(text, 0, text.len(), 3.0, options, &unit_width);
        assert!(rows.len() > 1, "{rows:?}");
    }
}
