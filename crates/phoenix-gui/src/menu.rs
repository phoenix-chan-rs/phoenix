//! A reusable dropdown / context menu (Step 5.3): nested submenus, keyboard navigation,
//! closes on an outside click, Esc or the mouse wheel outside it, and stays on screen.
//!
//! The model ([`MenuState`]) is plain data so its keyboard navigation and positioning are
//! unit-tested; [`render_menu`] draws it as a window-sized occluding layer (put it inside a
//! `deferred(..)`), with one absolutely positioned column per open level. The host keeps the
//! state, feeds it [`MenuInput`]s from the element callbacks and keys from its key handler
//! ([`MenuState::key`]), and runs the action of a [`MenuOutcome::Activate`].
//!
//! Metrics follow `.post-menu*` in `src/styles.css`: 12.5px text, `5px 9px` items with 1px
//! gaps, 4px column padding, 1px border, 5px radius, 190px (root) / 215px (submenu) minimum
//! width, 320px maximum, at most 70% of the window tall (scrolls), 10px from the window edges.

use std::rc::Rc;

use gpui::{
    AnyElement, App, InteractiveElement, IntoElement, ParentElement, Pixels, ScrollEvent, Size,
    StatefulInteractiveElement, Styled, Window, anchored, div, point, prelude::*, px,
};

use crate::theme::ThemePalette;

pub const FONT_SIZE_PX: f32 = 12.5;
pub const ITEM_HEIGHT_PX: f32 = 25.0;
pub const ITEM_PAD_X_PX: f32 = 9.0;
pub const GAP_PX: f32 = 1.0;
pub const DIVIDER_HEIGHT_PX: f32 = 9.0;
pub const PAD_PX: f32 = 4.0;
pub const BORDER_PX: f32 = 1.0;
pub const ROOT_MIN_WIDTH_PX: f32 = 190.0;
pub const SUB_MIN_WIDTH_PX: f32 = 215.0;
pub const MAX_WIDTH_PX: f32 = 320.0;
/// Space for the `▸` of a submenu entry (12px gap + the arrow).
pub const ARROW_SPACE_PX: f32 = 22.0;
/// Distance kept from the window edges.
pub const EDGE_MARGIN_PX: f32 = 10.0;
/// Gap between the anchor and the menu.
pub const ANCHOR_GAP_PX: f32 = 4.0;
pub const MAX_HEIGHT_FRACTION: f32 = 0.7;

/// One entry of a menu column.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuEntry<A> {
    Item {
        label: String,
        action: A,
    },
    Submenu {
        label: String,
        children: Vec<MenuEntry<A>>,
    },
    Divider,
}

impl<A> MenuEntry<A> {
    pub fn item(label: impl Into<String>, action: A) -> Self {
        Self::Item {
            label: label.into(),
            action,
        }
    }

    pub fn submenu(label: impl Into<String>, children: Vec<MenuEntry<A>>) -> Self {
        Self::Submenu {
            label: label.into(),
            children,
        }
    }

    pub fn label(&self) -> Option<&str> {
        match self {
            Self::Item { label, .. } | Self::Submenu { label, .. } => Some(label),
            Self::Divider => None,
        }
    }

    fn selectable(&self) -> bool {
        !matches!(self, Self::Divider)
    }

    fn height(&self) -> f32 {
        match self {
            Self::Divider => DIVIDER_HEIGHT_PX,
            _ => ITEM_HEIGHT_PX,
        }
    }
}

/// A rectangle in window coordinates (logical pixels).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
}

/// What a key, click or hover did.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuOutcome<A> {
    /// Nothing to do (unknown key, a divider).
    Ignored,
    /// The highlight or the open submenus changed: repaint.
    Changed,
    /// Close the menu.
    Close,
    /// Run this action (the host closes the menu first).
    Activate(A),
}

/// Callback receiving the rendered menu's pointer input.
pub type MenuInputHandler = Rc<dyn Fn(MenuInput, &mut Window, &mut App)>;

/// Pointer input from the rendered menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuInput {
    Hover { level: usize, ix: usize },
    Click { level: usize, ix: usize },
    Dismiss,
}

