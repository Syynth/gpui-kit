use crate::input::{EditorLineNumberRenderer, InputModeKind};
use crate::input::{
    Indent, IndentInline, InputBaseState, Outdent, OutdentInline, RopeExt, cursor::CursorSelection,
    element::TextElement, layout::LastLayout, mode::LayoutMode,
};
use gpui::{
    Bounds, Context, Hsla, Path, PathBuilder, Pixels, SharedString, TextRun, TextStyle, Window,
    point, px,
};
use ropey::RopeSlice;

#[derive(Debug, Copy, Clone)]
pub struct TabSize {
    /// Default is 2
    pub tab_size: usize,
    /// Set true to use `\t` as tab indent, default is false
    pub hard_tabs: bool,
}

impl Default for TabSize {
    fn default() -> Self {
        Self {
            tab_size: 2,
            hard_tabs: false,
        }
    }
}

impl TabSize {
    pub(super) fn to_string(&self) -> SharedString {
        if self.hard_tabs {
            "\t".into()
        } else {
            " ".repeat(self.tab_size).into()
        }
    }

    /// Count the indent size of the line in spaces.
    pub fn indent_count(&self, line: &RopeSlice) -> usize {
        let mut count = 0;
        for ch in line.chars() {
            match ch {
                '\t' => {
                    if self.tab_size > 0 {
                        count += self.tab_size - count % self.tab_size;
                    }
                }
                ' ' => count += 1,
                _ => break,
            }
        }
        count
    }
}

impl TabSize {
    /// `width` columns of indentation, in this tab setting's characters.
    fn indent_string(&self, width: usize) -> String {
        if self.hard_tabs && self.tab_size > 0 {
            "\t".repeat(width / self.tab_size) + &" ".repeat(width % self.tab_size)
        } else {
            " ".repeat(width)
        }
    }
}

/// What a code editor's copy records beside the text, so a paste can put
/// the block back together at another depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct CopiedIndent {
    /// The indent width, in columns, of the line the copy started on. A copy
    /// that starts after the indent leaves it out of the text, so the text
    /// alone cannot say how deep its first line sat.
    pub(crate) first_line_indent: usize,
}

/// Re-indent multi-line pasted `text` to where it lands.
///
/// `prefix` is the text between the start of the caret's line and the
/// caret, and `first_line_indent` what the copy recorded (`None` for text
/// from elsewhere). Every line keeps its indent relative to the block's
/// shallowest line, and that line moves to the caret's depth: the caret's
/// own column when it sits in the indentation, else its line's indent.
///
/// Left as-is: single-line text, and whole lines (their indent included)
/// pasted at column 0, where the caret says nothing about the depth wanted.
pub(crate) fn reindent_paste(
    text: &str,
    prefix: &str,
    first_line_indent: Option<usize>,
    tab: TabSize,
) -> String {
    if !text.contains('\n') {
        return text.to_owned();
    }
    let is_indent = |c: char| c == ' ' || c == '\t';
    let is_blank = |line: &str| line.chars().all(|c| c.is_whitespace());
    let width = |line: &str| tab.indent_count(&RopeSlice::from(line));

    let lines: Vec<&str> = text.split('\n').collect();
    let first = lines[0];
    let first_has_indent = first.starts_with(is_indent);
    if prefix.is_empty() && first_has_indent {
        return text.to_owned();
    }

    // The first line's real depth: recorded, or readable when the copy
    // took its indent along; otherwise unknown and left out of the base.
    let first_width = if is_blank(first) {
        None
    } else {
        first_line_indent.or(first_has_indent.then(|| width(first)))
    };
    let Some(base) = first_width
        .into_iter()
        .chain(lines[1..].iter().filter(|l| !is_blank(l)).map(|l| width(l)))
        .min()
    else {
        return text.to_owned();
    };

    let in_indent = prefix.chars().all(is_indent);
    let target = if in_indent {
        prefix
    } else {
        &prefix[..prefix.len() - prefix.trim_start_matches(is_indent).len()]
    };

    let mut out = String::with_capacity(text.len());
    // The caret already stands at the target depth, so the first line
    // brings only what it had beyond the base.
    match first_width {
        Some(w) if in_indent => {
            out.push_str(&tab.indent_string(w - base));
            out.push_str(first.trim_start_matches(is_indent));
        }
        _ => out.push_str(first),
    }
    let last = lines.len() - 1;
    for (i, line) in lines.iter().enumerate().skip(1) {
        out.push('\n');
        if is_blank(line) {
            // A blank line stays blank, keeping only its `\r`. The last one
            // is where whatever followed the caret continues, at the depth
            // the caret was at.
            if i == last {
                out.push_str(target);
            }
            if line.ends_with('\r') {
                out.push('\r');
            }
            continue;
        }
        out.push_str(target);
        out.push_str(&tab.indent_string(width(line) - base));
        out.push_str(line.trim_start_matches(is_indent));
    }
    out
}

