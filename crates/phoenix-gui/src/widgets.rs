//! Small shared views: tooltips, the tab drag preview and a single-line text input.

use std::ops::Range;

use gpui::{
    AnyView, App, AppContext, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, InteractiveElement, IntoElement, KeyDownEvent, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, ParentElement, Pixels, Point, Render,
    ShapedLine, SharedString, Style, Styled, TextRun, UTF16Selection, UnderlineStyle, Window, div,
    fill, point, px, relative, size,
};

use crate::shell::HEADER_FONT_SIZE_PX;
use crate::theme::{PAGE_FONT_FAMILY, ThemePalette};

/// A plain text tooltip in the theme's floating-surface colors.
pub struct TextTooltip {
    text: SharedString,
    palette: &'static ThemePalette,
}

impl Render for TextTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        div()
            .font_family(PAGE_FONT_FAMILY)
            .text_size(px(HEADER_FONT_SIZE_PX))
            .px(px(5.0))
            .py(px(2.0))
            .max_w(px(420.0))
            .bg(p.bg_elevated.to_gpui())
            .border_1()
            .border_color(p.border_strong.to_gpui())
            .text_color(p.text_primary.to_gpui())
            .child(self.text.clone())
    }
}

/// Builder for `.tooltip(...)`.
pub fn tooltip(
    text: impl Into<SharedString>,
    palette: &'static ThemePalette,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_window, cx| {
        cx.new(|_| TextTooltip {
            text: text.clone(),
            palette,
        })
        .into()
    }
}

/// Drag payload and preview of a tab being reordered.
#[derive(Clone)]
pub struct DraggedTab {
    pub id: u64,
    pub label: SharedString,
    pub palette: &'static ThemePalette,
}

impl Render for DraggedTab {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        div()
            .font_family(PAGE_FONT_FAMILY)
            .text_size(px(HEADER_FONT_SIZE_PX))
            .h(px(19.0))
            .max_w(px(190.0))
            .px(px(5.0))
            .flex()
            .items_center()
            .opacity(0.6)
            .bg(p.bg_surface.to_gpui())
            .border_1()
            .border_color(p.xt_header_border.to_gpui())
            .text_color(p.text_primary.to_gpui())
            .overflow_hidden()
            .whitespace_nowrap()
            .child(self.label.clone())
    }
}

// ------------------------------------------------------------------ text input --

/// Editing state of a single-line input: UTF-8 text plus a selection in byte offsets
/// (always on char boundaries). Pure, so the editing rules are unit-tested.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextBuffer {
    pub text: String,
    /// Selected byte range (`start..start` = caret).
    pub selected: Range<usize>,
    /// The caret is at `selected.start` (selection made leftwards).
    pub reversed: bool,
    /// IME composition range.
    pub marked: Option<Range<usize>>,
}

impl TextBuffer {
    pub fn new(text: &str) -> Self {
        let len = text.len();
        Self {
            text: text.to_owned(),
            selected: len..len,
            reversed: false,
            marked: None,
        }
    }

    pub fn cursor(&self) -> usize {
        if self.reversed {
            self.selected.start
        } else {
            self.selected.end
        }
    }

    pub(crate) fn prev_boundary(&self, offset: usize) -> usize {
        self.text[..offset]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    pub(crate) fn next_boundary(&self, offset: usize) -> usize {
        self.text[offset..]
            .chars()
            .next()
            .map_or(self.text.len(), |c| offset + c.len_utf8())
    }

    pub(crate) fn clamp(&self, offset: usize) -> usize {
        let mut o = offset.min(self.text.len());
        while !self.text.is_char_boundary(o) {
            o -= 1;
        }
        o
    }

    pub fn move_to(&mut self, offset: usize) {
        let o = self.clamp(offset);
        self.selected = o..o;
        self.reversed = false;
    }

    pub fn select_to(&mut self, offset: usize) {
        let o = self.clamp(offset);
        if self.reversed {
            self.selected.start = o;
        } else {
            self.selected.end = o;
        }
        if self.selected.end < self.selected.start {
            self.reversed = !self.reversed;
            self.selected = self.selected.end..self.selected.start;
        }
    }

    pub fn left(&mut self, select: bool) {
        if select {
            self.select_to(self.prev_boundary(self.cursor()));
        } else if self.selected.is_empty() {
            self.move_to(self.prev_boundary(self.cursor()));
        } else {
            self.move_to(self.selected.start);
        }
    }

    pub fn right(&mut self, select: bool) {
        if select {
            self.select_to(self.next_boundary(self.cursor()));
        } else if self.selected.is_empty() {
            self.move_to(self.next_boundary(self.cursor()));
        } else {
            self.move_to(self.selected.end);
        }
    }

    pub fn home(&mut self, select: bool) {
        if select {
            self.select_to(0);
        } else {
            self.move_to(0);
        }
    }

    pub fn end(&mut self, select: bool) {
        let len = self.text.len();
        if select {
            self.select_to(len);
        } else {
            self.move_to(len);
        }
    }

    pub fn select_all(&mut self) {
        self.selected = 0..self.text.len();
        self.reversed = false;
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selected.clone()]
    }

