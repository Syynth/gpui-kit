//! Toggling line comments over the lines a selection touches.

use std::ops::Range;

use gpui::{Context, Window};

use crate::input::{InputBaseState, InputModeKind, RopeExt, ToggleComment};

/// The per-line edits that comment or uncomment `lines`, each a line's text
/// without its line break, starting at the given offsets.
///
/// The rules are the common editors': if every non-blank line already starts
/// (after its indentation) with `token`, each loses the token and one space
/// after it; otherwise every non-blank line gains `token` and a space at the
/// shallowest indentation among them, so a block stays aligned. Blank lines
/// are left alone unless every line is blank, when each is commented at its
/// own length.
pub(crate) fn comment_edits(lines: &[(usize, &str)], token: &str) -> Vec<(Range<usize>, String)> {
    let is_indent = |c: char| c == ' ' || c == '\t';
    let indent_len = |line: &str| line.len() - line.trim_start_matches(is_indent).len();
    let is_blank = |line: &str| line.trim().is_empty();

    let content: Vec<&(usize, &str)> = lines.iter().filter(|(_, l)| !is_blank(l)).collect();
    if content.is_empty() {
        return lines
            .iter()
            .map(|&(start, line)| {
                let at = start + line.len();
                (at..at, format!("{token} "))
            })
            .collect();
    }

    let commented = content
        .iter()
        .all(|(_, line)| line[indent_len(line)..].starts_with(token));
    if commented {
        return content
            .iter()
            .map(|&&(start, line)| {
                let from = indent_len(line);
                let mut to = from + token.len();
                if line[to..].starts_with(' ') {
                    to += 1;
                }
                (start + from..start + to, String::new())
            })
            .collect();
    }

    let column = content
        .iter()
        .map(|(_, line)| indent_len(line))
        .min()
        .unwrap_or(0);
    content
        .iter()
        .map(|&&(start, _)| (start + column..start + column, format!("{token} ")))
        .collect()
}

/// Where `offset` lands after `edits` (sorted, disjoint). An insertion at
/// `offset` moves it along unless `stay` — the start of a selection, which
/// keeps the inserted text inside the selection. An offset inside removed
/// text goes to where the removal was.
pub(crate) fn map_offset(edits: &[(Range<usize>, String)], offset: usize, stay: bool) -> usize {
    let mut mapped = offset;
    for (range, text) in edits {
        if range.start > offset || (range.start == offset && range.is_empty() && stay) {
            break;
        }
        if range.end <= offset {
            mapped = mapped + text.len() - range.len();
        } else {
            // Inside a removal: to its start.
            mapped -= offset - range.start;
            mapped += text.len();
            break;
        }
    }
    mapped
}

impl<M: InputModeKind> InputBaseState<M> {
    /// Comment or uncomment every line a selection touches, as one undoable
    /// edit. Propagates when there is nothing to do it with: a read-only or
    /// single-line input, or a language with no line comment token.
    pub(super) fn toggle_comment(
        &mut self,
        _: &ToggleComment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let token = self
            .mode
            .language_config()
            .and_then(|config| config.line_comment.clone());
        let Some(token) = token.filter(|t| !t.is_empty()) else {
            cx.propagate();
            return;
        };
        if !self.is_editable() || !self.is_multi_line() {
            cx.propagate();
            return;
        }

        let mut rows = std::collections::BTreeSet::new();
        for sel in self.selections.iter() {
            let (start, end) = (sel.start.min(sel.end), sel.start.max(sel.end));
            let start_row = self.text.offset_to_point(start).row;
            let mut end_row = self.text.offset_to_point(end).row;
            // Whole lines selected with their line break do not take the
            // line after (as indenting does).
            if end > start && end_row > start_row && self.text.line_start_offset(end_row) == end {
                end_row -= 1;
            }
            rows.extend(start_row..=end_row);
        }
        let texts: Vec<(usize, String)> = rows
            .into_iter()
            .map(|row| {
                let line = self.text.slice_line(row).to_string();
                let line = line.trim_end_matches(['\n', '\r']).to_owned();
                (self.text.line_start_offset(row), line)
            })
            .collect();
        let lines: Vec<(usize, &str)> = texts.iter().map(|(s, l)| (*s, l.as_str())).collect();
        let edits = comment_edits(&lines, &token);
        if edits.is_empty() {
            return;
        }

        let before: Vec<_> = self.selections.iter().copied().collect();
        let after: Vec<_> = before
            .iter()
            .map(|sel| {
                let mut selection = *sel;
                let low = sel.start.min(sel.end);
                let collapsed = sel.start == sel.end;
                selection.start = map_offset(&edits, sel.start, !collapsed && sel.start == low);
                selection.end = map_offset(&edits, sel.end, !collapsed && sel.end == low);
                selection.column_anchor = None;
                selection
            })
            .collect();

        self.undo_manager.begin_transaction();
        self.replace_text_in_ranges(&edits, window, cx);
        self.selections.replace_all(after.clone());
        self.undo_manager.record_selections(before, after);
        self.undo_manager.commit_transaction();

        self.scroll_to(self.cursor(), None, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Apply `edits` to `text`.
    fn apply(text: &str, edits: &[(Range<usize>, String)]) -> String {
        let mut out = text.to_owned();
        for (range, insert) in edits.iter().rev() {
            out.replace_range(range.clone(), insert);
        }
        out
    }

    /// Toggle every line of `text`.
    fn toggle(text: &str) -> String {
        let mut lines = Vec::new();
        let mut start = 0;
        for line in text.split('\n') {
            lines.push((start, line));
            start += line.len() + 1;
        }
        apply(text, &comment_edits(&lines, "//"))
    }

    #[test]
    fn comments_at_the_shallowest_indent_and_skips_blank_lines() {
        assert_eq!(toggle("a\n  b\n\n    c"), "// a\n//   b\n\n//     c");
        assert_eq!(toggle("  a\n    b"), "  // a\n  //   b");
    }

    #[test]
    fn uncomments_when_every_line_is_commented() {
        assert_eq!(toggle("// a\n  //b\n\n// c"), "a\n  b\n\nc");
        // Only one space goes with the token.
        assert_eq!(toggle("//   a"), "  a");
    }

    #[test]
    fn a_mix_is_commented_and_toggling_twice_restores() {
        let text = "// a\nb\n  c";
        let once = toggle(text);
        assert_eq!(once, "// // a\n// b\n//   c");
        assert_eq!(toggle(&once), text);
    }

    #[test]
    fn a_blank_line_alone_is_commented() {
        assert_eq!(toggle(""), "// ");
        assert_eq!(toggle("  "), "  // ");
    }

    #[test]
    fn offsets_follow_the_edits() {
        let edits = vec![(0..0, "// ".to_owned()), (5..8, String::new())];
        // A caret moves with an insertion at it; a selection start stays.
        assert_eq!(map_offset(&edits, 0, false), 3);
        assert_eq!(map_offset(&edits, 0, true), 0);
        assert_eq!(map_offset(&edits, 4, false), 7);
        // Inside a removal: to where it was.
        assert_eq!(map_offset(&edits, 6, false), 8);
        assert_eq!(map_offset(&edits, 9, false), 9);
    }
}