impl LayoutMode {
    /// Whether this layout indents blocks.
    ///
    /// Callers gate this on the input being multi-line: indenting a one-line
    /// text field has nothing to indent.
    #[inline]
    pub(super) fn is_indentable(&self) -> bool {
        matches!(
            self,
            LayoutMode::PlainText { .. } | LayoutMode::CodeEditor { .. }
        )
    }

    #[inline]
    pub(super) fn has_indent_guides(&self) -> bool {
        match self {
            LayoutMode::CodeEditor { indent_guides, .. } => *indent_guides,
            _ => false,
        }
    }

    #[inline]
    pub(super) fn tab_size(&self) -> TabSize {
        match self {
            LayoutMode::PlainText { tab, .. } => *tab,
            LayoutMode::CodeEditor { tab, .. } => *tab,
            _ => TabSize::default(),
        }
    }
}

impl<M: InputModeKind, R: EditorLineNumberRenderer> TextElement<M, R> {
    /// Measure the indent width in pixels for given column count.
    fn measure_indent_width(&self, style: &TextStyle, column: usize, window: &Window) -> Pixels {
        let font_size = style.font_size.to_pixels(window.rem_size());
        let layout = window.text_system().shape_line(
            SharedString::from(" ".repeat(column)),
            font_size,
            &[TextRun {
                len: column,
                font: style.font(),
                color: Hsla::default(),
                background_color: None,
                strikethrough: None,
                underline: None,
            }],
            None,
        );

        layout.width
    }

    pub(super) fn layout_indent_guides(
        &self,
        state: &InputBaseState<M>,
        bounds: &Bounds<Pixels>,
        last_layout: &LastLayout,
        text_style: &TextStyle,
        window: &mut Window,
    ) -> Option<Path> {
        if !state.is_multi_line() || !state.mode.has_indent_guides() {
            return None;
        }

        let indent_width =
            self.measure_indent_width(text_style, state.mode.tab_size().tab_size, window);

        let tab_size = state.mode.tab_size();
        let line_height = last_layout.line_height;
        let mut builder = PathBuilder::stroke(px(1.));
        let mut row_offset: isize = 0;
        let mut last_indents = vec![];

        for (&buffer_line, line_layout) in last_layout
            .visible_buffer_lines
            .iter()
            .zip(last_layout.lines.iter())
        {
            let offset_y = last_layout.local_row_y(row_offset);
            let line = state.text.slice_line(buffer_line);
            let mut current_indents = vec![];
            if line.len() > 0 {
                let indent_count = tab_size.indent_count(&line);
                for offset in (0..indent_count).step_by(tab_size.tab_size) {
                    let x = if indent_count > 0 {
                        indent_width * offset as f32 / tab_size.tab_size as f32
                    } else {
                        px(0.)
                    };

                    let pos = point(x + last_layout.line_number_width, offset_y);

                    builder.move_to(pos);
                    builder.line_to(point(pos.x, pos.y + line_height));
                    current_indents.push(pos.x);
                }
            } else if last_indents.len() > 0 {
                for x in &last_indents {
                    let pos = point(*x, offset_y);
                    builder.move_to(pos);
                    builder.line_to(point(pos.x, pos.y + line_height));
                }
                current_indents = last_indents.clone();
            }

            row_offset += line_layout.wrapped_lines.len() as isize;
            last_indents = current_indents;
        }

        builder.translate(bounds.origin);
        let path = builder.build().unwrap();
        Some(path)
    }
}

/// Indent guides are a code-editor affordance.
impl InputBaseState<crate::input::EditorMode> {
    /// Set whether to show indent guides, default is true.
    #[doc(hidden)]
    pub fn indent_guides(mut self, indent_guides: bool) -> Self {
        if let LayoutMode::CodeEditor {
            indent_guides: l, ..
        } = &mut self.mode
        {
            *l = indent_guides;
        }
        self
    }

    /// Set indent guides at runtime.
    pub fn set_indent_guides(
        &mut self,
        indent_guides: bool,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let LayoutMode::CodeEditor {
            indent_guides: l, ..
        } = &mut self.mode
        {
            *l = indent_guides;
        }
        cx.notify();
    }
}

