//! Minimal Oekaki drawing canvas for the Quick Reply (Step 5.4, `src/oekaki.ts`): draw on a
//! blank page or over the attached image with a round brush (colors, sizes, eraser = white,
//! undo, clear), then attach the result as a PNG.
//!
//! Strokes are kept as brush stamps in image pixels. The view draws them live as GPU quads
//! (no texture re-upload per mouse move); [`OekakiCanvas::rasterize`] paints the same stamps
//! into an RGBA image for export, so what you see is what gets attached.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    Bounds, Context, EventEmitter, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, Pixels, Render, RenderImage, StatefulInteractiveElement, Styled,
    Window, canvas, div, fill, img, point, px, size,
};

use crate::theme::ThemePalette;

pub const DEFAULT_WIDTH: u32 = 400;
pub const DEFAULT_HEIGHT: u32 = 300;
/// Largest on-screen canvas; bigger images are shown scaled down (drawn at full size).
const MAX_VIEW_W: f32 = 560.0;
const MAX_VIEW_H: f32 = 400.0;

pub const COLORS: [[u8; 3]; 8] = [
    [0, 0, 0],
    [255, 255, 255],
    [200, 30, 30],
    [30, 150, 50],
    [40, 80, 210],
    [240, 200, 20],
    [240, 120, 20],
    [140, 60, 170],
];
pub const SIZES: [f32; 4] = [2.0, 4.0, 8.0, 16.0];

/// One brush stroke in image pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Stroke {
    pub color: [u8; 3],
    pub size: f32,
    pub points: Vec<(f32, f32)>,
}

impl Stroke {
    /// Brush stamp centers along the stroke, spaced by a third of the brush size.
    pub fn stamps(&self) -> Vec<(f32, f32)> {
        let spacing = (self.size / 3.0).max(0.75);
        let mut out = Vec::new();
        let Some(&first) = self.points.first() else {
            return out;
        };
        out.push(first);
        for w in self.points.windows(2) {
            let (a, b) = (w[0], w[1]);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let dist = (dx * dx + dy * dy).sqrt();
            let n = (dist / spacing).ceil() as usize;
            for i in 1..=n {
                let t = i as f32 / n as f32;
                out.push((a.0 + dx * t, a.1 + dy * t));
            }
        }
        out
    }
}

/// The drawing: size, optional background image (RGBA) and strokes.
#[derive(Debug, Clone, PartialEq)]
pub struct OekakiCanvas {
    pub width: u32,
    pub height: u32,
    pub background: Option<image::RgbaImage>,
    pub strokes: Vec<Stroke>,
}

impl OekakiCanvas {
    pub fn blank(width: u32, height: u32) -> Self {
        Self {
            width: width.max(1),
            height: height.max(1),
            background: None,
            strokes: Vec::new(),
        }
    }

    pub fn over_image(bg: image::RgbaImage) -> Self {
        let (width, height) = bg.dimensions();
        Self {
            width,
            height,
            background: Some(bg),
            strokes: Vec::new(),
        }
    }

    /// The pixels to attach: background (or white) with every stamp painted as a disc.
    pub fn rasterize(&self) -> image::RgbaImage {
        let mut out = self.background.clone().unwrap_or_else(|| {
            image::RgbaImage::from_pixel(self.width, self.height, image::Rgba([255; 4]))
        });
        for s in &self.strokes {
            let r = (s.size / 2.0).max(0.5);
            let px = image::Rgba([s.color[0], s.color[1], s.color[2], 255]);
            for (cx, cy) in s.stamps() {
                let x0 = (cx - r).floor().max(0.0) as u32;
                let y0 = (cy - r).floor().max(0.0) as u32;
                let x1 = ((cx + r).ceil() as u32).min(self.width);
                let y1 = ((cy + r).ceil() as u32).min(self.height);
                for y in y0..y1 {
                    for x in x0..x1 {
                        let (fx, fy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                        if fx * fx + fy * fy <= r * r {
                            out.put_pixel(x, y, px);
                        }
                    }
                }
            }
        }
        out
    }

    pub fn to_png(&self) -> Result<Vec<u8>, String> {
        let img = self.rasterize();
        crate::qr_model::encode_png(img.width(), img.height(), img.as_raw())
    }

    /// On-screen scale so the canvas fits the dialog.
    pub fn view_scale(&self) -> f32 {
        (MAX_VIEW_W / self.width as f32)
            .min(MAX_VIEW_H / self.height as f32)
            .min(1.0)
    }
}

/// A stroke ready to paint: color, brush size, stamp centers.
type PaintedStroke = (gpui::Rgba, f32, Vec<(f32, f32)>);

/// What the Oekaki dialog reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OekakiEvent {
    /// PNG bytes to attach.
    Done(Vec<u8>),
    Cancel,
}

