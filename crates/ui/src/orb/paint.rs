use gpui::{
    BorderStyle, Bounds, PathBuilder, Pixels, Point, Window, opaque_grey, point, px, quad, size,
    transparent_black,
};
use space_orb::engine::{Frame, Line};

fn ink_color(white: f32, alpha: f32, dark: bool) -> gpui::Hsla {
    let w = white.clamp(0.0, 1.0);
    let lightness = if dark { 1.0 - w } else { w };
    opaque_grey(lightness, alpha.clamp(0.0, 1.0))
}

fn paint_lines(window: &mut Window, origin: Point<Pixels>, lines: &[Line], dark: bool, scale: f32) {
    for l in lines {
        if l.a < 0.02 {
            continue;
        }
        let mut b = PathBuilder::stroke(px(l.w * scale));
        b.move_to(point(
            origin.x + px(l.x1 * scale),
            origin.y + px(l.y1 * scale),
        ));
        b.line_to(point(
            origin.x + px(l.x2 * scale),
            origin.y + px(l.y2 * scale),
        ));
        if let Ok(path) = b.build() {
            window.paint_path(path, ink_color(l.white, l.a, dark));
        }
    }
}

fn paint_dots(
    window: &mut Window,
    origin: Point<Pixels>,
    frame: &Frame,
    dark: bool,
    r_min: f32,
    scale: f32,
) {
    for d in &frame.dots {
        if d.a < 0.02 {
            continue;
        }
        let r = d.r.max(r_min) * scale;
        let diameter = r * 2.0;
        let bounds = Bounds {
            origin: point(
                origin.x + px(d.x * scale - r),
                origin.y + px(d.y * scale - r),
            ),
            size: size(px(diameter), px(diameter)),
        };

        window.paint_quad(quad(
            bounds,
            px(r),
            ink_color(d.white, d.a, dark),
            px(0.),
            transparent_black(),
            BorderStyle::default(),
        ));
    }
}

fn no_layer() -> bool {
    static N: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *N.get_or_init(|| std::env::var("ORB_NO_LAYER").as_deref() == Ok("1"))
}

pub fn paint_frame(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    frame: &Frame,
    dark: bool,
    r_min: f32,
    scale: f32,
) {
    if no_layer() {
        paint_lines(window, bounds.origin, &frame.lines, dark, scale);
        paint_dots(window, bounds.origin, frame, dark, r_min, scale);
        return;
    }

    window.paint_layer(bounds, |window| {
        paint_lines(window, bounds.origin, &frame.lines, dark, scale);
        paint_dots(window, bounds.origin, frame, dark, r_min, scale);
    });
}
