//! The 4chan XT header row under the tab strip (`index.html` `#header-bar`, `xt_layout.css`):
//! board list + `Index | Catalog | Archive` on the left, thread stats, the updater pill and the
//! shortcut icons on the right, plus the theme menu.

use app_core::tabs::Route;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

use crate::boardnav::{BoardView, NavInput, NavItem, build_board_nav};
use crate::shell::PhoenixShell;
use crate::theme::ThemeName;
use crate::thread_update::PillState;
use crate::widgets::tooltip;

/// Watcher badge text (`99+`, `!` when posts quote you) from unread counts of live threads.
pub fn watcher_badge(watched: &[storage::WatchedThread]) -> Option<String> {
    let total: u64 = watched
        .iter()
        .filter(|w| !w.dead)
        .map(|w| u64::from(w.unread_count))
        .sum();
    match total {
        0 => None,
        n if n > 99 => Some("99+".into()),
        n => Some(n.to_string()),
    }
}

impl PhoenixShell {
    pub(crate) fn render_header_row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(6.0))
            .child(self.render_header_left(cx))
            .child(self.render_header_right(cx))
    }

    fn render_header_left(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.theme.palette();
        let current = self.current_board();
        let items = build_board_nav(&NavInput {
            current_board: &current,
            favorite_boards: &self.settings.favorite_boards,
            boardnav: &self.settings.boardnav,
            boards: &self.boards,
            show_all_boards: self.show_all_boards,
        });

        let mut nav = div().flex().flex_row().flex_wrap().items_center();
        for (i, item) in items.into_iter().enumerate() {
            let el: AnyElement = match item {
                NavItem::Text(t) => div().whitespace_nowrap().child(t).into_any_element(),
                NavItem::Board {
                    slug,
                    label,
                    title,
                    active,
                    view,
                } => {
                    let mut a = div()
                        .id(("nav-board", i))
                        .whitespace_nowrap()
                        .text_color(p.text_link.to_gpui())
                        .cursor_pointer()
                        .hover(|s| s.text_color(p.text_link_hover.to_gpui()).underline())
                        .tooltip(tooltip(title, p))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_board(&slug, view, cx);
                        }))
                        .child(label);
                    if active {
                        a = a.font_weight(FontWeight::BOLD);
                    }
                    a.into_any_element()
                }
                NavItem::ToggleAll { label, title } => div()
                    .id(("nav-toggle", i))
                    .whitespace_nowrap()
                    .text_color(p.text_link.to_gpui())
                    .cursor_pointer()
                    .hover(|s| s.text_color(p.text_link_hover.to_gpui()).underline())
                    .tooltip(tooltip(title, p))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_all_boards(cx)))
                    .child(label)
                    .into_any_element(),
                NavItem::External { label, url } => div()
                    .id(("nav-ext", i))
                    .whitespace_nowrap()
                    .text_color(p.text_link.to_gpui())
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .tooltip(tooltip(url.clone(), p))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if (url.starts_with("https://") || url.starts_with("http://"))
                            && let Err(e) = open::that_detached(&url)
                        {
                            this.toast(format!("Could not open {url}: {e}"), true, cx);
                        }
                    }))
                    .child(label)
                    .into_any_element(),
            };
            nav = nav.child(el);
        }

        let active_view = self.active_route().as_ref().and_then(BoardView::of_route);
        let mut switch = div()
            .flex()
            .flex_row()
            .flex_none()
            .ml(px(8.0))
            .border_1()
            .border_color(p.border_select.to_gpui())
            .rounded(px(4.0))
            .overflow_hidden();
        for (i, view) in BoardView::ALL.into_iter().enumerate() {
            let on = active_view == Some(view);
            let title = match view {
                BoardView::Archive => format!("4chan's own archive of /{current}/"),
                BoardView::Index => format!("Show /{current}/ as a paged index"),
                BoardView::Catalog => format!("Show /{current}/ as a catalog"),
            };
            let mut btn = div()
                .id(("board-view", i))
                .px(px(8.0))
                .cursor_pointer()
                .text_color(if on {
                    p.text_primary.to_gpui()
                } else {
                    p.text_muted.to_gpui()
                })
                .tooltip(tooltip(title, p))
                .on_click(cx.listener(move |this, _, _, cx| this.select_board_view(view, cx)))
                .child(view.label());
            if on {
                btn = btn.bg(p.bg_surface.to_gpui());
            }
            if i > 0 {
                btn = btn.border_l_1().border_color(p.border_select.to_gpui());
            }
            switch = switch.child(btn);
        }

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .child(nav)
            .child(switch)
    }

    fn icon(
        &self,
        id: &'static str,
        glyph: &'static str,
        title: &'static str,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let p = self.theme.palette();
        div()
            .id(id)
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .h(px(16.0))
            .min_w(px(18.0))
            .px(px(2.0))
            .text_color(p.xt_icon.to_gpui())
            .opacity(0.8)
            .cursor_pointer()
            .hover(|s| s.opacity(1.0).text_color(p.text_link_hover.to_gpui()))
            .tooltip(tooltip(title, p))
            .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
            .child(glyph)
    }

    fn render_header_right(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.theme.palette();
        let route = self.active_route();
        let in_thread = matches!(route, Some(Route::Thread { .. }));
        let mut right = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(1.0))
            .ml_auto()
            .whitespace_nowrap();

        // XT Thread Stats and the updater pill of the active thread (Step 4.4).
        let status = if in_thread {
            self.active_thread()
                .and_then(|v| v.read(cx).header_status())
        } else {
            None
        };
        if in_thread {
            let (text, title, warning) = match &status {
                Some(st) => (st.stats_text.clone(), st.stats_title.clone(), st.warning),
                None => (
                    "? / ? / ? / ?".to_owned(),
                    "Replies / Images / Posters / Page".to_owned(),
                    false,
                ),
            };
            let mut stats = div()
                .id("thread-stats")
                .mr(px(4.0))
                .text_color(if warning {
                    p.text_error.to_gpui()
                } else {
                    p.text_primary.to_gpui()
                })
                .tooltip(tooltip(title, p))
                .child(text);
            if warning {
                stats = stats.font_weight(FontWeight::BOLD);
            }
            right = right.child(stats);
        }

        let (pill_label, pill_tip) = match &status {
            Some(st) => {
                let tip = match st.pill {
                    PillState::Off => "Update now ( r )",
                    PillState::Counting(_) => {
                        "Next auto-update in seconds; click to update now ( r )"
                    }
                    PillState::Updating => "Updating\u{2026}",
                    PillState::Paused => "Auto-update paused; click to update now ( r )",
                    PillState::Stopped => "The thread is dead or archived; no more updates",
                };
                (st.pill.label(), tip)
            }
            None if in_thread => ("Update".to_owned(), "Update now ( r )"),
            None => ("Refresh".to_owned(), "Refresh now ( r )"),
        };
        if let Some(st) = status.as_ref().filter(|st| st.can_pause) {
            let paused = st.pill == PillState::Paused;
            right = right.child(
                div()
                    .id("update-pause")
                    .px(px(2.0))
                    .text_size(px(9.0))
                    .text_color(p.text_link.to_gpui())
                    .cursor_pointer()
                    .hover(|s| s.text_color(p.text_link_hover.to_gpui()))
                    .tooltip(tooltip(
                        if paused {
                            "Resume auto-update"
                        } else {
                            "Pause auto-update"
                        },
                        p,
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(v) = this.active_thread() {
                            v.update(cx, |v, cx| v.toggle_pause(cx));
                        }
                    }))
                    .child(if paused {
                        "\u{25B6}"
                    } else {
                        "\u{275A}\u{275A}"
                    }),
            );
        }
        right = right.child(
            div()
                .id("update-pill")
                .mr(px(4.0))
                .px(px(2.0))
                .min_w(px(28.0))
                .text_color(p.text_link.to_gpui())
                .cursor_pointer()
                .hover(|s| s.text_color(p.text_link_hover.to_gpui()).underline())
                .tooltip(tooltip(pill_tip, p))
                .on_click(cx.listener(move |this, _, _, cx| this.refresh_current(cx)))
                .child(pill_label),
        );

        if in_thread {
            right =
                right.child(
                    self.icon("gallery-btn", "▦", "Gallery ( g )", cx, |this, cx| {
                        this.open_gallery(None, cx)
                    }),
                );
        }
        right = right.child(
            self.icon("qr-btn", "✎", "Quick Reply ( q )", cx, |this, cx| {
                this.run_qr_xt("Open QR", cx);
            }),
        );

        let badge_info = self.watcher_header_badge();
        let watcher_tip = match &badge_info {
            Some((_, tip, _)) => format!("Thread Watcher ( t ) — {tip}"),
            None => "Thread Watcher ( t )".to_owned(),
        };
        let mut watcher = div()
            .id("watcher-btn")
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .h(px(16.0))
            .min_w(px(18.0))
            .px(px(2.0))
            .text_color(p.xt_icon.to_gpui())
            .opacity(0.8)
            .cursor_pointer()
            .hover(|s| s.opacity(1.0).text_color(p.text_link_hover.to_gpui()))
            .tooltip(tooltip(watcher_tip, p))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_watcher(cx)))
            .child("♥");
        if let Some((badge_text, _, quotes_you)) = badge_info {
            watcher = watcher.child(
                div()
                    .absolute()
                    .top(px(-3.0))
                    .right(px(-5.0))
                    .min_w(px(13.0))
                    .h(px(12.0))
                    .px(px(3.0))
                    .rounded(px(999.0))
                    .bg(if quotes_you {
                        p.text_error.to_gpui()
                    } else {
                        p.accent_unread_bg.to_gpui()
                    })
                    .text_color(p.accent_unread_fg.to_gpui())
                    .text_size(px(9.0))
                    .line_height(px(12.0))
                    .font_weight(FontWeight::BOLD)
                    .flex()
                    .justify_center()
                    .child(badge_text),
            );
        }
        right = right.child(watcher);
        right = right.child(self.icon(
            "boards-btn",
            "☰",
            "Boards: quick open, favorites ( Ctrl+B toggles the board list )",
            cx,
            |this, cx| this.open_boards_modal(cx),
        ));
        right = right.child(self.icon(
            "settings-btn",
            "⚙",
            "Settings ( Alt+O )",
            cx,
            |this, cx| this.open_settings(cx),
        ));
        right = right.child(self.icon("theme-btn", "◐", "Theme", cx, |this, cx| {
            this.theme_menu_open = !this.theme_menu_open;
            cx.notify();
        }));
        right
    }

    /// Theme switcher dropdown under the header's theme icon.
    pub(crate) fn render_theme_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.theme.palette();
        div()
            .id("theme-menu")
            .absolute()
            .top(px(44.0))
            .right(px(4.0))
            .flex()
            .flex_col()
            .py(px(2.0))
            .bg(p.bg_elevated.to_gpui())
            .border_1()
            .border_color(p.border_strong.to_gpui())
            .text_size(px(crate::shell::HEADER_FONT_SIZE_PX))
            .occlude()
            .children(ThemeName::ALL.into_iter().map(|theme| {
                let on = theme == self.theme;
                div()
                    .id(theme.setting_value())
                    .px(px(10.0))
                    .py(px(2.0))
                    .cursor_pointer()
                    .text_color(if on {
                        p.text_primary.to_gpui()
                    } else {
                        p.text_link.to_gpui()
                    })
                    .hover(|s| s.bg(p.bg_hover.to_gpui()))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_theme(theme, cx)))
                    .child(format!("{} {}", if on { "●" } else { "○" }, theme.label()))
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(unread: u32, dead: bool) -> storage::WatchedThread {
        storage::WatchedThread {
            board: "g".into(),
            thread_no: 1,
            subject: String::new(),
            teaser: String::new(),
            thumb_tim: None,
            total_replies: 0,
            unread_count: unread,
            last_seen_no: 0,
            dead,
            archived: false,
            updated_at: 0,
        }
    }

    #[test]
    fn watcher_badge_counts_live_threads() {
        assert_eq!(watcher_badge(&[]), None);
        assert_eq!(
            watcher_badge(&[w(3, false), w(4, true)]).as_deref(),
            Some("3")
        );
        assert_eq!(
            watcher_badge(&[w(60, false), w(50, false)]).as_deref(),
            Some("99+")
        );
    }
}