/// An open menu: its entries, where it is anchored and which entry is highlighted per level.
#[derive(Debug, Clone)]
pub struct MenuState<A> {
    entries: Vec<MenuEntry<A>>,
    anchor: Rect,
    /// `levels[i]` = the highlighted entry of column `i`; `levels.len()` = open columns.
    /// Column `i + 1` shows the children of the submenu highlighted in column `i`.
    levels: Vec<Option<usize>>,
}

impl<A: Clone> MenuState<A> {
    pub fn new(entries: Vec<MenuEntry<A>>, anchor: Rect) -> Self {
        Self {
            entries,
            anchor,
            levels: vec![None],
        }
    }

    pub fn entries(&self) -> &[MenuEntry<A>] {
        &self.entries
    }

    pub fn anchor(&self) -> Rect {
        self.anchor
    }

    pub fn levels(&self) -> &[Option<usize>] {
        &self.levels
    }

    pub fn open_columns(&self) -> usize {
        self.levels.len()
    }

    /// The entries of column `level` (0 = the root), when that column is open.
    pub fn column(&self, level: usize) -> Option<&[MenuEntry<A>]> {
        if level >= self.levels.len() {
            return None;
        }
        let mut cur: &[MenuEntry<A>] = &self.entries;
        for ix in &self.levels[..level] {
            let ix = (*ix)?;
            match cur.get(ix)? {
                MenuEntry::Submenu { children, .. } => cur = children,
                _ => return None,
            }
        }
        Some(cur)
    }

    fn entry(&self, level: usize, ix: usize) -> Option<&MenuEntry<A>> {
        self.column(level)?.get(ix)
    }

    /// The column keyboard navigation acts on: the deepest one with a highlight.
    pub fn active_level(&self) -> usize {
        self.levels.iter().rposition(Option::is_some).unwrap_or(0)
    }

    /// Mouse over an entry: highlight it and open its submenu (closing deeper ones).
    pub fn hover(&mut self, level: usize, ix: usize) -> bool {
        let Some(entry) = self.entry(level, ix) else {
            return false;
        };
        if !entry.selectable() {
            return false;
        }
        let is_sub = matches!(entry, MenuEntry::Submenu { .. });
        let want_len = level + 1 + usize::from(is_sub);
        if self.levels[level] == Some(ix) && self.levels.len() == want_len {
            return false;
        }
        self.levels.truncate(level + 1);
        self.levels[level] = Some(ix);
        if is_sub {
            self.levels.push(None);
        }
        true
    }

    /// A click: runs an item, toggles a submenu.
    pub fn click(&mut self, level: usize, ix: usize) -> MenuOutcome<A> {
        match self.entry(level, ix) {
            Some(MenuEntry::Item { action, .. }) => MenuOutcome::Activate(action.clone()),
            Some(MenuEntry::Submenu { .. }) => {
                if self.levels[level] == Some(ix) && self.levels.len() > level + 1 {
                    self.levels.truncate(level + 1);
                } else {
                    self.hover(level, ix);
                }
                MenuOutcome::Changed
            }
            Some(MenuEntry::Divider) | None => MenuOutcome::Ignored,
        }
    }