    /// Replaces `range` (or the marked text, or the selection) with `new_text`.
    pub fn replace(&mut self, range: Option<Range<usize>>, new_text: &str) {
        let clean: String = new_text
            .chars()
            .filter(|c| *c != '\n' && *c != '\r')
            .collect();
        self.replace_clean(range, &clean);
    }

    /// Like [`Self::replace`] but keeps line breaks (`\r\n` / `\r` become `\n`), for the
    /// multi-line [`crate::textarea::TextArea`].
    pub fn replace_multiline(&mut self, range: Option<Range<usize>>, new_text: &str) {
        let clean = new_text.replace("\r\n", "\n").replace('\r', "\n");
        self.replace_clean(range, &clean);
    }

    fn replace_clean(&mut self, range: Option<Range<usize>>, clean: &str) {
        let range = range
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selected.clone());
        let start = self.clamp(range.start);
        let end = self.clamp(range.end.max(start));
        self.text.replace_range(start..end, clean);
        let caret = start + clean.len();
        self.selected = caret..caret;
        self.reversed = false;
        self.marked = None;
    }

    pub fn backspace(&mut self) -> bool {
        if self.selected.is_empty() {
            let prev = self.prev_boundary(self.cursor());
            if prev == self.cursor() {
                return false;
            }
            self.select_to(prev);
        }
        self.replace(None, "");
        true
    }

    pub fn delete(&mut self) -> bool {
        if self.selected.is_empty() {
            let next = self.next_boundary(self.cursor());
            if next == self.cursor() {
                return false;
            }
            self.select_to(next);
        }
        self.replace(None, "");
        true
    }

    /// Deletes the word before the caret (`Ctrl+Backspace`).
    pub fn delete_word_back(&mut self) -> bool {
        if !self.selected.is_empty() {
            self.replace(None, "");
            return true;
        }
        let cursor = self.cursor();
        let before = &self.text[..cursor];
        let trimmed = before.trim_end();
        let start = trimmed
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map_or(0, |(i, c)| i + c.len_utf8());
        if start == cursor {
            return false;
        }
        self.replace(Some(start..cursor), "");
        true
    }

    pub fn offset_to_utf16(&self, offset: usize) -> usize {
        self.text[..self.clamp(offset)].encode_utf16().count()
    }

    pub fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf16 = 0;
        for (i, c) in self.text.char_indices() {
            if utf16 >= offset {
                return i;
            }
            utf16 += c.len_utf16();
        }
        self.text.len()
    }

    pub fn range_to_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(r.start)..self.offset_to_utf16(r.end)
    }

    pub fn range_from_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(r.start)..self.offset_from_utf16(r.end)
    }
}

/// What a [`TextInput`] reports to its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextInputEvent {
    Changed(String),
    /// Enter.
    Submit(String),
    /// Esc: the owner usually moves focus away.
    Escape,
}

/// A minimal single-line text input with real platform text input (IME, dead keys, paste).
pub struct TextInput {
    focus: FocusHandle,
    pub buffer: TextBuffer,
    placeholder: SharedString,
    palette: &'static ThemePalette,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    selecting: bool,
}

impl EventEmitter<TextInputEvent> for TextInput {}

