use gpui::{AnyView, App, Div, IntoElement, SharedString, Window, div, prelude::*, px};

use crate::theme::Theme;

const POINTER_GAP: f32 = 8.0;

const CARD_MAX_WIDTH: f32 = 320.0;
const CARD_PAD_X: f32 = 9.0;
const CARD_PAD_Y: f32 = 6.0;
const CARD_BORDER: f32 = 1.0;

const CARD_LINE_HEIGHT: f32 = 15.0;

pub(crate) fn card(theme: &Theme) -> Div {
    div()
        .max_w(px(CARD_MAX_WIDTH))
        .px(px(CARD_PAD_X))
        .py(px(CARD_PAD_Y))
        .rounded(px(6.0))
        .border_1()
        .border_color(theme.border)
        .bg(crate::popover::surface_bg(theme))
        .text_size(px(11.0))
        .line_height(px(CARD_LINE_HEIGHT))
        .text_color(theme.text_muted)
}

#[derive(Clone, Copy)]
pub(crate) struct SizeHint {
    width: f32,
    height: f32,
}

impl SizeHint {
    pub(crate) const MAX_CARD: Self = Self {
        width: CARD_MAX_WIDTH,
        height: 96.0,
    };

    pub(crate) const fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }

    pub(crate) fn text(window: &mut Window, theme: &Theme, text: &str) -> Self {
        let usable = CARD_MAX_WIDTH - 2.0 * (CARD_PAD_X + CARD_BORDER);
        let mut width: f32 = 0.0;
        let mut lines = 0usize;
        for paragraph in text.split('\n') {
            let mut line = String::new();
            for word in paragraph.split_whitespace() {
                let word_width = shaped_width(window, theme, word);
                let candidate = if line.is_empty() {
                    word.to_string()
                } else {
                    format!("{line} {word}")
                };
                if !line.is_empty() && shaped_width(window, theme, &candidate) > usable {
                    width = width.max(shaped_width(window, theme, &line));
                    lines += 1;
                    line = word.to_string();
                } else {
                    line = candidate;
                }

                if line == word && word_width > usable {
                    lines += (word_width / usable).ceil() as usize - 1;
                    width = width.max(usable);
                }
            }
            width = width.max(shaped_width(window, theme, &line));
            lines += 1;
        }
        Self {
            width: (width + 2.0 * (CARD_PAD_X + CARD_BORDER)).min(CARD_MAX_WIDTH),
            height: lines.max(1) as f32 * CARD_LINE_HEIGHT + 2.0 * (CARD_PAD_Y + CARD_BORDER),
        }
    }
}

fn shaped_width(window: &mut Window, theme: &Theme, text: &str) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let mut font = window.text_style().font();
    font.family = theme.font_sans.clone();
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .shape_line(text.to_string().into(), px(11.0), &[run], None);
    f32::from(line.width)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Above,
    Below,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Align {
    Start,

    Center,

    End,
}

fn choose(
    mouse: gpui::Point<gpui::Pixels>,
    viewport: gpui::Size<gpui::Pixels>,
    size: SizeHint,
) -> (Side, Align) {
    let (mx, my) = (f32::from(mouse.x), f32::from(mouse.y));
    let (vw, vh) = (f32::from(viewport.width), f32::from(viewport.height));
    let side = if my - POINTER_GAP - size.height >= 0.0 {
        Side::Above
    } else if my + POINTER_GAP + size.height <= vh {
        Side::Below
    } else if my >= vh - my {
        Side::Above
    } else {
        Side::Below
    };
    let half = size.width / 2.0;
    let align = if mx - half < 0.0 {
        Align::Start
    } else if mx + half > vw {
        Align::End
    } else {
        Align::Center
    };
    (side, align)
}

