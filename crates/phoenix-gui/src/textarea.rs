//! A multi-line, word-wrapping text area with real platform text input (IME composition,
//! dead keys, paste) and mouse/keyboard selection: the Quick Reply comment box (Step 5.4).
//!
//! Editing reuses [`TextBuffer`] (UTF-8 text + byte selection, UTF-16 conversions for the
//! platform input handler); [`TextBuffer::replace_multiline`] keeps line breaks. Layout uses
//! GPUI's `shape_text` with the box width as wrap width; the shaped lines of the last paint
//! map pixels ⇄ offsets for clicks, `Up`/`Down` and IME candidate windows. The box has the
//! height its parent gives it and scrolls internally to keep the caret in view.

use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    GlobalElementId, InteractiveElement, IntoElement, KeyDownEvent, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, ParentElement, Pixels, Point, Render,
    ScrollEvent, SharedString, Style, Styled, TextRun, UTF16Selection, UnderlineStyle, Window,
    WrappedLine, div, fill, point, px, relative, size,
};

use crate::theme::ThemePalette;
use crate::widgets::TextBuffer;

/// Inner padding of the text inside the box.
const PAD_PX: f32 = 3.0;

/// What a [`TextArea`] reports to its owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextAreaEvent {
    Changed(String),
}

// ------------------------------------------------------------- pure helpers --

/// Byte range of the logical line (between `\n`s) containing `offset`.
pub fn line_range(text: &str, offset: usize) -> Range<usize> {
    let offset = offset.min(text.len());
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    start..end
}

/// The offset one logical line up (`delta < 0`) or down, keeping the char column; used when
/// no layout is known yet (before the first paint).
pub fn vertical_move_logical(text: &str, offset: usize, delta: isize) -> usize {
    let cur = line_range(text, offset);
    let col = text[cur.start..offset.min(text.len())].chars().count();
    let target = if delta < 0 {
        if cur.start == 0 {
            return 0;
        }
        line_range(text, cur.start - 1)
    } else {
        if cur.end >= text.len() {
            return text.len();
        }
        line_range(text, cur.end + 1)
    };
    let line = &text[target.clone()];
    target.start + line.char_indices().nth(col).map_or(line.len(), |(i, _)| i)
}

/// Start offsets of the logical lines of `text` (`shape_text` yields one wrapped line each).
pub fn logical_line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    starts
}

/// Moves the caret to the start (`-1`) or end (`+1`) of the word next to it (`Ctrl+Left/Right`).
pub fn word_boundary(text: &str, offset: usize, dir: isize) -> usize {
    let offset = offset.min(text.len());
    if dir < 0 {
        let before = &text[..offset];
        let trimmed = before.trim_end();
        trimmed
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map_or(0, |(i, c)| i + c.len_utf8())
    } else {
        let after = &text[offset..];
        let skip_ws = after.len() - after.trim_start().len();
        let rest = &after[skip_ws..];
        offset
            + skip_ws
            + rest
                .char_indices()
                .find(|(_, c)| c.is_whitespace())
                .map_or(rest.len(), |(i, _)| i)
    }
}

// ----------------------------------------------------------------- layout --

/// The shaped lines of the last paint, for pixel ⇄ offset mapping.
struct AreaLayout {
    lines: Vec<WrappedLine>,
    /// Byte offset where each logical line starts.
    starts: Vec<usize>,
    /// Top of each logical line relative to the text origin (before scrolling).
    tops: Vec<Pixels>,
    line_height: Pixels,
    /// Top-left of the text (inside the padding, before scrolling).
    origin: Point<Pixels>,
    scroll: Pixels,
    total_height: Pixels,
}

impl AreaLayout {
    fn build(lines: Vec<WrappedLine>, text: &str, line_height: Pixels) -> Self {
        let starts = logical_line_starts(text);
        let mut tops = Vec::with_capacity(lines.len());
        let mut y = px(0.);
        for l in &lines {
            tops.push(y);
            y += line_height * (l.wrap_boundaries().len() + 1) as f32;
        }
        Self {
            lines,
            starts,
            tops,
            line_height,
            origin: point(px(0.), px(0.)),
            scroll: px(0.),
            total_height: y.max(line_height),
        }
    }

