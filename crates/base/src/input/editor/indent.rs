use crate::input::InputModeKind;
use crate::input::{
    Indent, IndentInline, InputBaseState, Outdent, OutdentInline, RopeExt, element::TextElement,
    layout::LastLayout, mode::LayoutMode,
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
                '\t' => count += self.tab_size,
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

impl<M: InputModeKind> TextElement<M> {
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
    ) -> Option<Path<Pixels>> {
        if !state.is_multi_line() || !state.mode.has_indent_guides() {
            return None;
        }

        let indent_width =
            self.measure_indent_width(text_style, state.mode.tab_size().tab_size, window);

        let tab_size = state.mode.tab_size();
        let line_height = last_layout.line_height;
        let mut builder = PathBuilder::stroke(px(1.));
        let mut offset_y = last_layout.visible_top;
        let mut last_indents = vec![];

        for (&buffer_line, line_layout) in last_layout
            .visible_buffer_lines
            .iter()
            .zip(last_layout.lines.iter())
        {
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

            offset_y += line_layout.wrapped_lines.len() * line_height;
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

    /// Where a block indent or outdent stops: the selection's end, except
    /// that a selection ending at column 0 (as Shift-Down leaves it) does not
    /// reach into that line.
    fn end_of_lines_of_selection(&self, start_of_lines: usize) -> usize {
        let end = self.selected_range.end;
        let at_line_start = self
            .text
            .line_start_offset(self.text.offset_to_point(end).row)
            == end;
        if !self.selected_range.is_empty() && end > start_of_lines && at_line_start {
            end - 1
        } else {
            end
        }
    }

    pub(super) fn indent(&mut self, block: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_multi_line() || !self.mode.is_indentable() {
            cx.propagate();
            return;
        };

        let tab_indent = self.mode.tab_size().to_string();
        let selected_range = self.selected_range;
        let mut added_len = 0;
        let is_selected = !self.selected_range.is_empty();

        if is_selected || block {
            let start_offset = self.start_of_line_of_selection(window, cx);
            let end_offset = self.end_of_lines_of_selection(start_offset);
            let mut offset = start_offset;

            let selected_text = self.text.slice(start_offset..end_offset).to_string();
            let several = selected_text.contains('\n');

            for line in selected_text.split('\n') {
                // Indenting a run of lines leaves its empty ones empty.
                if several && line.trim_end_matches('\r').is_empty() {
                    offset += line.len() + 1;
                    continue;
                }
                self.replace_text_in_range_silent(
                    Some(self.range_to_utf16(&(offset..offset))),
                    &tab_indent,
                    window,
                    cx,
                );
                added_len += tab_indent.len();
                // +1 for "\n", the `\r` is included in the `line`.
                offset += line.len() + tab_indent.len() + 1;
            }

            if is_selected {
                self.selected_range = (start_offset..selected_range.end + added_len).into();
            } else {
                self.selected_range =
                    (selected_range.start + added_len..selected_range.end + added_len).into();
            }
        } else {
            // Selected none
            let offset = self.selected_range.start;
            self.replace_text_in_range_silent(
                Some(self.range_to_utf16(&(offset..offset))),
                &tab_indent,
                window,
                cx,
            );
            added_len = tab_indent.len();

            self.selected_range =
                (selected_range.start + added_len..selected_range.end + added_len).into();
        }
    }

    pub(super) fn outdent(&mut self, block: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_multi_line() || !self.mode.is_indentable() {
            cx.propagate();
            return;
        };

        let tab = self.mode.tab_size();
        let selected_range = self.selected_range;
        let mut removed_len = 0;
        let is_selected = !self.selected_range.is_empty();

        if is_selected || block {
            let start_offset = self.start_of_line_of_selection(window, cx);
            let end_offset = self.end_of_lines_of_selection(start_offset);
            let mut offset = start_offset;

            let selected_text = self.text.slice(start_offset..end_offset).to_string();

            for line in selected_text.split('\n') {
                let len = outdent_len(line, tab);
                if len > 0 {
                    self.replace_text_in_range_silent(
                        Some(self.range_to_utf16(&(offset..offset + len))),
                        "",
                        window,
                        cx,
                    );
                    removed_len += len;
                }
                // +1 for "\n"
                offset += line.len() - len + 1;
            }

            if is_selected {
                self.selected_range =
                    (start_offset..selected_range.end.saturating_sub(removed_len)).into();
            } else {
                self.selected_range = (selected_range.start.saturating_sub(removed_len)
                    ..selected_range.end.saturating_sub(removed_len))
                    .into();
            }
        } else {
            // Selected none
            let cursor = self.selected_range.start;
            let line_start = self
                .text
                .line_start_offset(self.text.offset_to_point(cursor).row);
            let line = self
                .text
                .slice(
                    line_start
                        ..self
                            .text
                            .line_end_offset(self.text.offset_to_point(cursor).row),
                )
                .to_string();
            let len = outdent_len(&line, tab);
            if len > 0 {
                self.replace_text_in_range_silent(
                    Some(self.range_to_utf16(&(line_start..line_start + len))),
                    "",
                    window,
                    cx,
                );
                // A caret inside the removed indent lands where it began.
                let new_offset = cursor.saturating_sub(len).max(line_start);
                self.selected_range = (new_offset..new_offset).into();
            }
        }
    }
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
        assert_eq!(tab.indent_count(&RopeSlice::from("  \tabc")), 6);
        assert_eq!(tab.indent_count(&RopeSlice::from(" \t abc  ")), 6);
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
