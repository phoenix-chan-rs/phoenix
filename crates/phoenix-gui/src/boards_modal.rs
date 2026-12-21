//! Boards modal (`BoardsModal` in `src/boards.ts`): quick-open any board, edit Your Board Bar
//! (favorites: open, reorder, remove) and add favorites from the full board directory.
//!
//! One text field both filters the directory and, on Enter, opens the typed board. Favorite
//! edits are written to `favorite_boards` at once, as the Tauri app does. Editing the raw XT
//! `boardnav` string belongs to the Settings modal (Step 5.5).

use chan_api::BoardInfo;
use gpui::{
    Context, FontWeight, InteractiveElement, IntoElement, Keystroke, ParentElement,
    StatefulInteractiveElement, Styled, div, px, rgba,
};

use crate::boardnav::normalize_board_input;
use crate::shell::PhoenixShell;

/// Directory safety filter.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Safety {
    #[default]
    All,
    Sfw,
    Nsfw,
}

impl Safety {
    pub const ALL: [Safety; 3] = [Safety::All, Safety::Sfw, Safety::Nsfw];

    pub const fn label(self) -> &'static str {
        match self {
            Safety::All => "All",
            Safety::Sfw => "SFW",
            Safety::Nsfw => "NSFW",
        }
    }
}

/// Modal state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardsModal {
    pub query: String,
    pub safety: Safety,
}

/// What a key press in the modal asks the shell to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalOutcome {
    None,
    Changed,
    Close,
    Open(String),
    Invalid,
}

impl BoardsModal {
    /// Minimal single-line text editing: printable characters, Backspace, Ctrl+Backspace,
    /// Enter (open the typed board) and Esc (close).
    pub fn handle_key(&mut self, ks: &Keystroke) -> ModalOutcome {
        let m = ks.modifiers;
        match ks.key.as_str() {
            "escape" => return ModalOutcome::Close,
            "enter" => {
                return match normalize_board_input(&self.query) {
                    Some(board) => ModalOutcome::Open(board),
                    None => ModalOutcome::Invalid,
                };
            }
            "backspace" => {
                if m.control {
                    self.query.clear();
                } else {
                    self.query.pop();
                }
                return ModalOutcome::Changed;
            }
            _ => {}
        }
        if m.control || m.alt || m.platform {
            return ModalOutcome::None;
        }
        match ks.key_char.as_deref() {
            Some(text) if !text.chars().any(char::is_control) && self.query.len() < 64 => {
                self.query.push_str(text);
                ModalOutcome::Changed
            }
            _ => ModalOutcome::None,
        }
    }
}

/// Boards matching the filter text (slug or title) and safety filter.
pub fn filter_directory<'a>(
    boards: &'a [BoardInfo],
    query: &str,
    safety: Safety,
) -> Vec<&'a BoardInfo> {
    let q = query.trim().trim_matches('/').to_lowercase();
    boards
        .iter()
        .filter(|b| match safety {
            Safety::All => true,
            Safety::Sfw => b.ws_board == 1,
            Safety::Nsfw => b.ws_board == 0,
        })
        .filter(|b| q.is_empty() || b.board.contains(&q) || b.title.to_lowercase().contains(&q))
        .collect()
}

/// Adds or removes `slug` from the favorites.
pub fn toggle_favorite(favorites: &[String], slug: &str) -> Vec<String> {
    if favorites.iter().any(|f| f == slug) {
        favorites.iter().filter(|f| *f != slug).cloned().collect()
    } else {
        let mut next = favorites.to_vec();
        next.push(slug.to_owned());
        next
    }
}

/// Moves favorite `index` by `delta` (clamped); unchanged when it cannot move.
pub fn move_favorite(favorites: &[String], index: usize, delta: isize) -> Vec<String> {
    let mut next = favorites.to_vec();
    let to = index as isize + delta;
    if index < next.len() && to >= 0 && (to as usize) < next.len() {
        next.swap(index, to as usize);
    }
    next
}

