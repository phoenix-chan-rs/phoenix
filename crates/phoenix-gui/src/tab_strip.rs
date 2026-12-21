//! Browser-style tab row at the top of the XT header (`src/tabs.ts` + `src/tabs.css`).
//!
//! Click activates, `×` or middle-click closes, `+` opens a tab, dragging a tab onto another
//! moves it there (onto the empty strip area: to the end), the wheel scrolls the row.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AppContext, Context, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, SharedString, StatefulInteractiveElement, Styled, div, px, rgba,
};

use crate::shell::PhoenixShell;
use crate::tab_state::TabInfo;
use crate::widgets::{DraggedTab, tooltip};

const SPINNER: [&str; 4] = ["◐", "◓", "◑", "◒"];

impl PhoenixShell {
    pub(crate) fn render_tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.theme.palette();
        let infos: Vec<TabInfo> = self
            .tabs
            .as_ref()
            .map(|t| {
                t.tab_infos_with_you(&self.watched, &self.watcher.you_info, self.label_settings())
            })
            .unwrap_or_default();
        let count = infos.len();

        let tabs = infos.into_iter().enumerate().map(|(index, t)| {
            let id = t.id;
            let label: SharedString = t.label.clone().into();
            let mut text = div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .flex()
                .flex_row();
            if !t.prefix.is_empty() {
                let mut prefix = div()
                    .flex_none()
                    .font_weight(FontWeight::BOLD)
                    .child(t.prefix.clone());
                if t.quoting_you {
                    prefix = prefix.text_color(p.text_error.to_gpui());
                }
                text = text.child(prefix);
            }
            let mut label_el = div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .child(label.clone());
            if t.dead {
                label_el = label_el.line_through();
            }
            text = text.child(label_el);

            let icon = if t.loading {
                div()
                    .flex_none()
                    .w(px(11.0))
                    .child(
                        div()
                            .with_animation(
                                ("tab-spin", id),
                                Animation::new(Duration::from_millis(800)).repeat(),
                                |el, delta| {
                                    let frame = ((delta * 4.0) as usize).min(3);
                                    el.child(SPINNER[frame])
                                },
                            )
                            .into_any_element(),
                    )
                    .into_any_element()
            } else {
                div().into_any_element()
            };

            let close = div()
                .id(("tab-close", id))
                .flex_none()
                .px(px(3.0))
                .line_height(px(14.0))
                .opacity(0.7)
                .cursor_pointer()
                .hover(|s| s.opacity(1.0).text_color(p.text_link.to_gpui()))
                .tooltip(tooltip("Close tab (Ctrl+W)", p))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.with_tabs(cx, |tabs| tabs.close(id));
                }))
                .child("×");

            let (bg, fg, height, opacity) = if t.active {
                (p.bg_surface, p.text_primary, 20.0, 1.0)
            } else {
                (p.bg_page, p.text_muted, 19.0, 0.85)
            };
            let drag = DraggedTab {
                id,
                label: label.clone(),
                palette: p,
            };
            let mut tab = div()
                .id(("tab", id))
                .relative()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(3.0))
                .flex_shrink(1.0)
                .flex_basis(px(190.0))
                .min_w(px(90.0))
                .max_w(px(190.0))
                .h(px(height))
                .pl(px(5.0))
                .pr(px(2.0))
                .border_1()
                .border_b_0()
                .border_color(p.xt_header_border.to_gpui())
                .rounded_t(px(3.0))
                .bg(bg.to_gpui())
                .text_color(fg.to_gpui())
                .opacity(opacity)
                .hover(|s| s.opacity(1.0).text_color(p.text_primary.to_gpui()))
                .tooltip(tooltip(t.tooltip.clone(), p))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.with_tabs(cx, |tabs| {
                        tabs.model.activate(id);
                    });
                }))
                .on_mouse_up(
                    MouseButton::Middle,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.with_tabs(cx, |tabs| tabs.close(id));
                    }),
                )
                .on_drag(drag, |d, _offset, _window, cx| cx.new(|_| d.clone()))
                .drag_over::<DraggedTab>(move |s, _, _, _| s.border_color(p.text_link.to_gpui()))
                .on_drop(cx.listener(move |this, dragged: &DraggedTab, _, cx| {
                    cx.stop_propagation();
                    let from = dragged.id;
                    this.with_tabs(cx, |tabs| {
                        tabs.model.move_tab(from, index as isize);
                    });
                }));
            if t.active {
                tab = tab.mb(px(-1.0));
            }
            tab.child(icon).child(text).child(close)
        });

        let list = div()
            .id("tab-list")
            .flex()
            .flex_row()
            .items_end()
            .gap(px(1.0))
            .min_w_0()
            .overflow_x_scroll()
            .children(tabs);

        let new_tab = div()
            .id("tab-new")
            .flex_none()
            .ml(px(2.0))
            .px(px(3.0))
            .line_height(px(14.0))
            .font_weight(FontWeight::BOLD)
            .text_size(px(11.0 * 96.0 / 72.0))
            .opacity(0.7)
            .cursor_pointer()
            .hover(|s| s.opacity(1.0).text_color(p.text_link.to_gpui()))
            .tooltip(tooltip("New tab (Ctrl+T)", p))
            .on_click(cx.listener(|this, _, _, cx| {
                this.with_tabs(cx, |tabs| {
                    tabs.new_tab();
                });
            }))
            .child("+");

        div()
            .id("tab-strip")
            .flex()
            .flex_row()
            .items_end()
            .min_w_0()
            .h(px(22.0))
            .mb(px(3.0))
            .mx(px(-4.0))
            .pt(px(2.0))
            .px(px(4.0))
            .border_b_1()
            .border_color(p.xt_header_border.to_gpui())
            .bg(rgba(0x0000001f))
            .text_color(p.text_muted.to_gpui())
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, _, cx| {
                let from = dragged.id;
                this.with_tabs(cx, |tabs| {
                    tabs.model.move_tab(from, count as isize);
                });
            }))
            .child(self.render_history_buttons(cx))
            .child(list)
            .child(new_tab)
    }
}
