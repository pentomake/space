use gpui::{App, Global};

use crate::{ScrollbarMode, ScrollbarStyles, SemanticThemeTokens};

#[derive(Clone, Default)]
pub struct Theme {
    pub tokens: SemanticThemeTokens,
    pub scrollbar: ScrollbarTheme,
    pub resizable: ResizableTheme,
}

impl Global for Theme {}

impl Theme {
    pub fn global(cx: &App) -> Self {
        cx.try_global::<Self>().cloned().unwrap_or_default()
    }

    pub fn global_mut(cx: &mut App) -> &mut Self {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }
        cx.global_mut::<Self>()
    }
}

pub(crate) trait ActiveTheme {
    fn theme(&self) -> Theme;
}

impl ActiveTheme for App {
    #[inline(always)]
    fn theme(&self) -> Theme {
        Theme::global(self)
    }
}

#[derive(Clone, Default)]
pub struct ScrollbarTheme {
    pub mode: ScrollbarMode,
    pub styles: ScrollbarStyles,
}

#[derive(Clone, Copy, Default)]
pub struct ResizableTheme {
    pub handle: gpui::Hsla,
    pub active_handle: gpui::Hsla,
}