    /// Keyboard navigation (GPUI key names): Up/Down/Home/End move, Right/Enter/Space open a
    /// submenu, Left closes one, Enter/Space run an item, Esc closes the menu.
    pub fn key(&mut self, key: &str) -> MenuOutcome<A> {
        let level = self.active_level();
        let Some(column) = self.column(level) else {
            return MenuOutcome::Ignored;
        };
        let current = self.levels[level];
        let pick = |from: Option<usize>, forward: bool| -> Option<usize> {
            let n = column.len();
            if n == 0 {
                return None;
            }
            let mut i = match (from, forward) {
                (Some(i), true) => (i + 1) % n,
                (Some(i), false) => (i + n - 1) % n,
                (None, true) => 0,
                (None, false) => n - 1,
            };
            for _ in 0..n {
                if column[i].selectable() {
                    return Some(i);
                }
                i = if forward {
                    (i + 1) % n
                } else {
                    (i + n - 1) % n
                };
            }
            None
        };
        let moved = match key {
            "escape" => return MenuOutcome::Close,
            "down" | "tab" => pick(current, true),
            "up" => pick(current, false),
            "home" => pick(None, true),
            "end" => pick(None, false),
            "left" => {
                // Close the deepest open submenu (keeping its entry highlighted).
                if self.levels.len() > level + 1 {
                    self.levels.truncate(level + 1);
                    return MenuOutcome::Changed;
                }
                if level > 0 {
                    self.levels.truncate(level);
                    return MenuOutcome::Changed;
                }
                return MenuOutcome::Ignored;
            }
            "right" | "enter" | "space" => {
                let Some(ix) = current else {
                    return if key == "right" {
                        MenuOutcome::Ignored
                    } else {
                        // Nothing highlighted yet: Enter highlights the first entry.
                        match pick(None, true) {
                            Some(i) => {
                                self.levels[level] = Some(i);
                                MenuOutcome::Changed
                            }
                            None => MenuOutcome::Ignored,
                        }
                    };
                };
                return match &column[ix] {
                    MenuEntry::Submenu { children, .. } => {
                        let first = children.iter().position(MenuEntry::selectable);
                        self.levels.truncate(level + 1);
                        self.levels.push(first);
                        MenuOutcome::Changed
                    }
                    MenuEntry::Item { action, .. } if key != "right" => {
                        MenuOutcome::Activate(action.clone())
                    }
                    _ => MenuOutcome::Ignored,
                };
            }
            _ => return MenuOutcome::Ignored,
        };
        match moved {
            Some(i) => {
                self.levels.truncate(level + 1);
                self.levels[level] = Some(i);
                MenuOutcome::Changed
            }
            None => MenuOutcome::Ignored,
        }
    }

    /// Window rectangles of the open columns, kept on screen like `positionMenu` /
    /// `positionSubmenu` in `src/post_menu.ts`. `measure` gives a label's text width.
    pub fn layout(&self, viewport: (f32, f32), measure: &dyn Fn(&str) -> f32) -> Vec<Rect> {
        let (vw, vh) = viewport;
        let max_h = (vh * MAX_HEIGHT_FRACTION).max(ITEM_HEIGHT_PX + 2.0 * (PAD_PX + BORDER_PX));
        let mut rects: Vec<Rect> = Vec::with_capacity(self.levels.len());
        for level in 0..self.levels.len() {
            let Some(column) = self.column(level) else {
                break;
            };
            let min_w = if level == 0 {
                ROOT_MIN_WIDTH_PX
            } else {
                SUB_MIN_WIDTH_PX
            };
            let (w, h) = column_size(column, measure, min_w);
            let h = h.min(max_h);
            let rect = if level == 0 {
                place_root(self.anchor, w, h, vw, vh)
            } else {
                let parent = rects[level - 1];
                let parent_ix = self.levels[level - 1].unwrap_or(0);
                let parent_col = self.column(level - 1).unwrap_or(&[]);
                let item_top = parent.y + item_offset(parent_col, parent_ix);
                place_submenu(parent, item_top, w, h, vw, vh)
            };
            rects.push(rect);
        }
        rects
    }
}

/// Top of entry `ix` inside its column (from the column's outer top).
pub fn item_offset<A>(column: &[MenuEntry<A>], ix: usize) -> f32 {
    BORDER_PX
        + PAD_PX
        + column
            .iter()
            .take(ix)
            .map(|e| e.height() + GAP_PX)
            .sum::<f32>()
}

/// Outer width and height of a column.
pub fn column_size<A>(
    column: &[MenuEntry<A>],
    measure: &dyn Fn(&str) -> f32,
    min_w: f32,
) -> (f32, f32) {
    let chrome = 2.0 * (PAD_PX + BORDER_PX);
    let text_w = column
        .iter()
        .map(|e| match e {
            MenuEntry::Item { label, .. } => measure(label),
            MenuEntry::Submenu { label, .. } => measure(label) + ARROW_SPACE_PX,
            MenuEntry::Divider => 0.0,
        })
        .fold(0.0, f32::max);
    let w = (text_w + 2.0 * ITEM_PAD_X_PX + chrome).clamp(min_w, MAX_WIDTH_PX);
    let n = column.len();
    let h = chrome
        + column.iter().map(MenuEntry::height).sum::<f32>()
        + GAP_PX * n.saturating_sub(1) as f32;
    (w, h)
}

