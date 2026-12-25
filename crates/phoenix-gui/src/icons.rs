//! Small line icons drawn as paths, in the shapes 4chan XT's Font Awesome icons have
//! (`fa-download`, `fa-angle-down`). The UI font has no glyph for them, so text arrows
//! like `⤓` showed as an empty box.

use gpui::{Hsla, IntoElement, PathBuilder, Pixels, Point, Styled, canvas, point, px};

fn at(origin: Point<Pixels>, x: f32, y: f32, s: f32) -> Point<Pixels> {
    point(origin.x + px(x * s), origin.y + px(y * s))
}

/// `fa-download`: an arrow pointing down into an open tray, `size` px square.
pub fn download(color: Hsla, size: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let o = bounds.origin;
            let s = size / 12.0;
            let mut arrow = PathBuilder::stroke(px(1.4 * s.max(1.0)));
            arrow.move_to(at(o, 6.0, 1.0, s));
            arrow.line_to(at(o, 6.0, 8.0, s));
            arrow.move_to(at(o, 2.8, 5.0, s));
            arrow.line_to(at(o, 6.0, 8.2, s));
            arrow.line_to(at(o, 9.2, 5.0, s));
            arrow.move_to(at(o, 1.0, 8.0, s));
            arrow.line_to(at(o, 1.0, 11.0, s));
            arrow.line_to(at(o, 11.0, 11.0, s));
            arrow.line_to(at(o, 11.0, 8.0, s));
            if let Ok(path) = arrow.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w(px(size))
    .h(px(size))
}

/// `fa-angle-down`: a small chevron, `size` px square.
pub fn angle_down(color: Hsla, size: f32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let o = bounds.origin;
            let s = size / 10.0;
            let mut path = PathBuilder::stroke(px(1.6 * s.max(1.0)));
            path.move_to(at(o, 2.0, 3.5, s));
            path.line_to(at(o, 5.0, 6.5, s));
            path.line_to(at(o, 8.0, 3.5, s));
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
    .w(px(size))
    .h(px(size))
}