pub(crate) fn place(
    card: impl IntoElement,
    window: &mut Window,
    size: SizeHint,
) -> gpui::AnyElement {
    let (side, align) = choose(window.mouse_position(), window.viewport_size(), size);
    let card = crate::frost::frosted(6.0, crate::frost::MENU_BLUR, card);
    let gap = px(POINTER_GAP);
    let column = div()
        .w(px(0.0))
        .h(px(0.0))
        .flex()
        .flex_col()
        .when(side == Side::Above, |el| el.justify_end())
        .when(side == Side::Below, |el| el.justify_start());
    let row = div()
        .w(px(0.0))
        .flex_none()
        .flex()
        .flex_row()
        .when(align == Align::Start, |el| el.justify_start())
        .when(align == Align::Center, |el| el.justify_center())
        .when(align == Align::End, |el| el.justify_end());
    column
        .child(
            row.child(
                div()
                    .flex_none()
                    .when(side == Side::Above, |el| el.mb(gap))
                    .when(side == Side::Below, |el| el.mt(gap))
                    .child(card),
            ),
        )
        .into_any_element()
}

pub struct TextTooltip {
    text: SharedString,
}

impl gpui::Render for TextTooltip {
    fn render(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl IntoElement {
        let theme = Theme::of(cx).clone();
        let size = SizeHint::text(window, &theme, &self.text);
        let card = card(&theme).child(self.text.clone());
        place(card, window, size)
    }
}

pub fn text_tooltip(
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |_, cx| cx.new(|_| TextTooltip { text: text.clone() }).into()
}

pub fn text_tooltip_above(
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    text_tooltip(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{MouseMoveEvent, TestAppContext, VisualTestContext, point, size};

    struct Harness {
        text: SharedString,
    }

    impl gpui::Render for Harness {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let theme = Theme::of(cx).clone();
            let hint = SizeHint::text(window, &theme, &self.text);
            let card = card(&theme)
                .debug_selector(|| "tooltip-test-card".into())
                .child(self.text.clone());
            div()
                .debug_selector(|| "tooltip-test-anchor".into())
                .child(place(card, window, hint))
        }
    }

    #[test]
    fn placement_prefers_above_centered_and_hugs_the_side_with_room() {
        let viewport = size(px(1000.0), px(800.0));
        let chip = SizeHint::new(200.0, 40.0);

        assert_eq!(
            choose(point(px(500.0), px(400.0)), viewport, chip),
            (Side::Above, Align::Center)
        );

        assert_eq!(
            choose(point(px(500.0), px(20.0)), viewport, chip),
            (Side::Below, Align::Center)
        );

        assert_eq!(
            choose(point(px(500.0), px(780.0)), viewport, chip),
            (Side::Above, Align::Center)
        );

        assert_eq!(
            choose(point(px(50.0), px(400.0)), viewport, chip),
            (Side::Above, Align::Start)
        );

        assert_eq!(
            choose(point(px(950.0), px(400.0)), viewport, chip),
            (Side::Above, Align::End)
        );
    }

    #[gpui::test]
    fn scaffold_places_the_card_around_the_pointer(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::dark());
        });
        let (_view, cx) = cx.add_window_view(|_, _| Harness {
            text: "Hello".into(),
        });
        cx.simulate_resize(size(px(1000.0), px(800.0)));
        let draw_at = |cx: &mut VisualTestContext, x: f32, y: f32| {
            cx.simulate_event(MouseMoveEvent {
                position: point(px(x), px(y)),
                pressed_button: None,
                ..Default::default()
            });
            cx.update(|window, cx| window.draw(cx).clear());
            cx.debug_bounds("tooltip-test-card").unwrap()
        };

        let card = draw_at(cx, 500.0, 400.0);
        assert!(
            f32::from(card.center().x).abs() <= 1.0,
            "centered over the pointer: {}",
            f32::from(card.center().x)
        );
        assert!(
            (f32::from(card.bottom()) + 8.0).abs() <= 1.0,
            "above the pointer by the gap: {}",
            f32::from(card.bottom())
        );

        let card = draw_at(cx, 500.0, 20.0);
        assert!(
            (f32::from(card.top()) - 8.0).abs() <= 1.0,
            "below the pointer by the gap: {}",
            f32::from(card.top())
        );

        let card = draw_at(cx, 10.0, 400.0);
        assert!(
            f32::from(card.left()).abs() <= 1.0,
            "left edge at the pointer: {}",
            f32::from(card.left())
        );
        let card = draw_at(cx, 990.0, 400.0);
        assert!(
            f32::from(card.right()).abs() <= 1.0,
            "right edge at the pointer: {}",
            f32::from(card.right())
        );
    }
}