pub struct OekakiView {
    pub canvas: OekakiCanvas,
    color: [u8; 3],
    size: f32,
    drawing: bool,
    palette: &'static ThemePalette,
    bg_image: Option<Arc<RenderImage>>,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    error: Option<String>,
}

impl EventEmitter<OekakiEvent> for OekakiView {}

impl OekakiView {
    /// A blank canvas, or one over `source` (image bytes) when it decodes.
    pub fn new(source: Option<&[u8]>, palette: &'static ThemePalette) -> Self {
        let decoded = source.and_then(|b| {
            let media = media_engine::decode_image_bytes(b, None).ok()?;
            crate::thumbs::first_frame(&media)
        });
        let (canvas, bg_image) = match decoded {
            Some(rgba) => {
                let mut bgra = rgba.clone();
                crate::thumbs::rgba_to_bgra(&mut bgra);
                (
                    OekakiCanvas::over_image(rgba),
                    Some(Arc::new(RenderImage::new(vec![image::Frame::new(bgra)]))),
                )
            }
            None => (OekakiCanvas::blank(DEFAULT_WIDTH, DEFAULT_HEIGHT), None),
        };
        Self {
            canvas,
            color: COLORS[0],
            size: SIZES[1],
            drawing: false,
            palette,
            bg_image,
            bounds: Rc::new(Cell::new(None)),
            error: None,
        }
    }

    pub fn background_image(&self) -> Option<Arc<RenderImage>> {
        self.bg_image.clone()
    }

    fn to_canvas(&self, pos: gpui::Point<Pixels>) -> Option<(f32, f32)> {
        let b = self.bounds.get()?;
        let s = self.canvas.view_scale();
        let x = f32::from(pos.x - b.left()) / s;
        let y = f32::from(pos.y - b.top()) / s;
        Some((
            x.clamp(0.0, self.canvas.width as f32),
            y.clamp(0.0, self.canvas.height as f32),
        ))
    }

    fn on_down(&mut self, e: &MouseDownEvent, _w: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.to_canvas(e.position) {
            self.drawing = true;
            self.canvas.strokes.push(Stroke {
                color: self.color,
                size: self.size,
                points: vec![p],
            });
            cx.notify();
        }
    }

    fn on_move(&mut self, e: &MouseMoveEvent, _w: &mut Window, cx: &mut Context<Self>) {
        if !self.drawing || !e.dragging() {
            self.drawing = false;
            return;
        }
        if let (Some(p), Some(s)) = (self.to_canvas(e.position), self.canvas.strokes.last_mut()) {
            s.points.push(p);
            cx.notify();
        }
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        match self.canvas.to_png() {
            Ok(png) => cx.emit(OekakiEvent::Done(png)),
            Err(e) => {
                self.error = Some(format!("Could not export the drawing: {e}"));
                cx.notify();
            }
        }
    }
}

fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
    active: bool,
    p: &'static ThemePalette,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id.into())
        .px(px(6.0))
        .py(px(1.0))
        .border_1()
        .border_color(if active {
            p.border_highlight.to_gpui()
        } else {
            p.border_input.to_gpui()
        })
        .bg(p.bg_button.to_gpui())
        .cursor_pointer()
        .hover(|s| s.bg(p.bg_hover.to_gpui()))
        .child(label.into())
}

