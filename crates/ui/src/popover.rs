mod contained;
mod hover_intent;
pub(crate) use contained::{MenuAlign, contained_menu};
pub use hover_intent::{HoverAction, HoverIntent};

use gpui::{
    Anchor, AnyElement, Context, Div, ElementId, IntoElement, MouseButton, MouseDownEvent,
    MouseUpEvent, Pixels, Point, ScrollHandle, SharedString, Stateful, Window, div, prelude::*, px,
};
use std::time::{Duration, Instant};

use crate::motion::{self, SPACE_PULSE};
use crate::theme::{Theme, hairline, ink};

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Loadable<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Error(String),
}

impl<T> Loadable<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Loadable::Ready(value) => Some(value),
            _ => None,
        }
    }

    pub fn is_loading(&self) -> bool {
        matches!(self, Loadable::Loading)
    }

    pub fn error(&self) -> Option<&str> {
        match self {
            Loadable::Error(message) => Some(message),
            _ => None,
        }
    }
}

pub struct Popup<T> {
    inner: Option<(T, Option<std::time::Instant>)>,

    pressed_while_open: bool,
}

impl<T> Default for Popup<T> {
    fn default() -> Self {
        Self {
            inner: None,
            pressed_while_open: false,
        }
    }
}

impl<T> Popup<T> {
    pub fn open(&mut self, value: T) {
        self.inner = Some((value, None));
    }

    pub fn is_open(&self) -> bool {
        matches!(self.inner, Some((_, None)))
    }

    pub fn is_closing(&self) -> bool {
        matches!(self.inner, Some((_, Some(_))))
    }

    pub fn closing_since(&self) -> Option<std::time::Instant> {
        match &self.inner {
            Some((_, Some(since))) => Some(*since),
            _ => None,
        }
    }

    pub fn get(&self) -> Option<&T> {
        self.inner.as_ref().map(|(value, _)| value)
    }

    pub fn as_open(&self) -> Option<&T> {
        match &self.inner {
            Some((value, None)) => Some(value),
            _ => None,
        }
    }

    pub fn open_mut(&mut self) -> Option<&mut T> {
        match &mut self.inner {
            Some((value, None)) => Some(value),
            _ => None,
        }
    }

    pub fn begin_close(&mut self) -> bool {
        match &mut self.inner {
            Some((_, closing @ None)) => {
                *closing = Some(std::time::Instant::now());
                true
            }
            _ => false,
        }
    }

    pub fn note_trigger_press(&mut self) {
        self.note_trigger_press_matching(|_| true);
    }

    pub fn note_trigger_press_matching(&mut self, owns: impl FnOnce(&T) -> bool) {
        self.pressed_while_open = self.inner.as_ref().is_some_and(|(value, _)| owns(value));
    }

    pub fn take_press_was_open(&mut self) -> bool {
        std::mem::take(&mut self.pressed_while_open)
    }

    pub fn finish_close(&mut self) {
        if let Some((_, Some(since))) = &self.inner
            && since.elapsed() >= motion::MENU_OUT.total().mul_f32(motion::speed_scale())
        {
            self.inner = None;
        }
    }
}

pub fn reap_popup<V: 'static, T: 'static>(
    cx: &mut gpui::Context<V>,
    popup: impl Fn(&mut V) -> &mut Popup<T> + 'static,
) {
    cx.spawn(async move |view, cx| {
        cx.background_executor()
            .timer(
                motion::MENU_OUT
                    .total()
                    .mul_f32(motion::speed_scale())
                    .saturating_add(std::time::Duration::from_millis(20)),
            )
            .await;
        view.update(cx, |view, cx| {
            popup(view).finish_close();
            cx.notify();
        })
        .ok();
    })
    .detach();
}

pub fn menu_step(active: Option<usize>, count: usize, delta: isize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let count_i = count as isize;
    let next = match active {
        None => {
            if delta >= 0 {
                0
            } else {
                count_i - 1
            }
        }
        Some(at) => (at as isize + delta).rem_euclid(count_i),
    };
    Some(next as usize)
}

pub fn match_rank(query: &str, label: &str) -> Option<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Some(1);
    }
    let label = label.to_lowercase();
    if label.starts_with(&query) {
        Some(0)
    } else if label.contains(&query) {
        Some(1)
    } else {
        None
    }
}