/// `positionMenu`: below the anchor (left-aligned), flipped above / right-aligned when it
/// would leave the window, then clamped 10px inside it.
pub fn place_root(anchor: Rect, w: f32, h: f32, vw: f32, vh: f32) -> Rect {
    let m = EDGE_MARGIN_PX;
    let mut left = anchor.x;
    if left + w > vw - m {
        left = (anchor.right() - w).max(m);
    }
    if left + w > vw - m {
        left = (vw - w - m).max(m);
    }
    let mut top = anchor.bottom() + ANCHOR_GAP_PX;
    if top + h > vh - m {
        top = (anchor.y - h - ANCHOR_GAP_PX).max(m);
    }
    if top + h > vh - m {
        top = (vh - h - m).max(m);
    }
    Rect::new(left, top, w, h)
}

/// `positionSubmenu`: right of the parent entry, flipped to its left when it would leave the
/// window, shifted up (never above the margin) when it would run off the bottom.
pub fn place_submenu(parent: Rect, item_top: f32, w: f32, h: f32, vw: f32, vh: f32) -> Rect {
    let m = EDGE_MARGIN_PX;
    let inner_left = parent.x + BORDER_PX + PAD_PX;
    let inner_right = parent.right() - BORDER_PX - PAD_PX;
    let mut left = inner_right;
    if inner_right + w > vw - m {
        left = inner_left - w;
        if left < m {
            // Neither side fits: keep it inside the window, over the parent.
            left = (vw - w - m).max(m);
        }
    }
    let mut top = item_top;
    if item_top + h > vh - m {
        let shift = (-(item_top - m)).max(vh - m - (item_top + h));
        top = item_top + shift;
    }
    Rect::new(left, top, w, h)
}