impl Render for OekakiView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let scale = self.canvas.view_scale();
        let (vw, vh) = (
            self.canvas.width as f32 * scale,
            self.canvas.height as f32 * scale,
        );
        let strokes: Vec<PaintedStroke> = self
            .canvas
            .strokes
            .iter()
            .map(|s| {
                (
                    gpui::Rgba {
                        r: s.color[0] as f32 / 255.0,
                        g: s.color[1] as f32 / 255.0,
                        b: s.color[2] as f32 / 255.0,
                        a: 1.0,
                    },
                    s.size,
                    s.stamps(),
                )
            })
            .collect();
        let bounds_cell = Rc::clone(&self.bounds);
        let paint_layer = canvas(
            move |b, _, _| {
                bounds_cell.set(Some(b));
                b
            },
            move |b, _, window, _| {
                window.with_content_mask(Some(gpui::ContentMask { bounds: b }), |window| {
                    for (color, size_px, stamps) in &strokes {
                        let d = (size_px * scale).max(1.0);
                        for (x, y) in stamps {
                            let origin = point(
                                b.left() + px(x * scale - d / 2.0),
                                b.top() + px(y * scale - d / 2.0),
                            );
                            window.paint_quad(
                                fill(Bounds::new(origin, size(px(d), px(d))), *color)
                                    .corner_radii(px(d / 2.0)),
                            );
                        }
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let mut surface = div()
            .id("oekaki-surface")
            .relative()
            .w(px(vw))
            .h(px(vh))
            .bg(gpui::white())
            .border_1()
            .border_color(p.border_strong.to_gpui())
            .cursor(gpui::CursorStyle::Crosshair)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_down))
            .on_mouse_move(cx.listener(Self::on_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.drawing = false),
            );
        if let Some(bg) = self.bg_image.clone() {
            surface = surface.child(img(bg).absolute().top_0().left_0().w(px(vw)).h(px(vh)));
        }
        surface = surface.child(paint_layer);

        let mut colors = div().flex().flex_row().gap(px(3.0));
        for (i, c) in COLORS.iter().enumerate() {
            let c = *c;
            let active = self.color == c;
            colors = colors.child(
                div()
                    .id(("oekaki-color", i))
                    .size(px(16.0))
                    .bg(gpui::Rgba {
                        r: c[0] as f32 / 255.0,
                        g: c[1] as f32 / 255.0,
                        b: c[2] as f32 / 255.0,
                        a: 1.0,
                    })
                    .border_2()
                    .border_color(if active {
                        p.border_highlight.to_gpui()
                    } else {
                        p.border_input.to_gpui()
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.color = c;
                        cx.notify();
                    })),
            );
        }
        let mut sizes = div().flex().flex_row().gap(px(3.0));
        for (i, s) in SIZES.iter().enumerate() {
            let s = *s;
            sizes = sizes.child(
                button(("oekaki-size", i), format!("{s}px"), self.size == s, p).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.size = s;
                        cx.notify();
                    }),
                ),
            );
        }
        let actions = div()
            .flex()
            .flex_row()
            .gap(px(4.0))
            .child(
                button("oekaki-undo", "Undo", false, p).on_click(cx.listener(|this, _, _, cx| {
                    this.canvas.strokes.pop();
                    cx.notify();
                })),
            )
            .child(
                button("oekaki-clear", "Clear", false, p).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.canvas.strokes.clear();
                        cx.notify();
                    },
                )),
            )
            .child(div().flex_1())
            .child(
                button("oekaki-cancel", "Cancel", false, p)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(OekakiEvent::Cancel))),
            )
            .child(
                button("oekaki-done", "Attach drawing", true, p)
                    .on_click(cx.listener(|this, _, _, cx| this.finish(cx))),
            );

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .p(px(8.0))
            .bg(p.bg_elevated.to_gpui())
            .border_1()
            .border_color(p.border_strong.to_gpui())
            .text_color(p.text_primary.to_gpui())
            .child(div().font_weight(gpui::FontWeight::BOLD).child(format!(
                "Oekaki — {}×{}",
                self.canvas.width, self.canvas.height
            )))
            .child(surface)
            .child(colors)
            .child(sizes)
            .child(actions);
        if let Some(e) = self.error.clone() {
            body = body.child(div().text_color(p.text_error.to_gpui()).child(e));
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_interpolate_strokes() {
        let s = Stroke {
            color: [0, 0, 0],
            size: 3.0,
            points: vec![(0.0, 0.0), (10.0, 0.0)],
        };
        let st = s.stamps();
        assert_eq!(st.first(), Some(&(0.0, 0.0)));
        assert_eq!(st.last(), Some(&(10.0, 0.0)));
        assert!(
            st.len() >= 11,
            "1 px spacing for a 3 px brush: {}",
            st.len()
        );
        let dot = Stroke {
            points: vec![(5.0, 5.0)],
            ..s
        };
        assert_eq!(dot.stamps(), vec![(5.0, 5.0)]);
    }

    #[test]
    fn rasterize_and_export_png() {
        let mut c = OekakiCanvas::blank(20, 10);
        c.strokes.push(Stroke {
            color: [255, 0, 0],
            size: 4.0,
            points: vec![(2.0, 5.0), (17.0, 5.0)],
        });
        let img = c.rasterize();
        assert_eq!(img.dimensions(), (20, 10));
        assert_eq!(img.get_pixel(10, 5).0, [255, 0, 0, 255], "on the line");
        assert_eq!(img.get_pixel(10, 0).0, [255, 255, 255, 255], "white page");
        assert_eq!(img.get_pixel(19, 9).0, [255, 255, 255, 255]);
        let png = c.to_png().unwrap();
        let back = media_engine::decode_image_bytes(&png, None).unwrap();
        let frame = crate::thumbs::first_frame(&back).unwrap();
        assert_eq!(frame.dimensions(), (20, 10));
        assert_eq!(frame.get_pixel(10, 5).0, [255, 0, 0, 255]);
        // Over an image: the background shows where nothing was drawn.
        let bg = image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]));
        let over = OekakiCanvas::over_image(bg);
        assert_eq!(over.rasterize().get_pixel(0, 0).0, [1, 2, 3, 255]);
        assert_eq!(OekakiCanvas::blank(1000, 100).view_scale(), 0.56);
        assert_eq!(OekakiCanvas::blank(100, 100).view_scale(), 1.0);
    }
}