    fn line_of(&self, offset: usize) -> usize {
        match self.starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        }
        .min(self.lines.len().saturating_sub(1))
    }

    /// Position of `offset` relative to the text origin (unscrolled).
    fn local_position(&self, offset: usize) -> Point<Pixels> {
        if self.lines.is_empty() {
            return point(px(0.), px(0.));
        }
        let i = self.line_of(offset);
        let local = offset
            .saturating_sub(self.starts[i])
            .min(self.lines[i].len());
        let p = self.lines[i]
            .position_for_index(local, self.line_height)
            .unwrap_or_default();
        point(p.x, p.y + self.tops[i])
    }

    /// Window position of `offset`.
    fn window_position(&self, offset: usize) -> Point<Pixels> {
        let p = self.local_position(offset);
        point(self.origin.x + p.x, self.origin.y + p.y - self.scroll)
    }

    /// Offset closest to a window position.
    fn offset_for_window_position(&self, pos: Point<Pixels>) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let local_y = pos.y - self.origin.y + self.scroll;
        let x = pos.x - self.origin.x;
        if local_y < px(0.) {
            return 0;
        }
        let i = self
            .tops
            .iter()
            .rposition(|t| *t <= local_y)
            .unwrap_or_default();
        let y_in = local_y - self.tops[i];
        let idx = match self.lines[i]
            .closest_index_for_position(point(x.max(px(0.)), y_in), self.line_height)
        {
            Ok(v) | Err(v) => v,
        };
        self.starts[i] + idx.min(self.lines[i].len())
    }
}

// ------------------------------------------------------------------- view --

/// Multi-line text area (see the module docs).
pub struct TextArea {
    focus: FocusHandle,
    pub buffer: TextBuffer,
    placeholder: SharedString,
    palette: &'static ThemePalette,
    layout: Option<Rc<AreaLayout>>,
    scroll: Pixels,
    selecting: bool,
    /// Sticky x for `Up`/`Down`.
    goal_x: Option<Pixels>,
}

impl EventEmitter<TextAreaEvent> for TextArea {}

impl Focusable for TextArea {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextArea {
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
            layout: None,
            scroll: px(0.),
            selecting: false,
            goal_x: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.buffer.text
    }

    pub fn set_palette(&mut self, palette: &'static ThemePalette) {
        self.palette = palette;
    }