/// Text width of a label in the menu font (DirectWrite shaping).
pub fn measure_label(window: &Window, label: &str) -> f32 {
    if label.is_empty() {
        return 0.0;
    }
    let style = window.text_style();
    let run = gpui::TextRun {
        len: label.len(),
        font: style.font(),
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(label.to_owned().into(), px(FONT_SIZE_PX), &[run], None)
        .width
        .as_f32()
}

/// Draws an open menu. Callbacks go to `on_input`; `id` keeps element ids unique.
pub fn render_menu<A: Clone + 'static>(
    id: &'static str,
    state: &MenuState<A>,
    window: &Window,
    p: &'static ThemePalette,
    on_input: MenuInputHandler,
) -> AnyElement {
    let viewport: Size<Pixels> = window.viewport_size();
    let rects = state.layout((viewport.width.as_f32(), viewport.height.as_f32()), &|s| {
        measure_label(window, s)
    });
    let mut layer = div()
        .id(id)
        .w(viewport.width)
        .h(viewport.height)
        .occlude()
        .font_family(crate::theme::PAGE_FONT_FAMILY);
    {
        let on_input = on_input.clone();
        layer = layer.on_any_mouse_down(move |_, window, cx| {
            on_input(MenuInput::Dismiss, window, cx);
        });
    }
    {
        let on_input = on_input.clone();
        let rects = rects.clone();
        layer = layer.on_scroll(move |e: &ScrollEvent, window, cx| {
            let (x, y) = (e.position.x.as_f32(), e.position.y.as_f32());
            if !rects.iter().any(|r| r.contains(x, y)) {
                on_input(MenuInput::Dismiss, window, cx);
            }
        });
    }
    for (level, rect) in rects.iter().enumerate() {
        let Some(column) = state.column(level) else {
            break;
        };
        let highlighted = state.levels()[level];
        let open_sub = (state.open_columns() > level + 1)
            .then_some(highlighted)
            .flatten();
        let mut col = div()
            .id((id, level))
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .w(px(rect.w))
            .h(px(rect.h))
            .flex()
            .flex_col()
            .gap(px(GAP_PX))
            .p(px(PAD_PX))
            .bg(p.bg_elevated.to_gpui())
            .border_1()
            .border_color(p.border_strong.to_gpui())
            .rounded(px(5.0))
            .shadow_md()
            .overflow_y_scroll()
            .text_size(px(FONT_SIZE_PX))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation());
        for (ix, entry) in column.iter().enumerate() {
            let el = match entry {
                MenuEntry::Divider => div()
                    .flex_none()
                    .h(px(DIVIDER_HEIGHT_PX))
                    .py(px(4.0))
                    .px(px(2.0))
                    .child(div().h(px(1.0)).bg(p.border_subtle.to_gpui()))
                    .into_any_element(),
                MenuEntry::Item { label, .. } | MenuEntry::Submenu { label, .. } => {
                    let is_sub = matches!(entry, MenuEntry::Submenu { .. });
                    let active = highlighted == Some(ix) || open_sub == Some(ix);
                    let hover_cb = on_input.clone();
                    let click_cb = on_input.clone();
                    let mut row = div()
                        .id(("menu-item", level * 10_000 + ix))
                        .flex_none()
                        .h(px(ITEM_HEIGHT_PX))
                        .px(px(ITEM_PAD_X_PX))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .rounded(px(3.0))
                        .cursor_pointer()
                        .text_color(p.text_primary.to_gpui())
                        .when(active, |d| d.bg(p.bg_hover.to_gpui()))
                        .on_hover(move |hovered, window, cx| {
                            if *hovered {
                                hover_cb(MenuInput::Hover { level, ix }, window, cx);
                            }
                        })
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            click_cb(MenuInput::Click { level, ix }, window, cx);
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(label.clone()),
                        );
                    if is_sub {
                        row = row.child(
                            div()
                                .flex_none()
                                .text_size(px(10.0))
                                .text_color(p.text_muted.to_gpui())
                                .child("\u{25B8}"),
                        );
                    }
                    row.into_any_element()
                }
            };
            col = col.child(el);
        }
        layer = layer.child(col);
    }
    anchored()
        .position(point(px(0.), px(0.)))
        .child(layer)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<MenuEntry<u32>> {
        vec![
            MenuEntry::item("Open in new tab", 1),
            MenuEntry::submenu(
                "Filter",
                vec![
                    MenuEntry::item("Name (Anonymous)", 10),
                    MenuEntry::item("MD5", 11),
                ],
            ),
            MenuEntry::Divider,
            MenuEntry::item("Copy text", 2),
            MenuEntry::submenu(
                "Archive",
                vec![
                    MenuEntry::item("Post", 20),
                    MenuEntry::submenu("Deeper", vec![MenuEntry::item("x", 30)]),
                ],
            ),
        ]
    }

    fn measure(s: &str) -> f32 {
        s.chars().count() as f32 * 7.0
    }

    #[test]
    fn keyboard_moves_skipping_dividers_and_wrapping() {
        let mut m = MenuState::new(sample(), Rect::new(100.0, 100.0, 0.0, 0.0));
        assert_eq!(m.key("down"), MenuOutcome::Changed);
        assert_eq!(m.levels(), &[Some(0)]);
        m.key("down");
        m.key("down");
        // index 2 is the divider
        assert_eq!(m.levels(), &[Some(3)]);
        m.key("up");
        assert_eq!(m.levels(), &[Some(1)]);
        m.key("up");
        m.key("up");
        assert_eq!(m.levels(), &[Some(4)], "wraps to the last entry");
        m.key("home");
        assert_eq!(m.levels(), &[Some(0)]);
        m.key("end");
        assert_eq!(m.levels(), &[Some(4)]);
    }

    #[test]
    fn keyboard_opens_and_closes_submenus_and_activates() {
        let mut m = MenuState::new(sample(), Rect::default());
        m.key("down");
        m.key("down"); // Filter
        assert_eq!(m.key("right"), MenuOutcome::Changed);
        assert_eq!(m.levels(), &[Some(1), Some(0)]);
        assert_eq!(m.active_level(), 1);
        m.key("down");
        assert_eq!(m.key("enter"), MenuOutcome::Activate(11));
        assert_eq!(m.key("left"), MenuOutcome::Changed);
        assert_eq!(m.levels(), &[Some(1)]);
        assert_eq!(m.key("left"), MenuOutcome::Ignored);
        // Enter on a submenu opens it; Right on an item does nothing.
        assert_eq!(m.key("enter"), MenuOutcome::Changed);
        assert_eq!(m.open_columns(), 2);
        m.key("left");
        m.key("up");
        assert_eq!(m.key("right"), MenuOutcome::Ignored);
        assert_eq!(m.key("enter"), MenuOutcome::Activate(1));
        assert_eq!(m.key("escape"), MenuOutcome::Close);
        assert_eq!(m.key("x"), MenuOutcome::Ignored);
    }

    #[test]
    fn hover_opens_one_submenu_at_a_time() {
        let mut m = MenuState::new(sample(), Rect::default());
        assert!(m.hover(0, 1));
        assert_eq!(m.levels(), &[Some(1), None]);
        assert_eq!(m.column(1).unwrap().len(), 2);
        assert!(!m.hover(0, 1), "same entry again changes nothing");
        assert!(!m.hover(0, 2), "dividers are not hoverable");
        assert!(m.hover(0, 4));
        assert_eq!(m.levels(), &[Some(4), None]);
        assert!(m.hover(1, 1));
        assert_eq!(m.levels(), &[Some(4), Some(1), None]);
        assert_eq!(m.column(2).unwrap().len(), 1);
        assert!(m.hover(0, 3), "a plain item closes the open submenus");
        assert_eq!(m.levels(), &[Some(3)]);
        // Keyboard after a hover acts on the hovered column.
        m.hover(0, 1);
        assert_eq!(m.active_level(), 0);
        m.key("down");
        assert_eq!(m.levels(), &[Some(3)]);
    }

    #[test]
    fn click_runs_items_and_toggles_submenus() {
        let mut m = MenuState::new(sample(), Rect::default());
        assert_eq!(m.click(0, 0), MenuOutcome::Activate(1));
        assert_eq!(m.click(0, 2), MenuOutcome::Ignored);
        assert_eq!(m.click(0, 1), MenuOutcome::Changed);
        assert_eq!(m.open_columns(), 2);
        assert_eq!(m.click(1, 0), MenuOutcome::Activate(10));
        assert_eq!(m.click(0, 1), MenuOutcome::Changed);
        assert_eq!(m.open_columns(), 1, "second click closes it");
        assert_eq!(m.click(5, 0), MenuOutcome::Ignored);
    }

    #[test]
    fn column_sizes_follow_the_css_metrics() {
        let col = sample();
        let (w, h) = column_size(&col, &measure, ROOT_MIN_WIDTH_PX);
        assert_eq!(w, ROOT_MIN_WIDTH_PX, "short labels keep the minimum width");
        let expected =
            2.0 * (PAD_PX + BORDER_PX) + 4.0 * ITEM_HEIGHT_PX + DIVIDER_HEIGHT_PX + 4.0 * GAP_PX;
        assert_eq!(h, expected);
        let long = vec![MenuEntry::item("x".repeat(80), 0)];
        assert_eq!(column_size(&long, &measure, 0.0).0, MAX_WIDTH_PX);
        assert_eq!(
            item_offset(&col, 3),
            BORDER_PX + PAD_PX + 2.0 * (ITEM_HEIGHT_PX + GAP_PX) + DIVIDER_HEIGHT_PX + GAP_PX
        );
    }

    #[test]
    fn root_opens_below_and_flips_near_edges() {
        let r = place_root(
            Rect::new(100.0, 50.0, 10.0, 12.0),
            200.0,
            150.0,
            1000.0,
            800.0,
        );
        assert_eq!((r.x, r.y), (100.0, 66.0));
        // Right edge: right-aligned with the anchor.
        let r = place_root(
            Rect::new(900.0, 50.0, 20.0, 12.0),
            200.0,
            150.0,
            1000.0,
            800.0,
        );
        assert_eq!(r.x, 720.0);
        // Bottom edge: above the anchor.
        let r = place_root(
            Rect::new(100.0, 700.0, 10.0, 12.0),
            200.0,
            150.0,
            1000.0,
            800.0,
        );
        assert_eq!(r.y, 546.0);
        // Taller than the space above and below: clamped inside the window.
        let r = place_root(
            Rect::new(100.0, 100.0, 10.0, 12.0),
            200.0,
            700.0,
            1000.0,
            750.0,
        );
        assert_eq!(r.y, EDGE_MARGIN_PX);
        // Too tall for below: above, clamped to the top margin (as `positionMenu`).
        let r = place_root(
            Rect::new(100.0, 400.0, 10.0, 12.0),
            200.0,
            500.0,
            1000.0,
            750.0,
        );
        assert_eq!(r.y, EDGE_MARGIN_PX);
        assert!(r.bottom() <= 750.0 - EDGE_MARGIN_PX);
        // Wider than the window: pinned to the margin.
        let r = place_root(Rect::new(5.0, 5.0, 0.0, 0.0), 300.0, 100.0, 250.0, 800.0);
        assert_eq!(r.x, EDGE_MARGIN_PX);
    }

    #[test]
    fn submenus_flip_left_and_shift_up_but_stay_on_screen() {
        let parent = Rect::new(100.0, 100.0, 200.0, 300.0);
        let s = place_submenu(parent, 130.0, 220.0, 100.0, 1000.0, 800.0);
        assert_eq!((s.x, s.y), (295.0, 130.0));
        let parent = Rect::new(700.0, 100.0, 200.0, 300.0);
        let s = place_submenu(parent, 130.0, 220.0, 100.0, 1000.0, 800.0);
        assert_eq!(s.x, 705.0 - 220.0, "flipped to the left of the parent");
        // Bottom: shifted up so it ends at the margin.
        let s = place_submenu(parent, 700.0, 220.0, 200.0, 1000.0, 800.0);
        assert_eq!(s.bottom(), 800.0 - EDGE_MARGIN_PX);
        // Taller than the window: top at the margin.
        let s = place_submenu(parent, 300.0, 220.0, 900.0, 1000.0, 800.0);
        assert_eq!(s.y, EDGE_MARGIN_PX);
        // No room on either side: inside the window.
        let narrow = Rect::new(20.0, 10.0, 200.0, 100.0);
        let s = place_submenu(narrow, 20.0, 220.0, 50.0, 300.0, 800.0);
        assert!(s.x >= EDGE_MARGIN_PX && s.right() <= 300.0 - EDGE_MARGIN_PX + 0.01);
    }

    #[test]
    fn layout_positions_every_open_column() {
        let mut m = MenuState::new(sample(), Rect::new(950.0, 700.0, 0.0, 0.0));
        m.hover(0, 4);
        m.hover(1, 1);
        let rects = m.layout((1000.0, 800.0), &measure);
        assert_eq!(rects.len(), 3);
        for r in &rects {
            assert!(
                r.x >= EDGE_MARGIN_PX && r.right() <= 1000.0 - EDGE_MARGIN_PX + 0.01,
                "{r:?}"
            );
            assert!(
                r.y >= EDGE_MARGIN_PX && r.bottom() <= 800.0 - EDGE_MARGIN_PX + 0.01,
                "{r:?}"
            );
        }
        // The root flipped above the anchor and to its left.
        assert!(rects[0].bottom() <= 700.0);
        assert!(rects[0].right() <= 950.0);
        // Long columns are capped at 70% of the window.
        let many: Vec<MenuEntry<u32>> = (0..80)
            .map(|i| MenuEntry::item(format!("{i}"), i))
            .collect();
        let m = MenuState::new(many, Rect::new(10.0, 10.0, 0.0, 0.0));
        let rects = m.layout((1000.0, 800.0), &measure);
        assert_eq!(rects[0].h, 800.0 * MAX_HEIGHT_FRACTION);
    }
}
