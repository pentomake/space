use std::borrow::Cow;
use std::cell::RefCell;

use gpui::{prelude::*, *};
use gpui_component::{
    Root,
    theme::{Theme, ThemeMode},
};
use gpui_component_assets::Assets;
use gpui_component_story::{Gallery, StoryRoot};
use wasm_bindgen::prelude::*;

thread_local! {
    static APPLICATION: RefCell<Option<ApplicationHandle>> = const { RefCell::new(None) };
}

fn apply_theme(mode: ThemeMode, cx: &mut App) {
    Theme::change(mode, None, cx);
    let theme = cx.global_mut::<Theme>();
    theme.font_family = "Inter Variable".into();
    theme.mono_font_family = "JetBrains Mono".into();
}

#[cfg(target_family = "wasm")]
#[wasm_bindgen]
pub fn set_theme(dark: bool) {
    let mode = if dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    APPLICATION.with(|application| {
        if let Some(handle) = application.borrow().as_ref() {
            handle.update(|cx| {
                apply_theme(mode, cx);
                cx.refresh_windows();
            });
        }
    });
}

#[wasm_bindgen]
pub fn run(story: Option<String>, dark: Option<bool>) -> Result<(), JsValue> {
    console_error_panic_hook::set_once();

    console_log::init_with_level(log::Level::Info).expect("Failed to initialize logger");

    tracing_wasm::set_as_global_default();

    #[cfg(target_family = "wasm")]
    gpui_platform::web_init();
    #[cfg(not(target_family = "wasm"))]
    let app = gpui_platform::application();
    #[cfg(target_family = "wasm")]
    let app = gpui_platform::single_threaded_web();

    let app = app.with_assets(Assets::new(
        "https://longbridge.github.io/gpui-component/gallery/",
    ));
    let launch = move |cx: &mut App| {
        gpui_component_story::init(cx);

        let ui_font = Cow::Borrowed(include_bytes!("../fonts/Inter-Regular.ttf").as_slice());
        let cjk_font =
            Cow::Borrowed(include_bytes!("../fonts/NotoSansSC-Regular-subset.ttf").as_slice());
        let emoji_font = Cow::Borrowed(include_bytes!("../fonts/NotoEmoji-Regular.ttf").as_slice());
        let jetbrains_mono =
            Cow::Borrowed(include_bytes!("../fonts/JetBrainsMono-Regular.ttf").as_slice());
        cx.text_system()
            .add_fonts(vec![ui_font, cjk_font, emoji_font, jetbrains_mono])
            .expect("Failed to load fonts");

        apply_theme(
            match dark {
                Some(true) => ThemeMode::Dark,
                _ => ThemeMode::Light,
            },
            cx,
        );

        cx.open_window(WindowOptions::default(), move |window, cx| {
            let embedded = story.is_some();
            let view = match story.as_deref() {
                Some(story) => Gallery::embedded_view(story, window, cx),
                None => Gallery::view(None, window, cx),
            };
            let story_root = cx.new(|cx| {
                if embedded {
                    StoryRoot::embedded(view, window, cx)
                } else {
                    StoryRoot::new("GPUI Component", view, window, cx)
                }
            });
            cx.new(|cx| Root::new(story_root, window, cx))
        })
        .expect("Failed to open window");
        cx.activate(true);
    };

    #[cfg(target_family = "wasm")]
    APPLICATION.with(|application| {
        *application.borrow_mut() = Some(app.run_embedded(launch));
    });
    #[cfg(not(target_family = "wasm"))]
    app.run(launch);

    Ok(())
}