impl<M: InputModeKind> InputBaseState<M> {
    pub(super) fn indent_inline(
        &mut self,
        _: &IndentInline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // First, try to accept inline completion if present
        if M::accept_inline_completion(self, window, cx) {
            return;
        }
        self.indent(false, window, cx);
    }

    pub(super) fn indent_block(&mut self, _: &Indent, window: &mut Window, cx: &mut Context<Self>) {
        self.indent(true, window, cx);
    }

    pub(super) fn outdent_inline(
        &mut self,
        _: &OutdentInline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.outdent(false, window, cx);
    }

    pub(super) fn outdent_block(
        &mut self,
        _: &Outdent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.outdent(true, window, cx);
    }

    pub(super) fn indent(&mut self, block: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_indent(IndentDirection::Indent, block, window, cx);
    }

    pub(super) fn outdent(&mut self, block: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_indent(IndentDirection::Outdent, block, window, cx);
    }

    /// Apply an indent or outdent across all selections as one batch edit.
    ///
    /// A batch keeps the whole operation a single undo transaction (instead of
    /// one push per line) and restores the correct multi-selection extents on
    /// undo/redo.
    fn apply_indent(
        &mut self,
        direction: IndentDirection,
        block: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_editable() || !self.is_multi_line() || !self.mode.is_indentable() {
            cx.propagate();
            return;
        }

        let tab_indent = self.mode.tab_size().to_string();
        let tab_len = tab_indent.len();

        // Non-collapsed selections and explicit block operations indent whole lines.
        let has_non_collapsed = self.selections.iter().any(|sel| !sel.is_collapsed());
        let use_block = has_non_collapsed || block;

        let before: Vec<CursorSelection> = self.selections.iter().copied().collect();

        let (edits, new_selections) = if use_block {
            self.compute_block_indent(direction, &tab_indent, tab_len)
        } else {
            self.compute_inline_indent(direction, tab_len)
        };

        if edits.is_empty() {
            return;
        }

        self.undo_manager.begin_transaction();
        self.replace_text_in_ranges(&edits, window, cx);
        self.selections.replace_all(new_selections);
        let after: Vec<CursorSelection> = self.selections.iter().copied().collect();
        self.undo_manager.record_selections(before, after);
        self.undo_manager.commit_transaction();

        self.scroll_to(self.cursor(), None, cx);
        cx.notify();
    }

    /// Build the per-line edits and resulting selections for a block
    /// indent/outdent across every selection.
    fn compute_block_indent(
        &self,
        direction: IndentDirection,
        tab_indent: &str,
        tab_len: usize,
    ) -> (Vec<(std::ops::Range<usize>, String)>, Vec<CursorSelection>) {
        let mut rows: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for sel in self.selections.iter() {
            let start_row = self.text.offset_to_point(sel.start).row;
            let mut end_row = self.text.offset_to_point(sel.end).row;
            // VENDOR EDIT — a selection that ends at column 0 of a line (whole
            // lines, selected with their newline) does not take that line.
            if !sel.is_empty()
                && end_row > start_row
                && self.text.line_start_offset(end_row) == sel.end
            {
                end_row -= 1;
            }
            for row in start_row..=end_row {
                rows.insert(row);
            }
        }

        let mut rows: Vec<usize> = rows.into_iter().collect();
        rows.sort_unstable();

        let several = rows.len() > 1;
        let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
        for row in rows {
            let line_start = self.text.line_start_offset(row);
            let line = self.text.slice_line(row).to_string();
            match direction {
                IndentDirection::Indent => {
                    // VENDOR EDIT — indenting a run of lines leaves its empty
                    // ones empty.
                    if several && line.trim_end_matches('\r').is_empty() {
                        continue;
                    }
                    edits.push((line_start..line_start, tab_indent.to_string()));
                }
                IndentDirection::Outdent => {
                    // VENDOR EDIT — a tab, or up to a tab's width of spaces,
                    // not only an exact tab's worth.
                    let len = outdent_len(&line, self.mode.tab_size());
                    if len > 0 {
                        edits.push((line_start..line_start + len, String::new()));
                    }
                }
            }
        }

        // Map both endpoints through every earlier edit, including edits belonging
        // to other cursors. A point inside removed indentation stays on its line.
        let map_offset = |offset: usize| match direction {
            IndentDirection::Indent => {
                offset + edits.partition_point(|(range, _)| range.start <= offset) * tab_len
            }
            IndentDirection::Outdent => {
                let preceding = edits.partition_point(|(range, _)| range.end <= offset);
                // VENDOR EDIT — removals vary in length now (`outdent_len`).
                let removed: usize = edits[..preceding]
                    .iter()
                    .map(|(range, _)| range.len())
                    .sum();
                let partial = edits
                    .get(preceding)
                    .map_or(0, |(range, _)| offset.saturating_sub(range.start));
                offset - removed - partial
            }
        };
        let new_selections = self
            .selections
            .iter()
            .map(|sel| {
                let mut selection = *sel;
                selection.start = map_offset(sel.start);
                selection.end = map_offset(sel.end);
                selection.column_anchor = None;
                selection
            })
            .collect();

        (edits, new_selections)
    }

