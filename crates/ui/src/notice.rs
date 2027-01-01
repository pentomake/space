use gpui::{AnyElement, Div, FontWeight, SharedString, div, prelude::*, px};

use crate::theme::Theme;

pub enum NoticeChipIcon {
    Plain,

    Tile,
}

pub fn notice_chip(
    theme: &Theme,
    warning: bool,
    label: &'static str,
    message: impl Into<SharedString>,
    icon: NoticeChipIcon,
) -> Div {
    notice_chip_with_action(theme, warning, label, message, icon, None)
}

pub fn notice_chip_with_action(
    theme: &Theme,
    warning: bool,
    label: &'static str,
    message: impl Into<SharedString>,
    icon: NoticeChipIcon,
    action: Option<AnyElement>,
) -> Div {
    let (accent, muted) = if warning {
        (theme.warning, theme.warning_muted)
    } else {
        (theme.danger, theme.danger_muted)
    };
    let message = message.into();
    let copy_message = message.clone();
    let tile = matches!(icon, NoticeChipIcon::Tile);

    let wash = if tile { 0.1 } else { 0.05 };
    let frame = |inset: f32| {
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .rounded(px(inset))
            .when(!tile, |chip| {
                chip.border_1().border_color(accent.opacity(0.16))
            })
            .bg(accent.opacity(wash))
            .px(px(inset))
            .py(px(8.0))
    };
    let chip = if tile {
        frame(10.0).text_size(px(12.0))
    } else {
        frame(12.0)
            .text_size(crate::typography::ui_rems(12.0))
            .line_height(px(16.0))
            .text_color(muted.opacity(0.9))
    };
    let header_icon: AnyElement = if tile {
        div()
            .flex_none()
            .size(px(20.0))
            .rounded(px(6.0))
            .bg(accent.opacity(0.12))
            .flex()
            .items_center()
            .justify_center()
            .child(
                crate::icons::icon(crate::icons::DANGER_TRIANGLE)
                    .size(px(12.0))
                    .text_color(muted.opacity(0.8)),
            )
            .into_any_element()
    } else {
        crate::icons::icon(crate::icons::DANGER_TRIANGLE)
            .size(px(14.0))
            .text_color(muted.opacity(0.9))
            .into_any_element()
    };

    let copy = div()
        .id("notice-copy")
        .flex_none()
        .size(px(20.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(accent.opacity(0.12)))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_message.to_string()));
        })
        .tooltip(crate::settings::widgets::text_tooltip("Copy message"))
        .child(
            crate::icons::icon(crate::icons::COPY)
                .size(px(12.0))
                .text_color(muted.opacity(0.8)),
        );
    let header = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(header_icon)
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .when(tile, |label| label.text_color(muted.opacity(0.8)))
                .child(label),
        )
        .child(div().flex_1());
    let message = div()
        .min_w_0()
        .w_full()
        .when(tile, |message| message.text_color(muted))
        .child(message);

    chip.child(header.child(copy))
        .child(message)
        .when_some(action, |chip, action| {
            chip.child(div().pt(px(2.0)).flex().child(action))
        })
}