impl PhoenixShell {
    pub(crate) fn apply_modal_outcome(&mut self, outcome: ModalOutcome, cx: &mut Context<Self>) {
        match outcome {
            ModalOutcome::None => {}
            ModalOutcome::Changed => cx.notify(),
            ModalOutcome::Close => {
                self.boards_modal = None;
                cx.notify();
            }
            ModalOutcome::Open(board) => {
                self.boards_modal = None;
                self.open_board(&board, None, cx);
            }
            ModalOutcome::Invalid => {
                self.toast(
                    "Enter a valid board slug (letters/digits, e.g. wg).",
                    true,
                    cx,
                );
            }
        }
    }

    pub(crate) fn render_boards_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.theme.palette();
        let Some(modal) = self.boards_modal.as_ref() else {
            return div().into_any_element();
        };
        let favs = self.settings.favorite_boards.clone();

        let btn = |id: (&'static str, usize), label: String| {
            div()
                .id(id)
                .px(px(6.0))
                .border_1()
                .border_color(p.border_input.to_gpui())
                .rounded(px(3.0))
                .bg(p.bg_button.to_gpui())
                .cursor_pointer()
                .hover(|s| s.bg(p.bg_hover.to_gpui()))
                .child(label)
        };

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .pb(px(6.0))
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::BOLD)
                    .child("Boards Manager"),
            )
            .child(
                btn(("boards-close", 0), "✕".into()).on_click(cx.listener(|this, _, _, cx| {
                    this.boards_modal = None;
                    cx.notify();
                })),
            );

        let input_text = if modal.query.is_empty() {
            div()
                .text_color(p.text_placeholder.to_gpui())
                .child("Quick open any board (e.g. wg, /pol/, g) + Enter… · type to filter")
        } else {
            div().child(format!("{}▏", modal.query))
        };
        let input = div()
            .flex()
            .flex_row()
            .gap(px(6.0))
            .pb(px(6.0))
            .child(
                div()
                    .flex_1()
                    .h(px(20.0))
                    .px(px(5.0))
                    .flex()
                    .items_center()
                    .border_1()
                    .border_color(p.border_highlight.to_gpui())
                    .bg(p.bg_input_focus.to_gpui())
                    .child(input_text),
            )
            .child(
                btn(("boards-open", 0), "Open Board".into()).on_click(cx.listener(
                    |this, _, _, cx| {
                        let outcome = match this
                            .boards_modal
                            .as_ref()
                            .and_then(|m| normalize_board_input(&m.query))
                        {
                            Some(b) => ModalOutcome::Open(b),
                            None => ModalOutcome::Invalid,
                        };
                        this.apply_modal_outcome(outcome, cx);
                    },
                )),
            );

        let mut fav_list = div().flex().flex_row().flex_wrap().gap(px(4.0)).pb(px(8.0));
        if favs.is_empty() {
            fav_list = fav_list.child(
                div()
                    .text_color(p.text_muted.to_gpui())
                    .child("No favorite boards yet — add boards from the directory below."),
            );
        }
        for (i, slug) in favs.iter().enumerate() {
            let open_slug = slug.clone();
            let remove_slug = slug.clone();
            let title = self
                .boards
                .iter()
                .find(|b| &b.board == slug)
                .map(|b| format!("Open /{slug}/ — {}", b.title))
                .unwrap_or_else(|| format!("Open /{slug}/"));
            fav_list = fav_list.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.0))
                    .px(px(3.0))
                    .border_1()
                    .border_color(p.border_subtle.to_gpui())
                    .rounded(px(3.0))
                    .bg(p.bg_surface.to_gpui())
                    .child(
                        div()
                            .id(("fav-open", i))
                            .text_color(p.text_link.to_gpui())
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .tooltip(crate::widgets::tooltip(title, p))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.boards_modal = None;
                                this.open_board(&open_slug, None, cx);
                            }))
                            .child(format!("/{slug}/")),
                    )
                    .child(
                        div()
                            .id(("fav-left", i))
                            .px(px(2.0))
                            .cursor_pointer()
                            .text_color(p.text_muted.to_gpui())
                            .hover(|s| s.text_color(p.text_link.to_gpui()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let next = move_favorite(&this.settings.favorite_boards, i, -1);
                                this.set_favorites(next, cx);
                            }))
                            .child("◀"),
                    )
                    .child(
                        div()
                            .id(("fav-right", i))
                            .px(px(2.0))
                            .cursor_pointer()
                            .text_color(p.text_muted.to_gpui())
                            .hover(|s| s.text_color(p.text_link.to_gpui()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let next = move_favorite(&this.settings.favorite_boards, i, 1);
                                this.set_favorites(next, cx);
                            }))
                            .child("▶"),
                    )
                    .child(
                        div()
                            .id(("fav-remove", i))
                            .px(px(2.0))
                            .cursor_pointer()
                            .text_color(p.text_muted.to_gpui())
                            .hover(|s| s.text_color(p.text_error.to_gpui()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let next =
                                    toggle_favorite(&this.settings.favorite_boards, &remove_slug);
                                this.set_favorites(next, cx);
                            }))
                            .child("×"),
                    ),
            );
        }

        let matches = filter_directory(&self.boards, &modal.query, modal.safety);
        let mut pills = div().flex().flex_row().gap(px(3.0)).items_center();
        for (i, safety) in Safety::ALL.into_iter().enumerate() {
            let mut pill = btn(("safety", i), safety.label().into()).on_click(cx.listener(
                move |this, _, _, cx| {
                    if let Some(m) = this.boards_modal.as_mut() {
                        m.safety = safety;
                    }
                    cx.notify();
                },
            ));
            if safety == modal.safety {
                pill = pill
                    .bg(p.bg_highlight.to_gpui())
                    .border_color(p.border_highlight.to_gpui());
            }
            pills = pills.child(pill);
        }
        let dir_toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .pb(px(4.0))
            .child(div().font_weight(FontWeight::BOLD).child("All Boards"))
            .child(pills)
            .child(div().text_color(p.text_muted.to_gpui()).child(format!(
                "{} of {} boards",
                matches.len(),
                self.boards.len()
            )));

        let current = self.current_board();
        let rows = matches.into_iter().enumerate().map(|(i, b)| {
            let slug = b.board.clone();
            let fav_slug = slug.clone();
            let is_fav = favs.iter().any(|f| f == &slug);
            let mut row = div()
                .id(("dir-row", i))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .px(px(4.0))
                .py(px(1.0))
                .cursor_pointer()
                .hover(|s| s.bg(p.bg_hover.to_gpui()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.boards_modal = None;
                    this.open_board(&slug, None, cx);
                }))
                .child(
                    div()
                        .id(("dir-fav", i))
                        .w(px(14.0))
                        .text_color(if is_fav {
                            p.accent_watch_active.to_gpui()
                        } else {
                            p.text_muted.to_gpui()
                        })
                        .tooltip(crate::widgets::tooltip(
                            if is_fav {
                                "Remove from Your Board Bar"
                            } else {
                                "Add to Your Board Bar"
                            },
                            p,
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let next = toggle_favorite(&this.settings.favorite_boards, &fav_slug);
                            this.set_favorites(next, cx);
                        }))
                        .child(if is_fav { "★" } else { "☆" }),
                )
                .child(
                    div()
                        .w(px(56.0))
                        .text_color(p.text_link.to_gpui())
                        .child(format!("/{}/", b.board)),
                )
                .child(div().flex_1().child(b.title.clone()));
            if b.ws_board == 0 {
                row = row.child(div().text_color(p.text_error.to_gpui()).child("NSFW"));
            }
            if b.board == current {
                row = row.font_weight(FontWeight::BOLD);
            }
            row
        });
        let dir_list = div()
            .id("boards-dir")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .border_1()
            .border_color(p.border_subtle.to_gpui())
            .children(rows);

        let dialog = div()
            .id("boards-dialog")
            .occlude()
            .flex()
            .flex_col()
            .w(px(620.0))
            .h(px(560.0))
            .p(px(10.0))
            .bg(p.bg_surface.to_gpui())
            .border_1()
            .border_color(p.border_strong.to_gpui())
            .rounded(px(4.0))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(header)
            .child(input)
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .pb(px(3.0))
                    .child("Your Board Bar (click to open · ◀/▶ reorder · × remove)"),
            )
            .child(fav_list)
            .child(dir_toolbar)
            .child(dir_list);

        div()
            .id("boards-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x00000080))
            .occlude()
            .on_click(cx.listener(|this, _, _, cx| {
                this.boards_modal = None;
                cx.notify();
            }))
            .child(dialog)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    fn ks(key: &str, ch: Option<&str>, control: bool) -> Keystroke {
        Keystroke {
            modifiers: Modifiers {
                control,
                ..Modifiers::default()
            },
            key: key.into(),
            key_char: ch.map(str::to_owned),
        }
    }

    fn boards() -> Vec<BoardInfo> {
        [
            "g:Technology:1",
            "a:Anime & Manga:1",
            "b:Random:0",
            "gif:Adult GIF:0",
        ]
        .iter()
        .map(|s| {
            let mut it = s.split(':');
            BoardInfo {
                board: it.next().unwrap().into(),
                title: it.next().unwrap().into(),
                ws_board: it.next().unwrap().parse().unwrap(),
                ..Default::default()
            }
        })
        .collect()
    }

    #[test]
    fn typing_editing_and_enter() {
        let mut m = BoardsModal::default();
        assert_eq!(
            m.handle_key(&ks("p", Some("p"), false)),
            ModalOutcome::Changed
        );
        m.handle_key(&ks("o", Some("o"), false));
        m.handle_key(&ks("l", Some("l"), false));
        assert_eq!(m.query, "pol");
        assert_eq!(
            m.handle_key(&ks("t", Some("t"), true)),
            ModalOutcome::None,
            "Ctrl+T is not text"
        );
        assert_eq!(
            m.handle_key(&ks("enter", None, false)),
            ModalOutcome::Open("pol".into())
        );
        m.handle_key(&ks("backspace", None, false));
        assert_eq!(m.query, "po");
        m.handle_key(&ks(" ", Some(" "), false));
        m.handle_key(&ks("x", Some("x"), false));
        assert_eq!(
            m.handle_key(&ks("enter", None, false)),
            ModalOutcome::Invalid
        );
        m.handle_key(&ks("backspace", None, true));
        assert_eq!(m.query, "");
        assert_eq!(
            m.handle_key(&ks("escape", None, false)),
            ModalOutcome::Close
        );
    }

    #[test]
    fn directory_filter_and_favorite_edits() {
        let b = boards();
        let names = |v: Vec<&BoardInfo>| v.into_iter().map(|b| b.board.clone()).collect::<Vec<_>>();
        assert_eq!(names(filter_directory(&b, "", Safety::All)).len(), 4);
        assert_eq!(
            names(filter_directory(&b, "/g/", Safety::All)),
            vec!["g", "a", "gif"]
        );
        assert_eq!(names(filter_directory(&b, "anime", Safety::All)), vec!["a"]);
        assert_eq!(
            names(filter_directory(&b, "", Safety::Nsfw)),
            vec!["b", "gif"]
        );
        assert_eq!(
            names(filter_directory(&b, "gif", Safety::Sfw)),
            Vec::<String>::new()
        );

        let favs = vec!["g".to_owned(), "a".to_owned()];
        assert_eq!(toggle_favorite(&favs, "v"), vec!["g", "a", "v"]);
        assert_eq!(toggle_favorite(&favs, "g"), vec!["a"]);
        assert_eq!(move_favorite(&favs, 1, -1), vec!["a", "g"]);
        assert_eq!(move_favorite(&favs, 1, 1), favs);
        assert_eq!(move_favorite(&favs, 0, -1), favs);
    }
}