    /// Build the per-cursor edits and resulting cursors for a collapsed inline
    /// indent/outdent.
    fn compute_inline_indent(
        &self,
        direction: IndentDirection,
        tab_len: usize,
    ) -> (Vec<(std::ops::Range<usize>, String)>, Vec<CursorSelection>) {
        let tab_indent = self.mode.tab_size().to_string();

        // The edit range for each cursor: an insertion point for indent, the
        // removed range for a removable outdent.
        let mut ranges: Vec<std::ops::Range<usize>> = Vec::with_capacity(self.selections.len());
        for sel in self.selections.iter() {
            let cursor = sel.cursor_offset();
            match direction {
                IndentDirection::Indent => ranges.push(cursor..cursor),
                IndentDirection::Outdent => {
                    let row = self.text.offset_to_point(cursor).row;
                    let start = self.text.line_start_offset(row);
                    // VENDOR EDIT — a tab, or up to a tab's width of spaces.
                    let len =
                        outdent_len(&self.text.slice_line(row).to_string(), self.mode.tab_size());
                    if len > 0 {
                        ranges.push(start..start + len);
                    }
                }
            }
        }

        // Build disjoint edits, dropping any that would overlap a previous one.
        ranges.sort_by_key(|range| range.start);
        let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
        let mut last_end: Option<usize> = None;
        for range in ranges {
            if let Some(last_end) = last_end {
                if range.start < last_end {
                    continue;
                }
            }
            last_end = Some(range.end);
            let text = match direction {
                IndentDirection::Indent => tab_indent.to_string(),
                IndentDirection::Outdent => String::new(),
            };
            edits.push((range, text));
        }

        // Shift every cursor by the surviving edits before (or at) it. Cursors
        // whose own edit was dropped or not applicable keep their position.
        let mut new_selections: Vec<CursorSelection> = Vec::with_capacity(self.selections.len());
        for sel in self.selections.iter() {
            let cursor = sel.cursor_offset();
            let new_offset = match direction {
                IndentDirection::Indent => {
                    let inserted_before = edits
                        .iter()
                        .filter(|(range, _)| range.start <= cursor)
                        .count();
                    cursor + inserted_before * tab_len
                }
                IndentDirection::Outdent => {
                    let removed_before: usize = edits
                        .iter()
                        .map(|(range, _)| range.end.min(cursor) - range.start.min(cursor))
                        .sum();
                    cursor - removed_before
                }
            };
            let mut selection = CursorSelection::new(sel.id, new_offset, new_offset);
            selection.column_anchor = None;
            new_selections.push(selection);
        }

        (edits, new_selections)
    }
}

#[derive(Debug, Copy, Clone, PartialEq)]
enum IndentDirection {
    Indent,
    Outdent,
}

/// How much one outdent takes off the front of `line`: a tab, or up to a
/// tab's width of spaces -- so a line indented by less than a full level
/// still comes out to column 0.
fn outdent_len(line: &str, tab: TabSize) -> usize {
    if line.starts_with('\t') {
        1
    } else {
        line.bytes()
            .take(tab.tab_size)
            .take_while(|b| *b == b' ')
            .count()
    }
}

#[cfg(test)]
mod tests {
    use ropey::RopeSlice;

    use super::{TabSize, reindent_paste};

    #[test]
    fn test_tab_size() {
        let tab = TabSize {
            tab_size: 2,
            hard_tabs: false,
        };
        assert_eq!(tab.to_string(), "  ");
        let tab = TabSize {
            tab_size: 4,
            hard_tabs: false,
        };
        assert_eq!(tab.to_string(), "    ");

        let tab = TabSize {
            tab_size: 2,
            hard_tabs: true,
        };
        assert_eq!(tab.to_string(), "\t");
        let tab = TabSize {
            tab_size: 4,
            hard_tabs: true,
        };
        assert_eq!(tab.to_string(), "\t");
    }