    pub fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    /// Replaces the whole buffer (caret/selection included) and reports the change.
    pub fn set_buffer(&mut self, buffer: TextBuffer, cx: &mut Context<Self>) {
        let changed = buffer.text != self.buffer.text;
        self.buffer = buffer;
        self.goal_x = None;
        if changed {
            cx.emit(TextAreaEvent::Changed(self.buffer.text.clone()));
        }
        cx.notify();
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.set_buffer(TextBuffer::new(text), cx);
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    fn changed(&mut self, before: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.goal_x = None;
        window.notify_text_input_changed(&self.focus);
        if self.buffer.text != before {
            cx.emit(TextAreaEvent::Changed(self.buffer.text.clone()));
        }
        cx.notify();
    }

    fn selection_moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn vertical(&mut self, delta: isize, select: bool) {
        let cursor = self.buffer.cursor();
        let target = match self.layout.as_ref() {
            Some(l) => {
                let p = l.local_position(cursor);
                let x = *self.goal_x.get_or_insert(p.x);
                let y = p.y + l.line_height * (delta as f32) + l.line_height * 0.5;
                if y < px(0.) {
                    0
                } else if y > l.total_height {
                    self.buffer.text.len()
                } else {
                    l.offset_for_window_position(point(l.origin.x + x, l.origin.y + y - l.scroll))
                }
            }
            None => vertical_move_logical(&self.buffer.text, cursor, delta),
        };
        if select {
            self.buffer.select_to(target);
        } else {
            self.buffer.move_to(target);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let m = ks.modifiers;
        let ctrl = m.control || m.platform;
        let before = self.buffer.text.clone();
        let keep_goal = matches!(ks.key.as_str(), "up" | "down");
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
            "left" if ctrl => {
                let t = word_boundary(&self.buffer.text, self.buffer.cursor(), -1);
                move_or_select(&mut self.buffer, t, m.shift);
                self.selection_moved(window, cx);
                true
            }
            "right" if ctrl => {
                let t = word_boundary(&self.buffer.text, self.buffer.cursor(), 1);
                move_or_select(&mut self.buffer, t, m.shift);
                self.selection_moved(window, cx);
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
            "up" | "down" => {
                self.vertical(if ks.key == "up" { -1 } else { 1 }, m.shift);
                self.selection_moved(window, cx);
                true
            }
            "home" => {
                let t = if ctrl {
                    0
                } else {
                    line_range(&self.buffer.text, self.buffer.cursor()).start
                };
                move_or_select(&mut self.buffer, t, m.shift);
                self.selection_moved(window, cx);
                true
            }
            "end" => {
                let t = if ctrl {
                    self.buffer.text.len()
                } else {
                    line_range(&self.buffer.text, self.buffer.cursor()).end
                };
                move_or_select(&mut self.buffer, t, m.shift);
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
                    self.buffer.replace_multiline(None, &text);
                    self.changed(&before, window, cx);
                }
                true
            }
            // Ctrl/Alt+Enter bubble up (XT "Submit QR" is Ctrl+Enter).
            "enter" if !ctrl && !m.alt => {
                self.buffer.replace_multiline(None, "\n");
                self.changed(&before, window, cx);
                true
            }
            "tab" if !ctrl && !m.alt => false,
            _ => false,
        };
        if !keep_goal && handled {
            self.goal_x = None;
        }
        if handled {
            cx.stop_propagation();
        }
    }

    fn index_for_position(&self, position: Point<Pixels>) -> usize {
        match self.layout.as_ref() {
            Some(l) => l.offset_for_window_position(position),
            None => self.buffer.text.len(),
        }
    }

    fn on_mouse_down(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.selecting = true;
        self.goal_x = None;
        let idx = self.index_for_position(e.position);
        if e.modifiers.shift {
            self.buffer.select_to(idx);
        } else if e.click_count >= 2 {
            let text = &self.buffer.text;
            let range = if e.click_count >= 3 {
                line_range(text, idx)
            } else {
                word_boundary(text, (idx + 1).min(text.len()), -1)
                    ..word_boundary(text, idx, 1).max(idx)
            };
            self.buffer.move_to(range.start);
            self.buffer.select_to(range.end);
        } else {
            self.buffer.move_to(idx);
        }
        self.selection_moved(window, cx);
    }

    fn on_mouse_move(&mut self, e: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.selecting && e.dragging() {
            self.buffer.select_to(self.index_for_position(e.position));
            self.selection_moved(window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        self.selecting = false;
    }

    fn on_scroll(&mut self, e: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(l) = self.layout.as_ref() else {
            return;
        };
        let dy = e.delta.pixel_delta(window.line_height()).y;
        let max = (l.total_height - l.line_height * 2.0).max(px(0.));
        self.scroll = (self.scroll - dy).clamp(px(0.), max);
        cx.notify();
        cx.stop_propagation();
    }
}

fn move_or_select(buffer: &mut TextBuffer, target: usize, select: bool) {
    if select {
        buffer.select_to(target);
    } else {
        buffer.move_to(target);
    }
}

impl EntityInputHandler for TextArea {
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
        self.buffer.replace_multiline(range, text);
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
        apply_composition(&mut self.buffer, range_utf16, new_text, new_selected_utf16);
        self.changed(&before, window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let l = self.layout.as_ref()?;
        let range = self.buffer.range_from_utf16(&range_utf16);
        let a = l.window_position(range.start);
        let b = l.window_position(range.end);
        let end_x = if b.y == a.y {
            b.x.max(a.x)
        } else {
            a.x + px(1.)
        };
        Some(Bounds::from_corners(a, point(end_x, a.y + l.line_height)))
    }

    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let l = self.layout.as_ref()?;
        Some(self.buffer.offset_to_utf16(l.offset_for_window_position(p)))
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

/// IME `setMarkedText`: replaces the range (or marked text, or selection) with the
/// composition string, marks it, and places the selection inside it (UTF-16 offsets
/// relative to the composition start).
pub fn apply_composition(
    buffer: &mut TextBuffer,
    range_utf16: Option<Range<usize>>,
    new_text: &str,
    new_selected_utf16: Option<Range<usize>>,
) {
    let range = range_utf16
        .map(|r| buffer.range_from_utf16(&r))
        .or_else(|| buffer.marked.clone())
        .unwrap_or_else(|| buffer.selected.clone());
    buffer.replace_multiline(Some(range.clone()), new_text);
    let start = range.start;
    if !new_text.is_empty() {
        buffer.marked = Some(start..start + new_text.len());
    }
    if let Some(sel) = new_selected_utf16 {
        let base = buffer.offset_to_utf16(start);
        let a = buffer.offset_from_utf16(base + sel.start);
        let b = buffer.offset_from_utf16(base + sel.end);
        buffer.selected = a..b;
        buffer.reversed = false;
    }
}

impl Render for TextArea {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("text-area")
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_scroll(cx.listener(Self::on_scroll))
            .child(AreaText { area: cx.entity() })
    }
}

/// Paints the wrapped text, selection and caret, and registers the platform input handler.
struct AreaText {
    area: Entity<TextArea>,
}

struct AreaPrepaint {
    layout: Option<AreaLayout>,
    placeholder: Option<gpui::ShapedLine>,
    quads: Vec<PaintQuad>,
    caret: Option<PaintQuad>,
}

impl Element for AreaText {
    type RequestLayoutState = ();
    type PrepaintState = AreaPrepaint;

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
        style.size.height = relative(1.).into();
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
    ) -> AreaPrepaint {
        let area = self.area.read(cx);
        let p = area.palette;
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let inner = Bounds::from_corners(
            point(bounds.left() + px(PAD_PX), bounds.top() + px(PAD_PX)),
            point(bounds.right() - px(PAD_PX), bounds.bottom() - px(PAD_PX)),
        );
        if area.buffer.text.is_empty() {
            let text = area.placeholder.clone();
            let run = TextRun {
                len: text.len(),
                font: style.font(),
                color: p.text_placeholder.to_gpui().into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window
                .text_system()
                .shape_line(text, font_size, &[run], None);
            let caret = fill(
                Bounds::new(inner.origin, size(px(1.), line_height)),
                p.text_primary.to_gpui(),
            );
            return AreaPrepaint {
                layout: None,
                placeholder: Some(line),
                quads: Vec::new(),
                caret: Some(caret),
            };
        }

        let text: SharedString = area.buffer.text.clone().into();
        let base = TextRun {
            len: text.len(),
            font: style.font(),
            color: style.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs: Vec<TextRun> = match area.buffer.marked.as_ref() {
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
        let lines = window
            .text_system()
            .shape_text(text, font_size, &runs, Some(inner.size.width), None)
            .map(|v| v.into_vec())
            .unwrap_or_default();
        let mut layout = AreaLayout::build(lines, &area.buffer.text, line_height);
        layout.origin = inner.origin;

        // Keep the caret visible.
        let caret_local = layout.local_position(area.buffer.cursor());
        let mut scroll = area.scroll;
        if caret_local.y < scroll {
            scroll = caret_local.y;
        } else if caret_local.y + line_height > scroll + inner.size.height {
            scroll = caret_local.y + line_height - inner.size.height;
        }
        let max_scroll = (layout.total_height - inner.size.height).max(px(0.));
        scroll = scroll.clamp(px(0.), max_scroll.max(px(0.)));
        layout.scroll = scroll;

        let sel = area.buffer.selected.clone();
        let mut quads = Vec::new();
        let caret = if sel.is_empty() {
            let at = layout.window_position(area.buffer.cursor());
            Some(fill(
                Bounds::new(at, size(px(1.), line_height)),
                p.text_primary.to_gpui(),
            ))
        } else {
            let a = layout.window_position(sel.start);
            let b = layout.window_position(sel.end);
            let color = p.selection_bg.to_gpui();
            if a.y == b.y {
                quads.push(fill(
                    Bounds::from_corners(a, point(b.x, b.y + line_height)),
                    color,
                ));
            } else {
                quads.push(fill(
                    Bounds::from_corners(a, point(inner.right(), a.y + line_height)),
                    color,
                ));
                if b.y > a.y + line_height {
                    quads.push(fill(
                        Bounds::from_corners(
                            point(inner.left(), a.y + line_height),
                            point(inner.right(), b.y),
                        ),
                        color,
                    ));
                }
                quads.push(fill(
                    Bounds::from_corners(point(inner.left(), b.y), point(b.x, b.y + line_height)),
                    color,
                ));
            }
            None
        };
        AreaPrepaint {
            layout: Some(layout),
            placeholder: None,
            quads,
            caret,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _layout: &mut (),
        prepaint: &mut AreaPrepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.area.read(cx).focus.clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.area.clone()),
            cx,
        );
        let line_height = window.line_height();
        let focused = focus.is_focused(window);
        let caret = prepaint.caret.take();
        let quads = std::mem::take(&mut prepaint.quads);
        let layout = prepaint.layout.take();
        let placeholder = prepaint.placeholder.take();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for q in quads {
                window.paint_quad(q);
            }
            if let Some(line) = placeholder {
                let origin = point(bounds.left() + px(PAD_PX), bounds.top() + px(PAD_PX));
                let _ = line.paint(origin, line_height, gpui::TextAlign::Left, None, window, cx);
            }
            if let Some(l) = layout.as_ref() {
                for (line, top) in l.lines.iter().zip(&l.tops) {
                    let y = l.origin.y + *top - l.scroll;
                    let h = line_height * (line.wrap_boundaries().len() + 1) as f32;
                    if y + h < bounds.top() || y > bounds.bottom() {
                        continue;
                    }
                    let _ = line.paint(
                        point(l.origin.x, y),
                        line_height,
                        gpui::TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
            }
            if focused && let Some(c) = caret {
                window.paint_quad(c);
            }
        });
        self.area.update(cx, |area, _| {
            if let Some(l) = layout {
                area.scroll = l.scroll;
                area.layout = Some(Rc::new(l));
            } else {
                area.scroll = px(0.);
                area.layout = None;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiline_editing_keeps_newlines() {
        let mut b = TextBuffer::default();
        b.replace_multiline(None, "one\r\ntwo\rthree");
        assert_eq!(b.text, "one\ntwo\nthree");
        b.replace(None, "\nx");
        assert_eq!(
            b.text, "one\ntwo\nthreex",
            "single-line replace still strips"
        );
    }

    #[test]
    fn line_ranges_and_logical_vertical_moves() {
        let t = "ab\ncdef\n\ngh";
        assert_eq!(line_range(t, 0), 0..2);
        assert_eq!(line_range(t, 2), 0..2);
        assert_eq!(line_range(t, 3), 3..7);
        assert_eq!(line_range(t, 8), 8..8);
        assert_eq!(line_range(t, t.len()), 9..11);
        assert_eq!(logical_line_starts(t), vec![0, 3, 8, 9]);
        // Column 1 on line 0 → column 1 on line 1.
        assert_eq!(vertical_move_logical(t, 1, 1), 4);
        // Column 3 on "cdef" → empty line clamps to its start.
        assert_eq!(vertical_move_logical(t, 6, 1), 8);
        assert_eq!(vertical_move_logical(t, 6, -1), 2, "clamped to line end");
        assert_eq!(vertical_move_logical(t, 1, -1), 0, "top line goes home");
        assert_eq!(vertical_move_logical(t, 10, 1), t.len());
        // Multi-byte columns count chars.
        let u = "éé\nabc";
        assert_eq!(vertical_move_logical(u, 4, 1), 7);
    }

    #[test]
    fn word_boundaries() {
        let t = "hello big  world";
        assert_eq!(word_boundary(t, t.len(), -1), 11);
        assert_eq!(word_boundary(t, 11, -1), 6);
        assert_eq!(word_boundary(t, 0, 1), 5);
        assert_eq!(word_boundary(t, 5, 1), 9);
        assert_eq!(word_boundary(t, 9, 1), t.len());
    }

    #[test]
    fn ime_composition_ranges() {
        let mut b = TextBuffer::new("ab\n");
        // Start composing "かな" at the caret, selection at its end.
        apply_composition(&mut b, None, "かな", Some(2..2));
        assert_eq!(b.text, "ab\nかな");
        assert_eq!(b.marked, Some(3..9));
        assert_eq!(b.selected, 9..9);
        assert_eq!(b.range_to_utf16(&b.marked.clone().unwrap()), 3..5);
        // Update the composition (replaces the marked text).
        apply_composition(&mut b, None, "漢字", Some(0..2));
        assert_eq!(b.text, "ab\n漢字");
        assert_eq!(b.selected, 3..9);
        // Commit: replace_multiline on the marked range clears the mark.
        let marked = b.marked.clone();
        b.replace_multiline(marked, "漢字!");
        assert_eq!(b.text, "ab\n漢字!");
        assert_eq!(b.marked, None);
        assert_eq!(b.cursor(), b.text.len());
        // An explicit UTF-16 range (emoji = 2 units).
        let mut e = TextBuffer::new("😀x");
        apply_composition(&mut e, Some(2..3), "y", None);
        assert_eq!(e.text, "😀y");
        assert_eq!(e.marked, Some(4..5));
    }
}