impl Focusable for TextInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextInput {
    pub fn new(
        placeholder: impl Into<SharedString>,
        palette: &'static ThemePalette,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus: cx.focus_handle(),
            buffer: TextBuffer::default(),
            placeholder: placeholder.into(),
            palette,
            last_layout: None,
            last_bounds: None,
            selecting: false,
        }
    }

    pub fn text(&self) -> &str {
        &self.buffer.text
    }

    pub fn set_palette(&mut self, palette: &'static ThemePalette) {
        self.palette = palette;
    }

    /// Replaces the whole text (no `Changed` event).
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.buffer = TextBuffer::new(text);
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    fn changed(&mut self, before: &str, window: &mut Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus);
        if self.buffer.text != before {
            cx.emit(TextInputEvent::Changed(self.buffer.text.clone()));
        }
        cx.notify();
    }

    fn selection_moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let m = ks.modifiers;
        let ctrl = m.control || m.platform;
        let before = self.buffer.text.clone();
        let handled = match ks.key.as_str() {
            "backspace" => {
                if ctrl {
                    self.buffer.delete_word_back();
                } else {
                    self.buffer.backspace();
                }
                self.changed(&before, window, cx);
                true
            }
            "delete" => {
                self.buffer.delete();
                self.changed(&before, window, cx);
                true
            }
            "left" => {
                self.buffer.left(m.shift);
                self.selection_moved(window, cx);
                true
            }
            "right" => {
                self.buffer.right(m.shift);
                self.selection_moved(window, cx);
                true
            }
            "home" => {
                self.buffer.home(m.shift);
                self.selection_moved(window, cx);
                true
            }
            "end" => {
                self.buffer.end(m.shift);
                self.selection_moved(window, cx);
                true
            }
            "a" if ctrl => {
                self.buffer.select_all();
                self.selection_moved(window, cx);
                true
            }
            "c" | "x" if ctrl => {
                if !self.buffer.selected.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        self.buffer.selected_text().to_owned(),
                    ));
                    if ks.key == "x" {
                        self.buffer.replace(None, "");
                        self.changed(&before, window, cx);
                    }
                }
                true
            }
            "v" if ctrl => {
                if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    self.buffer.replace(None, &text.replace('\n', " "));
                    self.changed(&before, window, cx);
                }
                true
            }
            "enter" => {
                cx.emit(TextInputEvent::Submit(self.buffer.text.clone()));
                true
            }
            "escape" => {
                cx.emit(TextInputEvent::Escape);
                true
            }
            _ => false,
        };
        if handled {
            cx.stop_propagation();
        }
    }

    fn index_for_position(&self, position: Point<Pixels>) -> usize {
        let (Some(bounds), Some(line)) = (self.last_bounds, self.last_layout.as_ref()) else {
            return self.buffer.text.len();
        };
        if self.buffer.text.is_empty() || position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.buffer.text.len();
        }
        line.closest_index_for_x(position.x - bounds.left())
    }

    fn on_mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.selecting = true;
        let idx = self.index_for_position(e.position);
        if e.modifiers.shift {
            self.buffer.select_to(idx);
        } else {
            self.buffer.move_to(idx);
        }
        self.selection_moved(window, cx);
    }

    fn on_mouse_move(&mut self, e: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.selecting {
            self.buffer.select_to(self.index_for_position(e.position));
            self.selection_moved(window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        self.selecting = false;
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.buffer.range_from_utf16(&range_utf16);
        actual.replace(self.buffer.range_to_utf16(&range));
        Some(self.buffer.text[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.buffer.range_to_utf16(&self.buffer.selected),
            reversed: self.buffer.reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.buffer
            .marked
            .as_ref()
            .map(|r| self.buffer.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.buffer.text.clone();
        let range = range_utf16.map(|r| self.buffer.range_from_utf16(&r));
        self.buffer.replace(range, text);
        self.changed(&before, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.buffer.text.clone();
        let range = range_utf16
            .map(|r| self.buffer.range_from_utf16(&r))
            .or_else(|| self.buffer.marked.clone())
            .unwrap_or_else(|| self.buffer.selected.clone());
        self.buffer.replace(Some(range.clone()), new_text);
        let start = range.start;
        if !new_text.is_empty() {
            self.buffer.marked = Some(start..start + new_text.len());
        }
        if let Some(sel) = new_selected_utf16 {
            let base = self.buffer.offset_to_utf16(start);
            let a = self.buffer.offset_from_utf16(base + sel.start);
            let b = self.buffer.offset_from_utf16(base + sel.end);
            self.buffer.selected = a..b;
        }
        self.changed(&before, window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let line = self.last_layout.as_ref()?;
        let range = self.buffer.range_from_utf16(&range_utf16);
        Some(Bounds::from_corners(
            point(bounds.left() + line.x_for_index(range.start), bounds.top()),
            point(bounds.left() + line.x_for_index(range.end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let local = self.last_bounds?.localize(&p)?;
        let line = self.last_layout.as_ref()?;
        Some(
            self.buffer
                .offset_to_utf16(line.closest_index_for_x(local.x)),
        )
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.selected = self.buffer.range_from_utf16(&range_utf16);
        self.buffer.reversed = false;
        self.selection_moved(window, cx);
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.buffer.text.encode_utf16().count())
    }
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("text-input")
            .flex()
            .items_center()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .child(TextLine { input: cx.entity() })
    }
}

/// Paints the input's line, selection and caret, and registers the platform input handler.
struct TextLine {
    input: Entity<TextInput>,
}

struct TextLinePrepaint {
    line: ShapedLine,
    caret: Option<PaintQuad>,
    selection: Option<PaintQuad>,
}

impl Element for TextLine {
    type RequestLayoutState = ();
    type PrepaintState = TextLinePrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> TextLinePrepaint {
        let input = self.input.read(cx);
        let p = input.palette;
        let style = window.text_style();
        let empty = input.buffer.text.is_empty();
        let (text, color): (SharedString, _) = if empty {
            (
                input.placeholder.clone(),
                p.text_placeholder.to_gpui().into(),
            )
        } else {
            (input.buffer.text.clone().into(), style.color)
        };
        let base = TextRun {
            len: text.len(),
            font: style.font(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = match input.buffer.marked.as_ref().filter(|_| !empty) {
            Some(m) => [
                TextRun {
                    len: m.start,
                    ..base.clone()
                },
                TextRun {
                    len: m.end - m.start,
                    underline: Some(UnderlineStyle {
                        color: Some(base.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..base.clone()
                },
                TextRun {
                    len: text.len() - m.end,
                    ..base
                },
            ]
            .into_iter()
            .filter(|r| r.len > 0)
            .collect(),
            None => vec![base],
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(text, font_size, &runs, None);
        let sel = input.buffer.selected.clone();
        let (selection, caret) = if empty || sel.is_empty() {
            let x = if empty {
                px(0.)
            } else {
                line.x_for_index(input.buffer.cursor())
            };
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(bounds.left() + x, bounds.top()),
                        size(px(1.), bounds.size.height),
                    ),
                    p.text_primary.to_gpui(),
                )),
            )
        } else {
            (
                Some(fill(
                    Bounds::from_corners(
                        point(bounds.left() + line.x_for_index(sel.start), bounds.top()),
                        point(bounds.left() + line.x_for_index(sel.end), bounds.bottom()),
                    ),
                    p.selection_bg.to_gpui(),
                )),
                None,
            )
        };
        TextLinePrepaint {
            line,
            caret,
            selection,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _layout: &mut (),
        prepaint: &mut TextLinePrepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.input.read(cx).focus.clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        if let Some(sel) = prepaint.selection.take() {
            window.paint_quad(sel);
        }
        let line = prepaint.line.clone();
        let _ = line.paint(
            bounds.origin,
            window.line_height(),
            gpui::TextAlign::Left,
            None,
            window,
            cx,
        );
        if focus.is_focused(window)
            && let Some(caret) = prepaint.caret.take()
        {
            window.paint_quad(caret);
        }
        self.input.update(cx, |input, _| {
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_moving_and_deleting() {
        let mut b = TextBuffer::default();
        b.replace(None, "héllo");
        assert_eq!((b.text.as_str(), b.cursor()), ("héllo", 6));
        b.left(false);
        b.left(false);
        b.replace(None, "X");
        assert_eq!(b.text, "hélXlo");
        assert!(b.backspace());
        assert_eq!(b.text, "héllo");
        b.home(false);
        assert!(!b.backspace(), "nothing before the caret");
        b.right(false);
        b.right(false);
        assert_eq!(b.cursor(), 3, "é is two bytes");
        assert!(b.delete());
        assert_eq!(b.text, "hélo");
        b.end(false);
        assert!(!b.delete());
        b.replace(None, "\nnew\r\nline");
        assert_eq!(b.text, "hélonewline", "single line: newlines dropped");
    }

    #[test]
    fn selections() {
        let mut b = TextBuffer::new("abcdef");
        b.left(true);
        b.left(true);
        assert_eq!(b.selected, 4..6);
        assert_eq!(b.selected_text(), "ef");
        b.left(false);
        assert_eq!(b.selected, 4..4, "left collapses to the start");
        b.right(true);
        b.right(true);
        b.home(true);
        assert_eq!((b.selected.clone(), b.reversed), (0..4, true));
        b.replace(None, "Z");
        assert_eq!(b.text, "Zef");
        b.select_all();
        assert!(b.backspace());
        assert_eq!(b.text, "");
        let mut w = TextBuffer::new("one two  ");
        assert!(w.delete_word_back());
        assert_eq!(w.text, "one ");
        assert!(w.delete_word_back());
        assert_eq!(w.text, "");
        assert!(!w.delete_word_back());
    }

    #[test]
    fn utf16_conversions_for_the_platform_input_handler() {
        let b = TextBuffer::new("a😀é");
        assert_eq!(b.offset_to_utf16(1), 1);
        assert_eq!(b.offset_to_utf16(5), 3, "emoji = 2 UTF-16 units");
        assert_eq!(b.offset_from_utf16(3), 5);
        assert_eq!(b.offset_from_utf16(99), b.text.len());
        assert_eq!(b.range_to_utf16(&(0..b.text.len())), 0..4);
        assert_eq!(b.range_from_utf16(&(1..3)), 1..5);
        let mut m = TextBuffer::new("ab");
        m.marked = Some(1..2);
        m.replace(None, "ü");
        assert_eq!(m.text, "aü");
        assert_eq!(m.marked, None);
    }
}