    fn spaces(n: usize) -> TabSize {
        TabSize {
            tab_size: n,
            hard_tabs: false,
        }
    }

    #[test]
    fn a_block_copied_after_its_indent_lands_at_the_caret_depth() {
        // Copied from "    a {" starting at `a`, pasted two levels deep.
        let text = "a {\n        b\n    }";
        assert_eq!(
            reindent_paste(text, "        ", Some(4), spaces(4)),
            "a {\n            b\n        }"
        );
        // And back out to the top.
        assert_eq!(
            reindent_paste(text, "", Some(4), spaces(4)),
            "a {\n    b\n}"
        );
    }

    #[test]
    fn without_a_record_the_later_lines_set_the_base() {
        let text = "a {\n    b\n}";
        assert_eq!(
            reindent_paste(text, "    ", None, spaces(4)),
            "a {\n        b\n    }"
        );
    }

    #[test]
    fn whole_lines_lose_the_indent_the_caret_already_supplies() {
        let text = "    a\n        b\n";
        assert_eq!(
            reindent_paste(text, "  ", Some(4), spaces(4)),
            "a\n      b\n  ",
            "the last line is where the text after the caret continues"
        );
        // A first line deeper than the rest keeps its extra.
        assert_eq!(
            reindent_paste("        b\n    }", "  ", None, spaces(4)),
            "    b\n  }"
        );
    }

    #[test]
    fn whole_lines_at_column_zero_and_single_lines_paste_as_copied() {
        assert_eq!(
            reindent_paste("    a\n        b\n", "", Some(4), spaces(4)),
            "    a\n        b\n"
        );
        assert_eq!(
            reindent_paste("    foo", "  ", Some(4), spaces(4)),
            "    foo"
        );
    }

    #[test]
    fn mid_line_the_block_follows_its_line() {
        assert_eq!(
            // Copied from "    let a = x\n    y", into a line one level deeper.
            reindent_paste("x\n    y", "        let a = ", Some(4), spaces(4)),
            "x\n        y"
        );
    }

    #[test]
    fn blank_lines_stay_blank_and_crlf_survives() {
        assert_eq!(
            reindent_paste("a\r\n  \r\n    b\r\nc", "    ", Some(0), spaces(4)),
            "a\r\n\r\n        b\r\n    c"
        );
    }

    #[test]
    fn hard_tabs_are_rewritten_in_tabs() {
        let tab = TabSize {
            tab_size: 4,
            hard_tabs: true,
        };
        assert_eq!(
            reindent_paste("a\n      b", "\t", Some(0), tab),
            "a\n\t\t  b"
        );
    }

    #[test]
    fn test_tab_size_indent_count() {
        let tab = TabSize {
            tab_size: 4,
            hard_tabs: false,
        };
        assert_eq!(tab.indent_count(&RopeSlice::from("abc")), 0);
        assert_eq!(tab.indent_count(&RopeSlice::from("  abc")), 2);
        assert_eq!(tab.indent_count(&RopeSlice::from("    abc")), 4);
        assert_eq!(tab.indent_count(&RopeSlice::from("\tabc")), 4);
        assert_eq!(tab.indent_count(&RopeSlice::from("  \tabc")), 4);
        assert_eq!(tab.indent_count(&RopeSlice::from(" \t abc  ")), 5);
        assert_eq!(tab.indent_count(&RopeSlice::from(" \t \tabc")), 8);
        assert_eq!(tab.indent_count(&RopeSlice::from("    \tabc")), 8);
        assert_eq!(tab.indent_count(&RopeSlice::from("abc")), 0);
    }
}

/// Tab size only means something where there is more than one line to indent.
impl<M: crate::input::MultiLineMode> InputBaseState<M> {
    /// Set the tab size for the input.
    #[doc(hidden)]
    pub fn tab_size(mut self, tab: TabSize) -> Self {
        match &mut self.mode {
            LayoutMode::PlainText { tab: t, .. } => *t = tab,
            LayoutMode::CodeEditor { tab: t, .. } => *t = tab,
            _ => {}
        }
        self
    }

    pub fn set_tab_size(&mut self, tab: TabSize, cx: &mut Context<Self>) {
        match &mut self.mode {
            LayoutMode::PlainText { tab: value, .. }
            | LayoutMode::CodeEditor { tab: value, .. } => *value = tab,
            _ => {}
        }
        cx.notify();
    }
}