pub fn filter_indices<S: AsRef<str>>(query: &str, labels: &[S]) -> Vec<usize> {
    let mut ranked: Vec<(usize, usize)> = labels
        .iter()
        .enumerate()
        .filter_map(|(ix, label)| match_rank(query, label.as_ref()).map(|rank| (rank, ix)))
        .collect();
    ranked.sort_by_key(|&(rank, ix)| (rank, ix));
    ranked.into_iter().map(|(_, ix)| ix).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuKey {
    Up,
    Down,

    Enter,

    ModEnter,
    Escape,
    Backspace,
    Other,
}

pub fn classify_key(key: &str, cmd: bool, ctrl: bool) -> MenuKey {
    match key {
        "up" => MenuKey::Up,
        "down" => MenuKey::Down,

        "n" if ctrl => MenuKey::Down,
        "p" if ctrl => MenuKey::Up,
        "enter" if cmd || ctrl => MenuKey::ModEnter,
        "enter" => MenuKey::Enter,
        "escape" => MenuKey::Escape,
        "backspace" => MenuKey::Backspace,
        _ => MenuKey::Other,
    }
}

pub const CARD_RADIUS: f32 = 12.0;

pub const MENU_GAP: f32 = 2.0;

pub const CARD_INSET: f32 = 4.0;

pub const MENU_ITEM_RADIUS: f32 = CARD_RADIUS - 1.0 - CARD_INSET;
pub const PALETTE_ITEM_RADIUS: f32 = 14.0 - CARD_INSET;

pub fn surface_bg(theme: &Theme) -> gpui::Hsla {
    if theme.is_frost() {
        if matches!(theme.appearance, crate::theme::Appearance::Dark) {
            theme.composer_sidebar_tint()
        } else {
            theme.glass_overlay()
        }
    } else {
        theme.input_glass_bg()
    }
}

pub fn popover_card(theme: &Theme) -> gpui::Div {
    div()
        .border_1()
        .border_color(theme.border)
        .rounded(px(CARD_RADIUS))
        .when(!theme.is_frost(), |el| el.shadow_lg())
        .bg(surface_bg(theme))
        .p(px(CARD_INSET))
        .gap(px(MENU_GAP))
        .overflow_hidden()
        .text_size(crate::typography::ui_rems(13.0))
        .text_color(theme.text)
}

pub fn popover_card_flush(theme: &Theme) -> gpui::Div {
    popover_card(theme).p(px(0.0))
}

pub fn menu_scroll_host(id: &'static str) -> Stateful<Div> {
    div().id(id).relative().mx(px(-CARD_INSET))
}

pub fn menu_scroll_list(id: &'static str, scroll: &ScrollHandle) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(CARD_INSET))
        .overflow_y_scroll()
        .track_scroll(scroll)
}

pub fn completion_card(theme: &Theme) -> Div {
    popover_card(theme).w_full().max_h(px(320.0))
}

pub fn completion_list(
    id: &'static str,
    scroll: &ScrollHandle,
    rows: impl IntoIterator<Item = AnyElement>,
) -> crate::edge_fade::EdgeFaded {
    faded_menu_list(
        scroll,
        menu_scroll_list(id, scroll)
            .max_h(px(310.0))
            .flex()
            .flex_col()
            .gap(px(MENU_GAP))
            .children(rows),
    )
}

pub fn faded_menu_list(
    scroll: &ScrollHandle,
    list: impl IntoElement,
) -> crate::edge_fade::EdgeFaded {
    crate::edge_fade::edge_faded(12.0, true, true, list).fade_overflow_y(scroll)
}

pub fn completion_row_content(
    theme: &Theme,
    icon: AnyElement,
    label: SharedString,
    detail: SharedString,
) -> Div {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(div().size(px(16.0)).flex_none().child(icon))
        .child(
            div()
                .flex_none()
                .when(detail.is_empty(), |label| label.flex_1().min_w_0())
                .when(!detail.is_empty(), |label| {
                    label.max_w(gpui::relative(0.55))
                })
                .overflow_hidden()
                .truncate()
                .text_size(crate::typography::ui_rems(13.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text)
                .child(label),
        )
        .when(!detail.is_empty(), |row| {
            row.child(
                div()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .truncate()
                    .text_size(crate::typography::ui_rems(12.5))
                    .text_color(theme.text_muted)
                    .child(detail),
            )
        })
}

fn pinned_layer(layer: AnyElement) -> AnyElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_0()
        .child(layer)
        .into_any_element()
}

fn exit_progress(since: std::time::Instant) -> f32 {
    let total = motion::MENU_OUT
        .total()
        .mul_f32(motion::speed_scale())
        .as_secs_f32();
    let raw = if total <= 0.0 {
        1.0
    } else {
        (since.elapsed().as_secs_f32() / total).clamp(0.0, 1.0)
    };
    motion::MENU_OUT.progress(raw)
}

fn frosted_menu(exit: Option<f32>, content: AnyElement) -> AnyElement {
    let blur = crate::frost::MENU_BLUR * (1.0 - exit.unwrap_or(0.0));

    let guard = gpui::canvas(
        |_, _, _| (),
        |bounds, _, window, _| {
            window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, _, cx| {
                if phase == gpui::DispatchPhase::Bubble && !bounds.contains(&event.position) {
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .inset_0();
    crate::frost::frosted(
        CARD_RADIUS,
        blur,
        div()
            .relative()
            .child(guard)
            .child(content)
            .into_any_element(),
    )
    .into_any_element()
}

fn menu_motion(id: SharedString, exit: Option<f32>, inner: gpui::Div) -> AnyElement {
    menu_motion_from(id, exit, inner, -2.0)
}

fn menu_motion_from(
    id: SharedString,
    exit: Option<f32>,
    inner: gpui::Div,
    from: f32,
) -> AnyElement {
    if let Some(t) = exit {
        let inner = inner.relative().child(div().absolute().inset_0().occlude());
        motion::menu_out_toward(SharedString::from(format!("{id}-out")), from, t, inner)
            .into_any_element()
    } else {
        motion::menu_in_from(id, from, inner).into_any_element()
    }
}

const MENU_TRAVEL: f32 = 4.0;

pub fn anchored_menu(
    id: impl Into<SharedString>,
    content: AnyElement,
    closing: Option<std::time::Instant>,
) -> AnyElement {
    let exit = closing.map(exit_progress);
    let content = frosted_menu(exit, content);
    pinned_layer(
        gpui::deferred(
            gpui::anchored()
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(8.0))
                .child(menu_motion(
                    id.into(),
                    exit,
                    div().occlude().pt(px(6.0)).child(content),
                )),
        )
        .priority(1)
        .into_any_element(),
    )
}

pub fn anchored_menu_below(
    id: impl Into<SharedString>,
    content: AnyElement,
    closing: Option<std::time::Instant>,
) -> AnyElement {
    anchored_menu_below_gap(id, content, closing, 6.0)
}

pub fn anchored_menu_below_end(
    id: impl Into<SharedString>,
    content: AnyElement,
    closing: Option<std::time::Instant>,
) -> AnyElement {
    let exit = closing.map(exit_progress);
    let content = frosted_menu(exit, content);
    div()
        .absolute()
        .bottom_0()
        .right_0()
        .size_0()
        .child(
            gpui::deferred(
                gpui::anchored()
                    .anchor(Anchor::TopRight)
                    .snap_to_window_with_margin(px(8.0))
                    .child(menu_motion_from(
                        id.into(),
                        exit,
                        div().occlude().pt(px(6.0)).child(content),
                        -MENU_TRAVEL,
                    )),
            )
            .priority(1)
            .into_any_element(),
        )
        .into_any_element()
}

pub fn anchored_menu_right(
    id: impl Into<SharedString>,
    content: AnyElement,
    closing: Option<std::time::Instant>,
) -> AnyElement {
    let exit = closing.map(exit_progress);
    let content = frosted_menu(exit, content);
    div()
        .absolute()
        .top_0()
        .right(px(-6.0))
        .size_0()
        .child(
            gpui::deferred(
                gpui::anchored()
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(px(8.0))
                    .child(menu_motion(id.into(), exit, div().occlude().child(content))),
            )
            .priority(1)
            .into_any_element(),
        )
        .into_any_element()
}

pub fn nested_menu(id: impl Into<SharedString>, content: AnyElement, left: bool) -> AnyElement {
    let content =
        crate::frost::frosted(CARD_RADIUS, crate::frost::MENU_BLUR, content).into_any_element();
    div()
        .absolute()
        .top_0()
        .size_0()
        .when(left, |el| el.left(px(-(CARD_INSET + 6.0))))
        .when(!left, |el| el.right(px(-(CARD_INSET + 6.0))))
        .child(
            gpui::deferred(
                gpui::anchored()
                    .anchor(if left {
                        Anchor::TopRight
                    } else {
                        Anchor::TopLeft
                    })
                    .snap_to_window_with_margin(px(8.0))
                    .child(menu_motion(id.into(), None, div().occlude().child(content))),
            )
            .priority(2),
        )
        .into_any_element()
}

pub fn anchored_menu_below_gap(
    id: impl Into<SharedString>,
    content: AnyElement,
    closing: Option<std::time::Instant>,
    gap: f32,
) -> AnyElement {
    anchored_menu_below_layer(id, content, closing, gap, 1)
}

pub fn anchored_menu_below_layer(
    id: impl Into<SharedString>,
    content: AnyElement,
    closing: Option<std::time::Instant>,
    gap: f32,
    priority: usize,
) -> AnyElement {
    let exit = closing.map(exit_progress);
    let content = frosted_menu(exit, content);
    div()
        .absolute()
        .bottom_0()
        .left_0()
        .size_0()
        .child(
            gpui::deferred(
                gpui::anchored()
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(px(8.0))
                    .child(menu_motion_from(
                        id.into(),
                        exit,
                        div().occlude().pt(px(gap)).child(content),
                        -MENU_TRAVEL,
                    )),
            )
            .priority(priority)
            .into_any_element(),
        )
        .into_any_element()
}

pub fn anchored_menu_above(
    id: impl Into<SharedString>,
    content: AnyElement,
    closing: Option<std::time::Instant>,
) -> AnyElement {
    let exit = closing.map(exit_progress);
    let content = frosted_menu(exit, content);
    pinned_layer(
        gpui::deferred(
            gpui::anchored()
                .anchor(Anchor::BottomLeft)
                .snap_to_window_with_margin(px(8.0))
                .child(menu_motion_from(
                    id.into(),
                    exit,
                    div().occlude().pb(px(6.0)).child(content),
                    MENU_TRAVEL,
                )),
        )
        .priority(1)
        .into_any_element(),
    )
}

pub fn anchored_menu_above_at(
    id: impl Into<SharedString>,
    position: Point<Pixels>,
    content: AnyElement,
    closing: Option<std::time::Instant>,
) -> AnyElement {
    div()
        .absolute()
        .left(position.x)
        .top(position.y)
        .size_0()
        .child(anchored_menu_above(id, content, closing))
        .into_any_element()
}

pub fn full_width_menu_above(
    id: impl Into<SharedString>,
    content: AnyElement,
    closing: Option<std::time::Instant>,
) -> AnyElement {
    let exit = closing.map(exit_progress);
    let content = frosted_menu(exit, content);
    div()
        .absolute()
        .bottom_full()
        .left_0()
        .right_0()
        .child(
            gpui::deferred(menu_motion(
                id.into(),
                exit,
                div().occlude().pb(px(6.0)).child(content),
            ))
            .priority(1),
        )
        .into_any_element()
}

pub fn anchored_menu_above_end(
    id: impl Into<SharedString>,
    content: AnyElement,
    closing: Option<std::time::Instant>,
) -> AnyElement {
    let exit = closing.map(exit_progress);
    let content = frosted_menu(exit, content);
    div()
        .absolute()
        .top_0()
        .right_0()
        .size_0()
        .child(
            gpui::deferred(
                gpui::anchored()
                    .anchor(Anchor::BottomRight)
                    .snap_to_window_with_margin(px(8.0))
                    .child(menu_motion_from(
                        id.into(),
                        exit,
                        div().occlude().pb(px(6.0)).child(content),
                        MENU_TRAVEL,
                    )),
            )
            .priority(1)
            .into_any_element(),
        )
        .into_any_element()
}

pub fn menu_at(
    id: impl Into<SharedString>,
    position: Point<Pixels>,
    content: AnyElement,
    closing: Option<std::time::Instant>,
) -> AnyElement {
    let exit = closing.map(exit_progress);
    let content = frosted_menu(exit, content);
    gpui::deferred(
        gpui::anchored()
            .position(position)
            .anchor(Anchor::TopLeft)
            .snap_to_window_with_margin(px(8.0))
            .child(menu_motion(id.into(), exit, div().occlude().child(content))),
    )
    .priority(1)
    .into_any_element()
}

pub(crate) fn scrim_alpha(alpha_dark: f32) -> gpui::Hsla {
    crate::theme::scrim(alpha_dark)
}

pub fn modal(
    id: impl Into<ElementId>,
    viewport: gpui::Size<Pixels>,
    card: AnyElement,
) -> AnyElement {
    modal_with(id, viewport, card, 16.0, 0.35)
}

pub fn modal_glass(
    id: impl Into<ElementId>,
    viewport: gpui::Size<Pixels>,
    card: AnyElement,
    corner_radius: f32,
) -> AnyElement {
    modal_with(id, viewport, card, corner_radius, 0.35)
}

fn modal_with(
    id: impl Into<ElementId>,
    viewport: gpui::Size<Pixels>,
    card: AnyElement,
    corner_radius: f32,
    scrim: f32,
) -> AnyElement {
    let card =
        crate::frost::frosted(corner_radius, crate::frost::MENU_BLUR, card).into_any_element();
    gpui::deferred(
        gpui::anchored()
            .position(gpui::point(px(0.0), px(0.0)))
            .child(
                div()
                    .occlude()
                    .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                    .w(viewport.width)
                    .h(viewport.height)
                    .bg(scrim_alpha(scrim))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(motion::dialog_in(id, div().child(card))),
            ),
    )
    .priority(2)
    .into_any_element()
}

pub fn menu_row(theme: &Theme, active: bool, fade_key: impl Into<SharedString>) -> gpui::Div {
    let row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .px(px(8.0))
        .py(px(6.0))
        .rounded(px(MENU_ITEM_RADIUS))
        .text_size(crate::typography::ui_rems(13.0))
        .cursor_pointer();
    if active {
        row.bg(crate::theme::card_selected_bg())
            .text_color(theme.text)
    } else {
        let fade_key = fade_key.into();
        let mut row = row
            .text_color(motion::hover_blend(
                &fade_key,
                theme.text.opacity(0.9),
                theme.text,
            ))
            .bg(motion::hover_blend(
                &fade_key,
                crate::theme::wash(0.0),
                crate::theme::card_selected_bg(),
            ));

        row.interactivity()
            .on_hover(motion::hover_listener(fade_key));
        row
    }
}

pub fn menu_row_nav(
    theme: &Theme,
    selected: bool,
    highlighted: bool,
    fade_key: impl Into<SharedString>,
) -> gpui::Div {
    let row = menu_row(theme, selected, fade_key);
    if !selected && highlighted {
        row.bg(crate::theme::card_selected_bg())
            .text_color(theme.text)
    } else {
        row
    }
}

pub fn menu_heading(theme: &Theme, label: &str) -> gpui::Div {
    let theme = &theme.for_popup();
    div()
        .px(px(8.0))
        .pb(px(4.0))
        .pt(px(6.0))
        .text_size(crate::typography::ui_rems(10.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme.text_muted)
        .child(SharedString::from(tracked_upper(label)))
}

pub fn tracked_upper(label: &str) -> String {
    let upper = label.to_uppercase();
    let mut out = String::with_capacity(upper.len() * 2);
    let mut first = true;
    for ch in upper.chars() {
        if !first {
            out.push('\u{200A}');
        }
        out.push(ch);
        first = false;
    }
    out
}

pub fn menu_separator() -> gpui::Div {
    div()
        .h(px(1.0))
        .mx(px(-CARD_INSET))
        .my(px(MENU_GAP))
        .bg(hairline(0.07))
}

pub fn band() -> gpui::Hsla {
    crate::theme::band()
}

pub fn palette_card(theme: &Theme, width: Pixels, corner_radius: f32) -> gpui::Div {
    div()
        .w(width)
        .rounded(px(corner_radius))
        .border_1()
        .border_color(hairline(0.10))
        .bg(surface_bg(theme))
        .shadow_lg()
        .overflow_hidden()
        .flex()
        .flex_col()
        .text_color(theme.text)
}

pub fn palette_search_icon(theme: &Theme) -> gpui::Div {
    div()
        .size(px(16.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(
            crate::icons::icon(crate::icons::PALETTE_SEARCH)
                .size(px(16.0))
                .text_color(theme.text_muted),
        )
}

pub fn key_cap(_theme: &Theme) -> gpui::Div {
    div()
        .h(px(22.0))
        .px(px(5.0))
        .rounded(px(5.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(4.0))
        .bg(ink(0.05))
}

fn key_hint_label(theme: &Theme, label: &'static str) -> gpui::Div {
    let theme = &theme.for_popup();
    div()
        .text_size(crate::typography::ui_rems(10.5))
        .text_color(theme.text_muted)
        .child(SharedString::from(label))
}

pub fn key_hint(theme: &Theme, icon_path: &'static str, label: &'static str) -> gpui::Div {
    let theme = &theme.for_popup();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .child(
            key_cap(theme).child(
                crate::icons::icon(icon_path)
                    .size(px(12.5))
                    .text_color(theme.text_muted),
            ),
        )
        .child(key_hint_label(theme, label))
}

pub fn key_hint_text(theme: &Theme, cap: &'static str, label: &'static str) -> gpui::Div {
    let theme = &theme.for_popup();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .child(
            key_cap(theme)
                .text_size(px(11.0))
                .font_family(theme.font_mono.clone())
                .text_color(theme.text_muted)
                .child(SharedString::from(cap)),
        )
        .child(key_hint_label(theme, label))
}

pub fn key_hint_pair(
    theme: &Theme,
    first: &'static str,
    second: &'static str,
    label: &'static str,
) -> gpui::Div {
    let theme = &theme.for_popup();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .child(
            key_cap(theme)
                .child(
                    crate::icons::icon(first)
                        .size(px(12.5))
                        .text_color(theme.text_muted),
                )
                .child(div().w(px(1.0)).h(px(11.0)).bg(hairline(0.10)))
                .child(
                    crate::icons::icon(second)
                        .size(px(12.5))
                        .text_color(theme.text_muted),
                ),
        )
        .child(key_hint_label(theme, label))
}

pub const KEY_GLYPH_FONT: &str = ".SystemUIFont";

pub fn kbd_hint(theme: &Theme, label: &str) -> gpui::Div {
    let theme = &theme.for_popup();
    div()
        .flex_none()
        .whitespace_nowrap()
        .font_family(KEY_GLYPH_FONT)
        .text_size(crate::typography::ui_rems(11.0))
        .text_color(theme.text_muted.opacity(0.5))
        .child(SharedString::from(label.to_string()))
}

pub const SEARCH_ROW_HEIGHT: f32 = 40.0;

pub fn search_input_frame(theme: &Theme, input: AnyElement) -> gpui::Div {
    search_row(theme).child(div().flex_1().min_w_0().child(input))
}

pub fn search_row(theme: &Theme) -> gpui::Div {
    div()
        .flex_none()
        .h(px(SEARCH_ROW_HEIGHT))
        .mx(px(-CARD_INSET))
        .mt(px(-CARD_INSET))
        .mb(px(CARD_INSET))
        .px(px(10.0))
        .border_b_1()
        .border_color(hairline(0.08))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .text_size(crate::typography::ui_rems(13.0))
        .child(
            crate::icons::icon(crate::icons::MAGNIFER)
                .size(px(14.0))
                .flex_none()
                .text_color(theme.text_muted),
        )
}

pub const PICKER_ROW_HEIGHT: f32 = 32.0;

pub fn picker_row(
    theme: &Theme,
    selected: bool,
    highlighted: bool,
    fade_key: impl Into<SharedString>,
) -> gpui::Div {
    let row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .min_h(px(PICKER_ROW_HEIGHT))
        .px(px(8.0))
        .rounded(px(MENU_ITEM_RADIUS))
        .text_size(crate::typography::ui_rems(13.0))
        .text_color(theme.text)
        .cursor_pointer();
    if selected {
        return row
            .bg(crate::theme::card_selected_bg())
            .shadow(crate::theme::card_selected_shadows());
    }
    let fade_key = fade_key.into();
    let mut row = row.bg(motion::hover_blend(&fade_key, ink(0.0), ink(0.05)));
    row.interactivity()
        .on_hover(motion::hover_listener(fade_key));
    if highlighted { row.bg(ink(0.05)) } else { row }
}

pub fn picker_icon_slot(art: AnyElement) -> gpui::Div {
    div()
        .size(px(16.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(art)
}

pub fn picker_divider() -> gpui::Div {
    div()
        .flex_none()
        .h(px(1.0))
        .my(px(2.0))
        .mx(px(-CARD_INSET))
        .bg(hairline(0.08))
}

pub fn menu_section() -> gpui::Div {
    div()
        .mt(px(4.0))
        .pt(px(4.0))
        .border_t_1()
        .border_color(hairline(0.06))
        .flex()
        .flex_col()
        .gap(px(2.0))
}

pub fn dialog_card(theme: &Theme) -> gpui::Div {
    div()
        .w(px(360.0))
        .p(px(20.0))
        .rounded(px(16.0))
        .bg(surface_bg(theme))
        .border_1()
        .border_color(hairline(0.10))
        .when(!theme.is_frost(), |el| el.shadow_lg())
        .flex()
        .flex_col()
        .text_color(theme.text)
}

pub fn dialog_title(theme: &Theme, title: &str) -> gpui::Div {
    div()
        .text_size(crate::typography::ui_rems(15.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(theme.text)
        .child(SharedString::from(title.to_string()))
}

pub fn dialog_body(theme: &Theme, copy: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(crate::typography::ui_rems(13.0))
        .line_height(px(19.0))
        .text_color(theme.text_muted)
        .child(copy.into())
}

pub fn dialog_field(input: AnyElement) -> gpui::Div {
    div()
        .w_full()
        .px(px(12.0))
        .py(px(8.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(hairline(0.08))
        .bg(ink(0.04))
        .text_size(crate::typography::ui_rems(14.0))
        .child(input)
}

pub fn btn_ghost(theme: &Theme, label: &str, fade_key: impl Into<SharedString>) -> gpui::Div {
    let fade_key = fade_key.into();
    let mut btn = div()
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(8.0))
        .text_size(crate::typography::ui_rems(13.0))
        .text_color(motion::hover_blend(&fade_key, theme.text_muted, theme.text))
        .bg(motion::hover_blend(
            &fade_key,
            crate::theme::wash(0.0),
            ink(0.06),
        ))
        .cursor_pointer()
        .child(SharedString::from(label.to_string()));
    btn.interactivity()
        .on_hover(motion::hover_listener(fade_key));
    btn
}

pub fn btn_primary(theme: &Theme, label: &str) -> gpui::Div {
    div()
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(8.0))
        .bg(theme.text)
        .text_size(crate::typography::ui_rems(13.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(theme.on_solid)
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .child(SharedString::from(label.to_string()))
}

pub fn btn_danger(theme: &Theme, label: &str) -> gpui::Div {
    div()
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(8.0))
        .bg(theme.danger_strong)
        .text_size(crate::typography::ui_rems(13.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(gpui::white())
        .cursor_pointer()
        .hover(|s| s.opacity(0.9))
        .child(SharedString::from(label.to_string()))
}

pub fn skeleton_rows(
    _id: &'static str,
    _theme: &Theme,
    count: usize,
    view: gpui::EntityId,
    cx: &mut gpui::App,
) -> AnyElement {
    let wash = ink(0.04);
    let delta = motion::pulse_delta(&SPACE_PULSE, view, cx);
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .py(px(4.0))
        .children((0..count).map(move |i| {
            let phase = motion::staggered_phase(delta, i, 0.08);
            div()
                .h(px(28.0))
                .rounded(px(Theme::CONTROL_RADIUS))
                .bg(wash)
                .opacity(0.35 + 0.4 * motion::pulse_wave(phase))
        }))
        .into_any_element()
}

pub fn skeleton_bar(width: f32, view: gpui::EntityId, cx: &mut gpui::App) -> AnyElement {
    let delta = motion::pulse_delta(&SPACE_PULSE, view, cx);
    div()
        .w(px(width))
        .h(px(11.0))
        .rounded(px(5.5))
        .bg(ink(0.08))
        .opacity(0.35 + 0.4 * motion::pulse_wave(motion::staggered_phase(delta, 0, 0.0)))
        .into_any_element()
}

pub fn skeleton_menu_rows(
    _id: &'static str,
    _theme: &Theme,
    count: usize,
    view: gpui::EntityId,
    cx: &mut gpui::App,
) -> AnyElement {
    const WIDTHS: [f32; 4] = [0.42, 0.58, 0.48, 0.66];
    let wash = ink(0.05);
    let delta = motion::pulse_delta(&SPACE_PULSE, view, cx);
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .py(px(6.0))
        .px(px(4.0))
        .children((0..count).map(move |i| {
            let phase = motion::staggered_phase(delta, i, 0.08);
            div()
                .h(px(14.0))
                .w(gpui::relative(WIDTHS[i % WIDTHS.len()]))
                .rounded(px(7.0))
                .bg(wash)
                .opacity(0.35 + 0.4 * motion::pulse_wave(phase))
        }))
        .into_any_element()
}

pub fn error_row(theme: &Theme, message: &str) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .p(px(Theme::SPACE_SM))
        .text_size(crate::typography::ui_rems(12.0))
        .text_color(theme.danger)
        .child(gpui::SharedString::from(message.to_string()))
}

pub const MENU_SCROLLBAR_TRACK_INSET: f32 = 4.0;

pub const MENU_SCROLLBAR_HIT_WIDTH: f32 = 10.0;

pub const MENU_SCROLLBAR_THUMB_WIDTH: f32 = 3.0;

pub const MENU_SCROLLBAR_HOVER_THUMB_WIDTH: f32 = 5.0;

pub const MENU_SCROLLBAR_MIN_THUMB: f32 = 24.0;

pub const MENU_SCROLLBAR_LINGER_MS: u64 = 1400;

pub const MENU_SCROLLBAR_FADE_MS: u64 = 260;

const MENU_SCROLLBAR_FADE_FRAME_MS: u64 = 16;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MenuScrollbarMetrics {
    pub track_height: f32,
    pub thumb_top: f32,
    pub thumb_height: f32,
    pub max_scroll: f32,
}

impl MenuScrollbarMetrics {
    pub fn travel(self) -> f32 {
        (self.track_height - self.thumb_height).max(0.0)
    }

    pub fn from_viewport(
        viewport_height: f32,
        max_scroll: f32,
        current_scroll: f32,
    ) -> Option<Self> {
        let max_scroll = max_scroll.max(0.0);
        if viewport_height <= 0.0 || max_scroll <= 0.0 {
            return None;
        }
        let track_height = (viewport_height - MENU_SCROLLBAR_TRACK_INSET * 2.0).max(0.0);
        if track_height <= 0.0 {
            return None;
        }
        let content_height = viewport_height + max_scroll;
        let thumb_height = (track_height * viewport_height / content_height)
            .max(MENU_SCROLLBAR_MIN_THUMB)
            .min(track_height);
        let current_scroll = current_scroll.clamp(0.0, max_scroll);
        let travel = (track_height - thumb_height).max(0.0);
        Some(Self {
            track_height,
            thumb_top: travel * current_scroll / max_scroll,
            thumb_height,
            max_scroll,
        })
    }

    pub fn from_parts(viewport_height: f32, content_height: f32, offset_y: f32) -> Option<Self> {
        Self::from_viewport(viewport_height, content_height - viewport_height, offset_y)
    }
}

pub struct MenuScrollbarDrag;

pub struct MenuScrollbarDragGhost;

impl gpui::Render for MenuScrollbarDragGhost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl gpui::IntoElement {
        gpui::Empty
    }
}

#[derive(Default)]
pub struct MenuScrollbarState {
    list_hovered: bool,
    bar_hovered: bool,
    grab: Option<f32>,

    last_scroll_y: Option<f32>,

    last_scroll_at: Option<Instant>,

    hide_wake_at: Option<Instant>,
}

impl MenuScrollbarState {
    pub fn note_scroll(&mut self, scroll: &gpui::ScrollHandle) {
        self.note_scroll_offset(-f32::from(scroll.offset().y));
    }

    pub fn note_scroll_offset(&mut self, position: f32) {
        self.note_scroll_offset_at(position, Instant::now());
    }

    fn note_scroll_offset_at(&mut self, position: f32, at: Instant) {
        match self.last_scroll_y {
            None => self.last_scroll_y = Some(position),
            Some(previous) if previous != position => {
                self.last_scroll_y = Some(position);
                self.last_scroll_at = Some(at);
            }
            Some(_) => {}
        }
    }

    pub fn clear_scroll_baseline(&mut self) {
        self.last_scroll_y = None;
        self.last_scroll_at = None;
    }

    fn scroll_countdown(&self, now: Instant) -> bool {
        self.last_scroll_at.is_some_and(|at| {
            now.duration_since(at)
                < Duration::from_millis(MENU_SCROLLBAR_LINGER_MS + MENU_SCROLLBAR_FADE_MS)
        })
    }

    pub fn metrics(&self, scroll: &gpui::ScrollHandle) -> Option<MenuScrollbarMetrics> {
        let bounds = scroll.bounds();

        let max_scroll = f32::from(scroll.max_offset().y).max(0.0);
        let current_scroll = (-f32::from(scroll.offset().y)).clamp(0.0, max_scroll);
        MenuScrollbarMetrics::from_viewport(
            f32::from(bounds.size.height),
            max_scroll,
            current_scroll,
        )
    }

    pub fn visible(&self) -> bool {
        self.grab.is_some() || self.bar_hovered || self.scroll_countdown(Instant::now())
    }

    pub fn fade(&self) -> f32 {
        if self.grab.is_some() || self.bar_hovered {
            return 1.0;
        }
        let Some(at) = self.last_scroll_at else {
            return 0.0;
        };
        let elapsed = at.elapsed().as_millis() as f32;
        let linger = MENU_SCROLLBAR_LINGER_MS as f32;
        let fade = MENU_SCROLLBAR_FADE_MS as f32;
        (1.0 - (elapsed - linger) / fade).clamp(0.0, 1.0)
    }

    fn animating_at(&self, now: Instant) -> bool {
        self.grab.is_none() && !self.bar_hovered && self.scroll_countdown(now)
    }

    fn next_wake_at(&self, now: Instant) -> Option<Instant> {
        if !self.animating_at(now) {
            return None;
        }
        let linger = Duration::from_millis(MENU_SCROLLBAR_LINGER_MS);
        let total = Duration::from_millis(MENU_SCROLLBAR_LINGER_MS + MENU_SCROLLBAR_FADE_MS);
        let motion = self.last_scroll_at?;
        let elapsed = now.duration_since(motion);
        if elapsed < linger {
            Some(motion + linger)
        } else if elapsed < total {
            Some(now + Duration::from_millis(MENU_SCROLLBAR_FADE_FRAME_MS))
        } else {
            None
        }
    }

    pub fn arm_hide_timer(&mut self) -> Option<Duration> {
        self.arm_hide_timer_at(Instant::now())
    }

    fn arm_hide_timer_at(&mut self, now: Instant) -> Option<Duration> {
        let Some(wake) = self.next_wake_at(now) else {
            self.hide_wake_at = None;
            return None;
        };
        if self.hide_wake_at.is_some_and(|pending| pending > now) {
            return None;
        }
        self.hide_wake_at = Some(wake);
        Some(wake - now)
    }

    pub fn active(&self) -> bool {
        self.bar_hovered || self.grab.is_some()
    }

    pub fn set_list_hovered(&mut self, hovered: bool) -> bool {
        if self.list_hovered == hovered {
            return false;
        }
        self.list_hovered = hovered;
        if !hovered && self.grab.is_none() && self.bar_hovered {
            self.bar_hovered = false;
            self.last_scroll_at = Some(Instant::now());
        }
        true
    }

    pub fn set_bar_hovered(&mut self, hovered: bool) -> bool {
        let active = hovered || self.grab.is_some();
        if self.bar_hovered == active {
            return false;
        }
        self.bar_hovered = active;
        if !active {
            self.last_scroll_at = Some(Instant::now());
        }
        true
    }

    pub fn begin_press(&mut self, scroll: &ScrollHandle, pointer_y: Pixels) -> bool {
        let Some(metrics) = self.metrics(scroll) else {
            return false;
        };
        self.begin_press_in(&metrics, scroll.bounds().top(), pointer_y);
        self.drag_to(scroll, pointer_y);
        true
    }

    pub fn begin_press_in(
        &mut self,
        metrics: &MenuScrollbarMetrics,
        track_top: Pixels,
        pointer_y: Pixels,
    ) {
        let pointer_in_track = Self::pointer_in_track_at(track_top, pointer_y);
        let grab_offset = if (metrics.thumb_top..=metrics.thumb_top + metrics.thumb_height)
            .contains(&pointer_in_track)
        {
            pointer_in_track - metrics.thumb_top
        } else {
            metrics.thumb_height / 2.0
        };
        self.grab = Some(grab_offset);
    }

    pub fn drag_to(&self, scroll: &ScrollHandle, pointer_y: Pixels) -> bool {
        let Some(metrics) = self.metrics(scroll) else {
            return false;
        };
        let Some(fraction) = self.drag_target_in(&metrics, scroll.bounds().top(), pointer_y) else {
            return false;
        };
        let offset = scroll.offset();
        scroll.set_offset(Point::new(offset.x, px(-fraction * metrics.max_scroll)));
        true
    }

    pub fn drag_target_in(
        &self,
        metrics: &MenuScrollbarMetrics,
        track_top: Pixels,
        pointer_y: Pixels,
    ) -> Option<f32> {
        let grab_offset = self.grab?;
        let pointer_in_track = Self::pointer_in_track_at(track_top, pointer_y);
        let thumb_top = (pointer_in_track - grab_offset).clamp(0.0, metrics.travel());
        Some(if metrics.travel() <= 0.0 {
            0.0
        } else {
            thumb_top / metrics.travel()
        })
    }

    pub fn end_press(&mut self) -> bool {
        self.grab = None;

        self.last_scroll_at = Some(Instant::now());
        if !self.list_hovered && self.bar_hovered {
            self.bar_hovered = false;
            true
        } else {
            false
        }
    }

    fn pointer_in_track_at(track_top: Pixels, pointer_y: Pixels) -> f32 {
        f32::from(pointer_y - track_top) - MENU_SCROLLBAR_TRACK_INSET
    }

    pub fn render_rail(&self, theme: &Theme, metrics: MenuScrollbarMetrics) -> Option<Div> {
        if !self.visible() {
            return None;
        }
        let active = self.active();
        let thumb_width = if active {
            MENU_SCROLLBAR_HOVER_THUMB_WIDTH
        } else {
            MENU_SCROLLBAR_THUMB_WIDTH
        };
        Some(
            div()
                .absolute()
                .top(px(0.0))
                .bottom(px(0.0))
                .right(px(0.0))
                .w(px(MENU_SCROLLBAR_HIT_WIDTH))
                .opacity(self.fade())
                .child(
                    div()
                        .id("scrollbar-thumb")
                        .absolute()
                        .top(px(MENU_SCROLLBAR_TRACK_INSET + metrics.thumb_top))
                        .right(px(2.0))
                        .w(px(thumb_width))
                        .h(px(metrics.thumb_height))
                        .rounded(px(thumb_width / 2.0))
                        .bg(theme.text_faint.opacity(if active { 0.68 } else { 0.5 }))
                        .hover(|s| s.bg(theme.text_faint.opacity(0.85))),
                ),
        )
    }
}

pub fn schedule_scrollbar_hide<T: 'static>(bar: &mut MenuScrollbarState, cx: &mut Context<T>) {
    let Some(delay) = bar.arm_hide_timer() else {
        return;
    };
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(delay).await;
        this.update(cx, |_, cx| cx.notify()).ok();
    })
    .detach();
}

pub trait ScrollRailHost: 'static {
    fn rail_bar(&mut self) -> &mut MenuScrollbarState;

    fn rail_scroll(&self) -> Option<ScrollHandle> {
        None
    }

    fn rail_metrics(&mut self) -> Option<MenuScrollbarMetrics> {
        let scroll = self.rail_scroll()?;
        self.rail_bar().note_scroll(&scroll);
        self.rail_bar().metrics(&scroll)
    }

    fn rail_press(&mut self, pointer_y: Pixels) -> bool {
        self.rail_scroll()
            .is_some_and(|scroll| self.rail_bar().begin_press(&scroll, pointer_y))
    }

    fn rail_drag_to(&mut self, pointer_y: Pixels) -> bool {
        self.rail_scroll()
            .is_some_and(|scroll| self.rail_bar().drag_to(&scroll, pointer_y))
    }
}

pub fn rail<V: ScrollRailHost>(
    host: &mut V,
    id: &'static str,
    theme: &Theme,
    cx: &mut Context<V>,
) -> Option<AnyElement> {
    let metrics = host.rail_metrics()?;
    schedule_scrollbar_hide(host.rail_bar(), cx);
    let strip = host.rail_bar().render_rail(theme, metrics)?;
    Some(
        strip
            .id(id)
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if this.rail_bar().set_bar_hovered(*hovered) {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if this.rail_press(event.position.y) {
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .on_drag(MenuScrollbarDrag, |_, _, _, cx| {
                cx.stop_propagation();
                cx.new(|_| MenuScrollbarDragGhost)
            })
            .on_drag_move(cx.listener(
                |this, event: &gpui::DragMoveEvent<MenuScrollbarDrag>, _, cx| {
                    if this.rail_drag_to(event.event.position.y) {
                        cx.notify();
                    }
                },
            ))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.rail_bar().end_press();
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.rail_bar().end_press();
                    cx.notify();
                }),
            )
            .into_any_element(),
    )
}

pub struct RailAccess<V> {
    pub bar: fn(&mut V) -> &mut MenuScrollbarState,
    pub scroll: fn(&V) -> ScrollHandle,
}

impl<V> Clone for RailAccess<V> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<V> Copy for RailAccess<V> {}

pub fn rail_for<V: 'static>(
    host: &mut V,
    access: RailAccess<V>,
    id: &'static str,
    theme: &Theme,
    cx: &mut Context<V>,
) -> Option<AnyElement> {
    let scroll = (access.scroll)(host);
    let bar = (access.bar)(host);
    bar.note_scroll(&scroll);
    let metrics = bar.metrics(&scroll)?;
    schedule_scrollbar_hide(bar, cx);
    let strip = (access.bar)(host).render_rail(theme, metrics)?;
    Some(
        strip
            .id(id)
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if (access.bar)(this).set_bar_hovered(*hovered) {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let scroll = (access.scroll)(this);
                    if (access.bar)(this).begin_press(&scroll, event.position.y) {
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .on_drag(MenuScrollbarDrag, |_, _, _, cx| {
                cx.stop_propagation();
                cx.new(|_| MenuScrollbarDragGhost)
            })
            .on_drag_move(cx.listener(
                move |this, event: &gpui::DragMoveEvent<MenuScrollbarDrag>, _, cx| {
                    let scroll = (access.scroll)(this);
                    if (access.bar)(this).drag_to(&scroll, event.event.position.y) {
                        cx.notify();
                    }
                },
            ))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                    (access.bar)(this).end_press();
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                    (access.bar)(this).end_press();
                    cx.notify();
                }),
            )
            .into_any_element(),
    )
}

pub fn reset_menu_scroll(scroll: &ScrollHandle, bar: &mut MenuScrollbarState) {
    scroll.set_offset(Point::default());
    bar.clear_scroll_baseline();
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HorizontalScrollbarMetrics {
    pub track_width: f32,
    pub thumb_left: f32,
    pub thumb_width: f32,
    pub max_scroll: f32,
}

impl HorizontalScrollbarMetrics {
    pub fn travel(self) -> f32 {
        (self.track_width - self.thumb_width).max(0.0)
    }

    pub fn from_viewport(
        viewport_width: f32,
        max_scroll: f32,
        current_scroll: f32,
    ) -> Option<Self> {
        let max_scroll = max_scroll.max(0.0);
        if viewport_width <= 0.0 || max_scroll <= 0.0 {
            return None;
        }
        let track_width = (viewport_width - MENU_SCROLLBAR_TRACK_INSET * 2.0).max(0.0);
        if track_width <= 0.0 {
            return None;
        }
        let content_width = viewport_width + max_scroll;
        let thumb_width = (track_width * viewport_width / content_width)
            .max(MENU_SCROLLBAR_MIN_THUMB)
            .min(track_width);
        let current_scroll = current_scroll.clamp(0.0, max_scroll);
        let travel = (track_width - thumb_width).max(0.0);
        Some(Self {
            track_width,
            thumb_left: travel * current_scroll / max_scroll,
            thumb_width,
            max_scroll,
        })
    }
}

#[derive(Default)]
pub struct HorizontalScrollbarState {
    viewport_hovered: bool,
    bar_hovered: bool,
    grab: Option<f32>,
}

impl HorizontalScrollbarState {
    pub fn metrics(&self, scroll: &gpui::ScrollHandle) -> Option<HorizontalScrollbarMetrics> {
        let bounds = scroll.bounds();
        let max_scroll = f32::from(scroll.max_offset().x).max(0.0);
        let current_scroll = (-f32::from(scroll.offset().x)).clamp(0.0, max_scroll);
        HorizontalScrollbarMetrics::from_viewport(
            f32::from(bounds.size.width),
            max_scroll,
            current_scroll,
        )
    }

    pub fn visible(&self) -> bool {
        self.viewport_hovered || self.grab.is_some()
    }

    pub fn active(&self) -> bool {
        self.bar_hovered || self.grab.is_some()
    }

    pub fn set_viewport_hovered(&mut self, hovered: bool) -> bool {
        if self.viewport_hovered == hovered {
            return false;
        }
        self.viewport_hovered = hovered;
        if !hovered && self.grab.is_none() {
            self.bar_hovered = false;
        }
        true
    }

    pub fn set_bar_hovered(&mut self, hovered: bool) -> bool {
        let active = hovered || self.grab.is_some();
        if self.bar_hovered == active {
            return false;
        }
        self.bar_hovered = active;
        true
    }

    pub fn begin_press(&mut self, scroll: &gpui::ScrollHandle, pointer_x: Pixels) -> bool {
        let Some(metrics) = self.metrics(scroll) else {
            return false;
        };
        let pointer_in_track = self.pointer_in_track(scroll, pointer_x);
        let grab_offset = if (metrics.thumb_left..=metrics.thumb_left + metrics.thumb_width)
            .contains(&pointer_in_track)
        {
            pointer_in_track - metrics.thumb_left
        } else {
            metrics.thumb_width / 2.0
        };
        self.grab = Some(grab_offset);
        self.drag_to(scroll, pointer_x);
        true
    }

    pub fn drag_to(&self, scroll: &gpui::ScrollHandle, pointer_x: Pixels) -> bool {
        let Some(grab_offset) = self.grab else {
            return false;
        };
        let Some(metrics) = self.metrics(scroll) else {
            return false;
        };
        let thumb_left =
            (self.pointer_in_track(scroll, pointer_x) - grab_offset).clamp(0.0, metrics.travel());
        let scroll_to = if metrics.travel() <= 0.0 {
            0.0
        } else {
            thumb_left / metrics.travel() * metrics.max_scroll
        };
        let offset = scroll.offset();
        scroll.set_offset(gpui::Point::new(px(-scroll_to), offset.y));
        true
    }

    pub fn end_press(&mut self) -> bool {
        self.grab = None;
        if !self.viewport_hovered && self.bar_hovered {
            self.bar_hovered = false;
            return true;
        }
        false
    }

    fn pointer_in_track(&self, scroll: &gpui::ScrollHandle, pointer_x: Pixels) -> f32 {
        f32::from(pointer_x - scroll.bounds().left()) - MENU_SCROLLBAR_TRACK_INSET
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_press_note_distinguishes_dismiss_from_open() {
        let mut popup: Popup<u8> = Popup::default();

        popup.note_trigger_press();
        assert!(!popup.take_press_was_open());
        popup.open(1);

        popup.note_trigger_press();
        popup.begin_close();
        assert!(popup.take_press_was_open());

        popup.open(1);
        popup.begin_close();
        popup.note_trigger_press();
        assert!(popup.take_press_was_open());

        assert!(!popup.take_press_was_open());

        let mut popup: Popup<u8> = Popup::default();
        popup.open(1);
        popup.note_trigger_press_matching(|kind| *kind == 2);
        assert!(!popup.take_press_was_open());
        popup.note_trigger_press_matching(|kind| *kind == 1);
        assert!(popup.take_press_was_open());
    }

    #[test]
    fn menu_step_wraps_and_enters() {
        assert_eq!(menu_step(None, 0, 1), None);
        assert_eq!(menu_step(Some(3), 0, 1), None);

        assert_eq!(menu_step(None, 3, 1), Some(0));
        assert_eq!(menu_step(None, 3, -1), Some(2));

        assert_eq!(menu_step(Some(2), 3, 1), Some(0));
        assert_eq!(menu_step(Some(0), 3, -1), Some(2));
        assert_eq!(menu_step(Some(1), 3, 1), Some(2));
    }

    #[test]
    fn filter_ranks_prefix_before_substring() {
        let labels = ["main", "feature/main-sync", "master", "dev"];

        assert_eq!(filter_indices("ma", &labels), vec![0, 2, 1]);

        assert_eq!(filter_indices("MA", &labels), vec![0, 2, 1]);

        assert!(filter_indices("zzz", &labels).is_empty());

        assert_eq!(filter_indices("", &labels), vec![0, 1, 2, 3]);
        assert_eq!(filter_indices("   ", &labels), vec![0, 1, 2, 3]);
    }

    #[test]
    fn match_rank_kinds() {
        assert_eq!(match_rank("re", "release"), Some(0));
        assert_eq!(match_rank("lease", "release"), Some(1));
        assert_eq!(match_rank("x", "release"), None);
        assert_eq!(match_rank("", "anything"), Some(1));
    }

    #[test]
    fn key_classification() {
        assert_eq!(classify_key("up", false, false), MenuKey::Up);
        assert_eq!(classify_key("down", false, false), MenuKey::Down);
        assert_eq!(classify_key("enter", false, false), MenuKey::Enter);
        assert_eq!(classify_key("enter", true, false), MenuKey::ModEnter);
        assert_eq!(classify_key("enter", false, true), MenuKey::ModEnter);
        assert_eq!(classify_key("escape", false, false), MenuKey::Escape);
        assert_eq!(classify_key("backspace", false, false), MenuKey::Backspace);
        assert_eq!(classify_key("a", false, false), MenuKey::Other);

        assert_eq!(classify_key("n", false, true), MenuKey::Down);
        assert_eq!(classify_key("p", false, true), MenuKey::Up);
        assert_eq!(classify_key("n", false, false), MenuKey::Other);
        assert_eq!(classify_key("p", true, false), MenuKey::Other);
    }

    #[test]
    fn tracked_upper_spaces_letters() {
        assert_eq!(tracked_upper("ab"), "A\u{200A}B");
        assert_eq!(
            tracked_upper("Question"),
            "Q\u{200A}U\u{200A}E\u{200A}S\u{200A}T\u{200A}I\u{200A}O\u{200A}N"
        );
        assert_eq!(tracked_upper(""), "");
    }

    #[test]
    fn loadable_accessors() {
        let l: Loadable<u32> = Loadable::Ready(7);
        assert_eq!(l.ready(), Some(&7));
        assert!(!l.is_loading());
        let e: Loadable<u32> = Loadable::Error("boom".into());
        assert_eq!(e.error(), Some("boom"));
        assert!(Loadable::<u32>::Loading.is_loading());
        assert_eq!(Loadable::<u32>::default(), Loadable::Idle);
    }

    #[test]
    fn scrollbar_metrics_hidden_when_content_fits_or_viewport_tiny() {
        assert_eq!(MenuScrollbarMetrics::from_viewport(300.0, 0.0, 0.0), None);
        assert_eq!(MenuScrollbarMetrics::from_viewport(300.0, -5.0, 0.0), None);

        assert_eq!(MenuScrollbarMetrics::from_viewport(0.0, 300.0, 0.0), None);

        assert_eq!(MenuScrollbarMetrics::from_viewport(8.0, 300.0, 0.0), None);
    }

    #[test]
    fn scrollbar_metrics_scales_thumb_to_content_ratio() {
        let m = MenuScrollbarMetrics::from_viewport(300.0, 300.0, 150.0).unwrap();

        assert_eq!(m.track_height, 292.0);
        assert_eq!(m.thumb_height, 146.0);
        assert_eq!(m.travel(), 146.0);

        assert_eq!(m.thumb_top, 73.0);
        assert_eq!(m.max_scroll, 300.0);
    }

    #[test]
    fn scrollbar_metrics_clamps_min_thumb_and_position() {
        let m = MenuScrollbarMetrics::from_viewport(100.0, 9900.0, 4950.0).unwrap();

        assert_eq!(m.thumb_height, MENU_SCROLLBAR_MIN_THUMB);
        assert_eq!(m.travel(), 92.0 - MENU_SCROLLBAR_MIN_THUMB);
        assert_eq!(m.thumb_top, (92.0 - MENU_SCROLLBAR_MIN_THUMB) / 2.0);

        let m = MenuScrollbarMetrics::from_viewport(100.0, 9900.0, 99_999.0).unwrap();
        assert_eq!(m.thumb_top, 92.0 - MENU_SCROLLBAR_MIN_THUMB);

        let m = MenuScrollbarMetrics::from_viewport(100.0, 9900.0, -3.0).unwrap();
        assert_eq!(m.thumb_top, 0.0);
    }

    #[test]
    fn horizontal_scrollbar_metrics_match_the_vertical_treatment() {
        let m = HorizontalScrollbarMetrics::from_viewport(300.0, 300.0, 150.0).unwrap();
        assert_eq!(m.track_width, 292.0);
        assert_eq!(m.thumb_width, 146.0);
        assert_eq!(m.travel(), 146.0);
        assert_eq!(m.thumb_left, 73.0);
        assert_eq!(m.max_scroll, 300.0);
    }

    #[test]
    fn horizontal_scrollbar_hides_without_overflow_and_clamps_position() {
        assert_eq!(
            HorizontalScrollbarMetrics::from_viewport(300.0, 0.0, 0.0),
            None
        );
        let m = HorizontalScrollbarMetrics::from_viewport(100.0, 9900.0, 99_999.0).unwrap();
        assert_eq!(m.thumb_left, 92.0 - MENU_SCROLLBAR_MIN_THUMB);
        let m = HorizontalScrollbarMetrics::from_viewport(100.0, 9900.0, -3.0).unwrap();
        assert_eq!(m.thumb_left, 0.0);
    }

    #[test]
    fn scrollbar_press_and_drag_work_in_the_metrics_domain() {
        let mut bar = MenuScrollbarState::default();

        let metrics = MenuScrollbarMetrics::from_viewport(300.0, 300.0, 0.0).unwrap();
        let track_top = px(100.0);
        let pointer = |track_y: f32| px(100.0 + MENU_SCROLLBAR_TRACK_INSET + track_y);

        assert_eq!(bar.drag_target_in(&metrics, track_top, pointer(73.0)), None);

        bar.begin_press_in(&metrics, track_top, pointer(250.0));
        assert_eq!(
            bar.drag_target_in(&metrics, track_top, pointer(250.0)),
            Some(1.0)
        );

        assert_eq!(
            bar.drag_target_in(&metrics, track_top, pointer(-100.0)),
            Some(0.0)
        );

        let mut bar = MenuScrollbarState::default();
        bar.begin_press_in(&metrics, track_top, pointer(73.0));
        assert_eq!(
            bar.drag_target_in(&metrics, track_top, pointer(146.0)),
            Some(0.5)
        );
    }

    #[test]
    fn hide_wakes_step_from_linger_end_through_the_fade() {
        let mut bar = MenuScrollbarState::default();
        let t0 = Instant::now();

        assert_eq!(bar.arm_hide_timer_at(t0), None);

        bar.note_scroll_offset_at(0.0, t0);
        bar.note_scroll_offset_at(10.0, t0);

        let mid = t0 + Duration::from_millis(MENU_SCROLLBAR_LINGER_MS / 2);
        assert_eq!(
            bar.arm_hide_timer_at(mid),
            Some(Duration::from_millis(MENU_SCROLLBAR_LINGER_MS / 2))
        );

        bar.hide_wake_at = None;
        let fade_start = t0 + Duration::from_millis(MENU_SCROLLBAR_LINGER_MS);
        assert_eq!(
            bar.arm_hide_timer_at(fade_start),
            Some(Duration::from_millis(MENU_SCROLLBAR_FADE_FRAME_MS))
        );
        bar.hide_wake_at = None;
        let mid_fade =
            t0 + Duration::from_millis(MENU_SCROLLBAR_LINGER_MS + MENU_SCROLLBAR_FADE_MS / 2);
        assert_eq!(
            bar.arm_hide_timer_at(mid_fade),
            Some(Duration::from_millis(MENU_SCROLLBAR_FADE_FRAME_MS))
        );

        bar.hide_wake_at = None;
        let past =
            t0 + Duration::from_millis(MENU_SCROLLBAR_LINGER_MS + MENU_SCROLLBAR_FADE_MS + 1);
        assert_eq!(bar.arm_hide_timer_at(past), None);
    }

    #[test]
    fn hide_timer_keeps_one_wake_in_flight() {
        let mut bar = MenuScrollbarState::default();
        let t0 = Instant::now();
        bar.note_scroll_offset_at(0.0, t0);
        bar.note_scroll_offset_at(10.0, t0);
        assert_eq!(
            bar.arm_hide_timer_at(t0),
            Some(Duration::from_millis(MENU_SCROLLBAR_LINGER_MS))
        );

        assert_eq!(bar.arm_hide_timer_at(t0 + Duration::from_millis(10)), None);

        bar.hide_wake_at = None;
        bar.begin_press_in(
            &MenuScrollbarMetrics {
                track_height: 300.0,
                thumb_top: 0.0,
                thumb_height: 30.0,
                max_scroll: 1000.0,
            },
            px(0.0),
            px(10.0),
        );
        assert_eq!(bar.arm_hide_timer_at(t0 + Duration::from_millis(20)), None);
    }

    #[test]
    fn scrollbar_metrics_from_parts_matches_viewport_shape() {
        let from_parts = MenuScrollbarMetrics::from_parts(300.0, 600.0, 150.0);
        assert_eq!(
            from_parts,
            MenuScrollbarMetrics::from_viewport(300.0, 300.0, 150.0)
        );

        assert_eq!(MenuScrollbarMetrics::from_parts(300.0, 200.0, 0.0), None);
    }

    #[test]
    fn reset_menu_scroll_rewinds_without_marking_motion() {
        let scroll = ScrollHandle::new();
        let mut bar = MenuScrollbarState::default();
        bar.note_scroll(&scroll);
        reset_menu_scroll(&scroll, &mut bar);
        assert_eq!(scroll.offset(), Point::default());

        bar.note_scroll(&scroll);
        assert!(!bar.visible());
    }
}

pub(crate) fn search_highlight(
    text: SharedString,
    query: Option<&str>,
    theme: &Theme,
) -> AnyElement {
    let Some(query) = query.filter(|query| !query.trim().is_empty()) else {
        return text.into_any_element();
    };
    let ranges = search_match_ranges(&text, query);
    search_highlight_ranges(text, ranges, theme)
}

pub(crate) fn search_highlight_ranges(
    text: SharedString,
    ranges: Vec<std::ops::Range<usize>>,
    theme: &Theme,
) -> AnyElement {
    let badges = valid_highlight_ranges(&text, ranges);
    if badges.is_empty() {
        return text.into_any_element();
    }
    let styled = gpui::StyledText::new(text).with_highlights(badges.iter().cloned().map(|range| {
        (
            range,
            gpui::HighlightStyle {
                color: Some(theme.code_text),
                ..Default::default()
            },
        )
    }));
    let layout = styled.layout().clone();
    let wash = theme.code_wash;

    let underlay = gpui::canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            for range in &badges {
                for mut bounds in crate::markdown::render::range_rects(&layout, range, 1.0, 1.5) {
                    bounds.origin.y += px(0.5);
                    window.paint_quad(gpui::quad(
                        bounds,
                        px(3.0),
                        wash,
                        px(0.0),
                        gpui::transparent_black(),
                        gpui::BorderStyle::default(),
                    ));
                }
            }
        },
    )
    .absolute()
    .size_full();
    div()
        .relative()
        .child(underlay)
        .child(styled)
        .into_any_element()
}

fn valid_highlight_ranges(
    text: &str,
    ranges: Vec<std::ops::Range<usize>>,
) -> Vec<std::ops::Range<usize>> {
    ranges
        .into_iter()
        .filter(|range| {
            range.start < range.end
                && range.end <= text.len()
                && text.is_char_boundary(range.start)
                && text.is_char_boundary(range.end)
        })
        .collect()
}

fn search_match_ranges(text: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    let folded = text.to_lowercase();
    let mut original = Vec::with_capacity(folded.len());
    for (start, ch) in text.char_indices() {
        let range = start..start + ch.len_utf8();
        for lower in ch.to_lowercase() {
            original.extend(std::iter::repeat_n(range.clone(), lower.len_utf8()));
        }
    }
    let mut ranges = Vec::new();
    for word in query.to_lowercase().split_whitespace() {
        for (start, _) in folded.match_indices(word) {
            ranges.push(original[start].start..original[start + word.len() - 1].end);
        }
    }
    ranges.sort_by_key(|range| range.start);
    let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut()
            && range.start <= last.end
        {
            last.end = last.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    merged
}

#[cfg(test)]
mod search_highlight_tests {
    use super::{search_match_ranges, valid_highlight_ranges};

    #[test]
    fn explicit_ranges_skip_empty_out_of_bounds_and_split_characters() {
        let text = "café needle";
        assert_eq!(
            valid_highlight_ranges(text, vec![6..12, 4..4, 3..4, 6..40, 0..3]),
            vec![6..12, 0..3]
        );
    }

    #[test]
    fn inline_matches_keep_adjacent_word_boundaries() {
        let text = "fieldnotes/fix-authentication-redirects";
        let ranges = search_match_ranges(text, "authentication");
        assert_eq!(&text[..ranges[0].start], "fieldnotes/fix-");
        assert_eq!(&text[ranges[0].clone()], "authentication");
        assert_eq!(&text[ranges[0].end..], "-redirects");
    }

    #[test]
    fn highlights_repeated_case_insensitive_and_overlapping_words() {
        assert_eq!(
            search_match_ranges("New chat, new project", "NEW"),
            vec![0..3, 10..13]
        );
        assert_eq!(
            search_match_ranges("authentication", "auth authentication"),
            vec![0..14]
        );
        assert!(search_match_ranges("New chat", "  ").is_empty());
        assert!(search_match_ranges("New chat", "settings").is_empty());
    }

    #[test]
    fn preserves_original_unicode_boundaries_after_lowercase_expansion() {
        assert_eq!(
            search_match_ranges("İstanbul café", "i CAFÉ"),
            vec![0..2, 10..15]
        );
        assert_eq!(search_match_ranges("🚀 CAFÉ", "café"), vec![5..10]);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuGeometry {
    pub height: f32,
    pub below: bool,
}

pub fn menu_geometry(top: f32, bottom: f32, viewport_height: f32) -> MenuGeometry {
    let above = (top - 14.0).max(0.0);
    let below = (viewport_height - bottom - 14.0).max(0.0);
    let flip = above < 180.0 && below > above;
    MenuGeometry {
        height: (if flip { below } else { above }).min(640.0),
        below: flip,
    }
}

#[cfg(test)]
mod adaptive_menu_tests {
    use super::*;
    #[test]
    fn budget_tracks_trigger_and_flips_when_needed() {
        assert_eq!(
            menu_geometry(300.0, 320.0, 500.0),
            MenuGeometry {
                height: 286.0,
                below: false
            }
        );
        assert_eq!(
            menu_geometry(80.0, 100.0, 500.0),
            MenuGeometry {
                height: 386.0,
                below: true
            }
        );
        assert_eq!(menu_geometry(900.0, 920.0, 1000.0).height, 640.0);
    }
}
