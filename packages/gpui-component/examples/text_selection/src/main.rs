use gpui::{prelude::FluentBuilder as _, *};
use gpui_component::{
    button::Button,
    input::{Input, InputState},
    text::TextView,
    *,
};
use gpui_component_assets::Assets;

struct ChatExample {
    input: Entity<InputState>,
}

impl ChatExample {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Type here (selection must NOT start from here)")
            }),
        }
    }

    fn bubble(&self, ix: usize, text: &str, mine: bool, cx: &App) -> impl IntoElement {
        div().flex().when(mine, |this| this.justify_end()).child(
            div()
                .max_w(px(420.))
                .p_3()
                .rounded_lg()
                .bg(if mine {
                    cx.theme().primary.opacity(0.1)
                } else {
                    cx.theme().muted
                })
                .child(TextView::markdown(("msg", ix), text).selectable(true)),
        )
    }
}

impl Render for ChatExample {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .child(self.bubble(0, "**Hello!** How can I help you today?", false, cx))
            .child(self.bubble(
                1,
                "I want to select text *across* multiple bubbles.",
                true,
                cx,
            ))
            .child(self.bubble(
                2,
                "Sure — drag from anywhere, even from the blank space between \
                 bubbles, then press `cmd-c` to copy everything.",
                false,
                cx,
            ))
            .child(self.bubble(3, "Nice, it also keeps the top-to-bottom order.", true, cx))
            .child(div().flex_1())
            .child(Button::new("noop").label("Clicking me must not start selection"))
            .child(Input::new(&self.input))
    }
}

fn main() {
    let app = gpui_platform::application().with_assets(Assets);

    app.run(move |cx| {
        gpui_component::init(cx);

        let window_options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(800.), px(600.)), cx)),
            ..Default::default()
        };

        cx.spawn(async move |cx| {
            cx.open_window(window_options, |window, cx| {
                let view = cx.new(|cx| ChatExample::new(window, cx));

                cx.new(|cx| Root::new(view, window, cx))
            })
            .expect("Failed to open window");
        })
        .detach();
    });
}
