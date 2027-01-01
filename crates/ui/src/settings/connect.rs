use std::collections::HashSet;
use std::time::Duration;

use gpui::{ClipboardItem, Context, Entity, Focusable, Subscription, Task, div, prelude::*, px};
use space_engine::connect::{ConnectStatus, DEVICE_NAME_MAX, DeviceKind};
use space_rpc::methods;

use crate::composer::{ComposerInput, ComposerInputEvent};
use crate::icons;
use crate::popover::Loadable;
use crate::settings::search::{SearchAnchor, SettingId, page_reveal};
use crate::settings::widgets::{self, ActionTone};
use crate::state::AppState;
use crate::theme::Theme;

pub struct ConnectPage {
    state: Entity<AppState>,

    display_name: String,
    name_sent: bool,

    sent_accent: Option<String>,
    status: Loadable<ConnectStatus>,
    error: Option<String>,
    task: Option<Task<()>>,
    _poll: Option<Task<()>>,
    _state: Subscription,
    scroll: widgets::PageScroll,

    editing: Option<String>,
    rename_input: Entity<ComposerInput>,
    _rename_sub: Subscription,

    _rename_blink: Subscription,

    seen_pending: HashSet<String>,
}

impl ConnectPage {
    pub fn new(state: Entity<AppState>, display_name: String, cx: &mut Context<Self>) -> Self {
        let state_sub = cx.observe(&state, |this: &mut Self, _, cx| {
            if matches!(this.status, Loadable::Idle) {
                this.call(
                    methods::GET_CONNECT_SETTINGS,
                    serde_json::json!({}),
                    true,
                    cx,
                );
            }
        });
        let rename_input = cx.new(|cx| {
            ComposerInput::new("", cx)
                .with_single_line()
                .with_text_metrics(13.0, 17.0)
                .with_accessibility_role(gpui::Role::TextInput)
        });
        let rename_sub = cx.subscribe(&rename_input, |this: &mut Self, _, event, cx| match event {
            ComposerInputEvent::Submitted => this.confirm_rename(cx),
            ComposerInputEvent::Edited => {
                let text = this.rename_input.read(cx).text().to_string();
                if text.chars().count() > DEVICE_NAME_MAX {
                    let capped: String = text.chars().take(DEVICE_NAME_MAX).collect();
                    this.rename_input
                        .update(cx, |input, cx| input.set_text(capped, cx));
                }
                cx.notify();
            }
            ComposerInputEvent::CursorMoved => cx.notify(),
            _ => {}
        });

        let rename_blink = cx.observe(&rename_input, |_, _, cx| cx.notify());

        let seeded = state.read(cx).connect.clone();
        let mut page = Self {
            state,
            display_name,
            name_sent: false,
            sent_accent: None,
            status: seeded.map_or(Loadable::Idle, Loadable::Ready),
            error: None,
            task: None,
            _poll: None,
            _state: state_sub,
            scroll: widgets::PageScroll::default(),
            editing: None,
            rename_input,
            _rename_sub: rename_sub,
            _rename_blink: rename_blink,
            seen_pending: HashSet::new(),
        };
        page.call(
            methods::GET_CONNECT_SETTINGS,
            serde_json::json!({}),
            true,
            cx,
        );

        page._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let alive = this
                    .update(cx, |page, cx| {
                        if page.task.is_none() {
                            page.call(
                                methods::GET_CONNECT_SETTINGS,
                                serde_json::json!({}),
                                true,
                                cx,
                            );
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
        page
    }

    fn call(
        &mut self,
        method: &'static str,
        params: serde_json::Value,
        quiet: bool,
        cx: &mut Context<Self>,
    ) {
        if self.task.is_some() {
            return;
        }
        let Some(engine) = self.state.read(cx).engine().cloned() else {
            return;
        };
        if matches!(self.status, Loadable::Idle) {
            self.status = Loadable::Loading;
        }
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = engine
                .client()
                .call(method, params)
                .await
                .map_err(|e| e.to_string())
                .and_then(|v| {
                    serde_json::from_value::<ConnectStatus>(v).map_err(|e| e.to_string())
                });
            this.update(cx, |page, cx| {
                page.task = None;
                match result {
                    Ok(status) => {
                        for request in &status.pending {
                            if page.seen_pending.insert(request.request_id.clone()) {
                                crate::sound::play(crate::sound::Sound::Request);
                            }
                        }
                        page.seen_pending
                            .retain(|id| status.pending.iter().any(|r| &r.request_id == id));

                        page.state
                            .update(cx, |state, _| state.apply_connect(status.clone()));
                        page.status = Loadable::Ready(status);
                        page.error = None;

                        if !page.name_sent {
                            page.name_sent = true;
                            let name = page.display_name.clone();
                            page.call(
                                methods::SET_CONNECT_DISPLAY_NAME,
                                serde_json::json!({ "name": name }),
                                true,
                                cx,
                            );
                        }

                        let accent = accent_hex(Theme::of(cx).accent);
                        if page.sent_accent.as_deref() != Some(accent.as_str()) {
                            page.sent_accent = Some(accent.clone());
                            page.call(
                                methods::SET_CONNECT_ACCENT,
                                serde_json::json!({ "accent": accent }),
                                true,
                                cx,
                            );
                        }
                    }
                    Err(error) if quiet => {
                        if !matches!(page.status, Loadable::Ready(_)) {
                            page.status = Loadable::Error(error);
                        }
                    }
                    Err(error) if matches!(page.status, Loadable::Ready(_)) => {
                        page.error = Some(error);
                    }
                    Err(error) => page.status = Loadable::Error(error),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn set_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.call(
            methods::SET_CONNECT_SETTINGS,
            serde_json::json!({ "enabled": enabled }),
            false,
            cx,
        );
    }

    fn copy(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        crate::toast::success(cx, "Address copied to the clipboard");
    }

    fn begin_rename(
        &mut self,
        session_id: String,
        current: String,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.rename_input.clone();
        input.update(cx, |input, cx| input.set_text(current, cx));
        window.focus(&input.focus_handle(cx), cx);
        self.editing = Some(session_id);
        cx.notify();
    }

    fn confirm_rename(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.editing.clone() else {
            return;
        };
        self.editing = None;
        let label = self.rename_input.read(cx).text().trim().to_string();
        if !label.is_empty() {
            self.call(
                methods::RENAME_CONNECT_DEVICE,
                serde_json::json!({ "sessionId": session_id, "label": label }),
                false,
                cx,
            );
        }
        cx.notify();
    }

    fn on_scroll_hovered(&mut self, hovered: &bool, _: &mut gpui::Window, cx: &mut Context<Self>) {
        if self.scroll.set_list_hovered(*hovered) {
            cx.notify();
        }
    }
}

pub(crate) fn accent_hex(color: gpui::Hsla) -> String {
    let rgba = gpui::Rgba::from(color);
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}",
        byte(rgba.r),
        byte(rgba.g),
        byte(rgba.b)
    )
}

fn fmt_paired(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%b %d, %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

fn fmt_last_seen(ms: i64) -> String {
    let delta = chrono::Utc::now().timestamp_millis() - ms;
    if delta < 60_000 {
        "just now".to_string()
    } else if delta < 3_600_000 {
        format!("{}m ago", delta / 60_000)
    } else if delta < 86_400_000 {
        format!("{}h ago", delta / 3_600_000)
    } else {
        format!("{}d ago", delta / 86_400_000)
    }
}

fn fmt_uptime(seconds: u64) -> String {
    let s = seconds % 60;
    let m = (seconds / 60) % 60;
    let h = (seconds / 3600) % 24;
    let d = seconds / 86_400;
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{s}s")
    }
}

fn fmt_rate(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    if bytes == 0 {
        return "—".to_string();
    }
    let b = bytes as f64;
    if b < KB {
        format!("{bytes} B/s")
    } else if b < KB * KB {
        format!("{:.1} KB/s", b / KB)
    } else {
        format!("{:.1} MB/s", b / (KB * KB))
    }
}

fn kind_icon(kind: DeviceKind) -> &'static str {
    match kind {
        DeviceKind::Phone => icons::SMARTPHONE,
        DeviceKind::Computer => icons::LAPTOP,
    }
}

const DEVICE_ACTION_GAP: f32 = 4.0;

const DEVICE_ICON_ACTION_WIDTH: f32 = 28.0;

fn action_width(
    window: &mut gpui::Window,
    theme: &Theme,
    weight: gpui::FontWeight,
    label: &str,
) -> f32 {
    const TEXT_SIZE: f32 = 12.5;
    const PAD_X: f32 = 10.0;
    if label.is_empty() {
        return 0.0;
    }
    let mut font = window.text_style().font();
    font.family = theme.font_sans.clone();
    font.weight = weight;
    let run = gpui::TextRun {
        len: label.len(),
        font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let font_size = crate::typography::ui_rems(TEXT_SIZE).to_pixels(window.rem_size());
    let line = window
        .text_system()
        .shape_line(label.to_string().into(), font_size, &[run], None);
    2.0 * PAD_X + f32::from(line.width)
}

fn qr_matrix(text: &str) -> Option<Vec<Vec<bool>>> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    Some(
        (0..width)
            .map(|y| {
                (0..width)
                    .map(|x| colors[y * width + x] == qrcode::Color::Dark)
                    .collect()
            })
            .collect(),
    )
}

fn qr_element(text: &str) -> Option<gpui::Div> {
    const MODULE: f32 = 5.0;
    let matrix = qr_matrix(text)?;
    let mut grid = div()
        .flex()
        .flex_col()
        .p(px(14.0))
        .rounded(px(12.0))
        .bg(gpui::white());
    for row in matrix {
        let mut line = div().flex().flex_row().h(px(MODULE));
        let mut x = 0;
        while x < row.len() {
            let dark = row[x];
            let mut run = 1;
            while x + run < row.len() && row[x + run] == dark {
                run += 1;
            }
            line = line.child(div().w(px(run as f32 * MODULE)).h(px(MODULE)).bg(if dark {
                gpui::black()
            } else {
                gpui::white()
            }));
            x += run;
        }
        grid = grid.child(line);
    }
    Some(grid)
}

impl Render for ConnectPage {
    fn render(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::toast::take_error(&mut self.error, cx);
        let theme = Theme::of(cx).for_settings_surface();
        let status = self.status.ready().cloned();
        let enabled = status.as_ref().is_some_and(|s| s.enabled);

        let running = status
            .as_ref()
            .is_some_and(|s| s.running && s.url.is_some());

        let icon_action =
            |id: &'static str, hover: &'static str, glyph: &'static str, glyph_size: f32| {
                widgets::icon_action(&theme, id, hover).child(
                    icons::icon(glyph)
                        .size(px(glyph_size))
                        .text_color(crate::motion::hover_blend(
                            hover,
                            theme.text_muted,
                            theme.text,
                        )),
                )
            };

        let access_card = widgets::section_card(&theme).child(
            widgets::card_row(&theme, true)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(160.0))
                        .child(widgets::row_title(&theme, "Web access"))
                        .child(widgets::meta_line(
                            &theme,
                            vec![
                                div()
                                    .child("Connect to Space from any browser on this network.")
                                    .into_any_element(),
                            ],
                        )),
                )
                .child(
                    div()
                        .id("connect-toggle")
                        .flex_none()
                        .w(px(widgets::SWITCH_WIDTH))
                        .h(px(40.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .tab_index(0)
                        .role(gpui::Role::Switch)
                        .aria_label("Web access")
                        .aria_toggled(if enabled {
                            gpui::Toggled::True
                        } else {
                            gpui::Toggled::False
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(move |page, _, _, cx| {
                            let next = !page.status.ready().is_some_and(|s| s.enabled);
                            page.set_enabled(next, cx);
                        }))
                        .child(widgets::toggle_switch(&theme, enabled, "connect")),
                )
                .search_anchor(SettingId::ConnectEnable),
        );

        let mut link_card = None;
        if let Some(status) = &status
            && enabled
        {
            let address = status
                .url
                .clone()
                .unwrap_or_else(|| match (&status.host, status.port) {
                    (Some(host), Some(port)) => format!("http://{host}:{port}"),
                    _ => "space.local".to_string(),
                });
            let shown_address = address
                .strip_prefix("http://")
                .unwrap_or(&address)
                .to_string();
            let copy_address = address.clone();
            let mut card = widgets::section_card(&theme);
            if running {
                let open_url = address.clone();

                let qr_section = div()
                    .relative()
                    .w_full()
                    .pt(px(20.0))
                    .pb(px(16.0))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(8.0))
                            .child(match qr_element(&address) {
                                Some(qr) => qr.into_any_element(),
                                None => div()
                                    .text_color(theme.text_muted)
                                    .child("Couldn't draw the QR code")
                                    .into_any_element(),
                            })
                            .child(
                                div()
                                    .id("connect-open-url")
                                    .role(gpui::Role::Button)
                                    .aria_label(format!("Open {shown_address}"))
                                    .tab_index(0)
                                    .cursor_pointer()
                                    .text_size(crate::typography::ui_rems(20.0))
                                    .line_height(crate::typography::ui_rems(26.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.accent)
                                    .hover(|style| style.underline())
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.open_url(&open_url);
                                    }))
                                    .child(shown_address.clone()),
                            )
                            .child(
                                div()
                                    .text_size(crate::typography::ui_rems(11.5))
                                    .line_height(crate::typography::ui_rems(15.0))
                                    .text_color(theme.text_muted)
                                    .child("Scan with another device, then allow it here."),
                            )
                            .search_anchor(SettingId::ConnectAddress),
                    )
                    .child(
                        widgets::card_corner_actions()
                            .child(
                                icon_action(
                                    "connect-refresh",
                                    "connect-refresh-hover",
                                    icons::REFRESH,
                                    15.0,
                                )
                                .aria_label("Refresh address")
                                .on_click(cx.listener(
                                    |page, _, _, cx| {
                                        page.call(
                                            methods::REGENERATE_CONNECT_CODE,
                                            serde_json::json!({}),
                                            false,
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                icon_action(
                                    "connect-copy-url",
                                    "connect-copy-url-hover",
                                    icons::COPY,
                                    14.0,
                                )
                                .aria_label("Copy address")
                                .on_click(cx.listener(
                                    move |page, _, _, cx| {
                                        page.copy(copy_address.clone(), cx);
                                    },
                                )),
                            ),
                    );
                card = card.child(qr_section);
            } else if let Some(error) = &status.last_error {
                card = card.child(
                    widgets::card_row(&theme, true)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(160.0))
                                .child(
                                    div()
                                        .text_size(crate::typography::ui_rems(12.5))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(theme.danger_strong)
                                        .child("space.local could not be advertised"),
                                )
                                .child(widgets::meta_line(
                                    &theme,
                                    vec![div().child(error.clone()).into_any_element()],
                                )),
                        )
                        .search_anchor(SettingId::ConnectAddress),
                );
            }

            let stats = status.stats.clone();
            let online = status.devices.iter().filter(|d| d.connections > 0).count();
            let cell = |ix: usize, value: String, label: &'static str| {
                div()
                    .id(("connect-stat", ix))
                    .flex_1()
                    .min_w(px(56.0))
                    .px(px(6.0))
                    .py(px(12.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(crate::typography::ui_rems(15.0))
                            .line_height(crate::typography::ui_rems(20.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .truncate()
                            .child(value),
                    )
                    .child(
                        div()
                            .text_size(crate::typography::ui_rems(11.5))
                            .line_height(crate::typography::ui_rems(15.0))
                            .text_color(theme.text_muted)
                            .truncate()
                            .child(label),
                    )
            };
            let separator = || {
                div()
                    .w(px(1.0))
                    .h(px(28.0))
                    .flex_none()
                    .self_center()
                    .bg(theme.border.opacity(0.6))
            };
            card = card.child(
                div()
                    .mx(px(16.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .border_t_1()
                    .border_color(theme.border.opacity(0.6))
                    .child(cell(
                        0,
                        status
                            .stats
                            .ping_ms
                            .map(|ms| format!("{ms} ms"))
                            .unwrap_or_else(|| "—".to_string()),
                        "Ping",
                    ))
                    .child(separator())
                    .child(cell(1, fmt_rate(stats.down_bytes_per_sec), "Download"))
                    .child(separator())
                    .child(cell(2, fmt_rate(stats.up_bytes_per_sec), "Upload"))
                    .child(separator())
                    .child(cell(
                        3,
                        if online > 0 {
                            online.to_string()
                        } else {
                            "—".to_string()
                        },
                        "Devices",
                    ))
                    .child(separator())
                    .child(cell(4, fmt_uptime(status.uptime_seconds), "Uptime")),
            );
            link_card = Some(card);
        }

        let mut pending_card = None;
        if let Some(status) = &status
            && !status.pending.is_empty()
        {
            let mut card = widgets::section_card(&theme);
            for (i, request) in status.pending.iter().enumerate() {
                let allow_id = request.request_id.clone();
                let deny_id = request.request_id.clone();
                card = card.child(
                    widgets::card_row(&theme, i == 0)
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(160.0))
                                .child(widgets::row_title(
                                    &theme,
                                    format!("{} wants to connect", request.label),
                                ))
                                .child(widgets::meta_line(
                                    &theme,
                                    vec![
                                        div().child(request.ip.clone()).into_any_element(),
                                        div()
                                            .child(format!(
                                                "asked {}",
                                                fmt_last_seen(request.requested_at_ms)
                                            ))
                                            .into_any_element(),
                                    ],
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.0))
                                .child(
                                    widgets::text_action(&theme, ActionTone::Quiet, "Deny")
                                        .id(("connect-deny", i))
                                        .tab_index(0)
                                        .role(gpui::Role::Button)
                                        .aria_label("Deny this device")
                                        .on_click(cx.listener(move |page, _, _, cx| {
                                            page.call(
                                                methods::DENY_CONNECT_REQUEST,
                                                serde_json::json!({ "requestId": deny_id }),
                                                false,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    widgets::text_action(&theme, ActionTone::Solid, "Allow")
                                        .id(("connect-allow", i))
                                        .tab_index(0)
                                        .role(gpui::Role::Button)
                                        .aria_label("Allow this device")
                                        .on_click(cx.listener(move |page, _, _, cx| {
                                            page.call(
                                                methods::APPROVE_CONNECT_REQUEST,
                                                serde_json::json!({ "requestId": allow_id }),
                                                false,
                                                cx,
                                            );
                                        })),
                                ),
                        ),
                );
            }
            pending_card = Some(card);
        }

        let mut column = widgets::page_column()
            .child(widgets::page_heading(
                &theme,
                "Connect",
                None,
                "Reach Space from a browser on this network.",
            ))
            .child(access_card);
        if let Some(link) = link_card {
            column = column.child(link);
        }

        if let Some(pending) = pending_card {
            column = column.child(pending);
        }

        if let Some(status) = &status
            && !status.devices.is_empty()
        {
            let mut devices = widgets::section_card(&theme).mt_0();
            for (i, device) in status.devices.iter().enumerate() {
                let online = device.connections > 0;
                let editing = self.editing.as_deref() == Some(device.session_id.as_str());

                let gap = DEVICE_ACTION_GAP;
                let view_width = DEVICE_ICON_ACTION_WIDTH
                    + gap
                    + if online {
                        action_width(window, &theme, gpui::FontWeight::NORMAL, "Disconnect") + gap
                    } else {
                        0.0
                    }
                    + action_width(window, &theme, gpui::FontWeight::NORMAL, "Remove");
                let edit_width = action_width(window, &theme, gpui::FontWeight::NORMAL, "Cancel")
                    + gap
                    + action_width(window, &theme, gpui::FontWeight::MEDIUM, "Save");
                let action_lane = view_width.max(edit_width);
                let title: gpui::AnyElement = if editing {
                    let text = self.rename_input.read(cx).text().to_string();

                    let caret_shown = self.rename_input.update(cx, |input, cx| {
                        input.caret_shown(window, cx) && !input.has_selection()
                    });
                    div()
                        .relative()
                        .w_full()
                        .h(px(17.0))
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .text_size(crate::typography::ui_rems(13.0))
                                .line_height(crate::typography::ui_rems(17.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child(div().min_w_0().truncate().child(text))
                                .child(
                                    div()
                                        .w(px(2.0))
                                        .h(px(17.0))
                                        .bg(theme.caret)
                                        .opacity(if caret_shown { 1.0 } else { 0.0 }),
                                ),
                        )
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .opacity(0.0)
                                .child(self.rename_input.clone()),
                        )
                        .into_any_element()
                } else {
                    widgets::row_title(&theme, device.label.clone())
                        .truncate()
                        .into_any_element()
                };
                let mut actions = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .flex_none()
                    .gap(px(DEVICE_ACTION_GAP))
                    .min_w(px(action_lane))
                    .debug_selector(move || format!("connect-device-actions-{i}"));
                if editing {
                    actions = actions
                        .child(
                            widgets::text_action(&theme, ActionTone::Quiet, "Cancel")
                                .id(("connect-rename-cancel", i))
                                .tab_index(0)
                                .role(gpui::Role::Button)
                                .aria_label("Cancel renaming")
                                .on_click(cx.listener(|page, _, _, cx| {
                                    page.editing = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            widgets::text_action(&theme, ActionTone::Solid, "Save")
                                .id(("connect-rename-save", i))
                                .tab_index(0)
                                .role(gpui::Role::Button)
                                .aria_label("Save device name")
                                .on_click(cx.listener(|page, _, _, cx| page.confirm_rename(cx))),
                        );
                } else {
                    let session_id = device.session_id.clone();
                    let current = device.label.clone();

                    let rename_hover = format!("connect-rename-hover-{i}");
                    actions = actions.child(
                        widgets::icon_action(&theme, ("connect-rename", i), &rename_hover)
                            .aria_label("Rename device")
                            .on_click(cx.listener(move |page, _, window, cx| {
                                page.begin_rename(session_id.clone(), current.clone(), window, cx);
                            }))
                            .child(icons::icon(icons::PEN).size(px(13.0)).text_color(
                                crate::motion::hover_blend(
                                    &rename_hover,
                                    theme.text_muted,
                                    theme.text,
                                ),
                            )),
                    );
                    if online {
                        let session_id = device.session_id.clone();
                        actions = actions.child(
                            widgets::text_action(&theme, ActionTone::Quiet, "Disconnect")
                                .id(("connect-disconnect", i))
                                .tab_index(0)
                                .role(gpui::Role::Button)
                                .aria_label(format!("Disconnect {}", device.label))
                                .on_click(cx.listener(move |page, _, _, cx| {
                                    page.call(
                                        methods::DISCONNECT_CONNECT_DEVICE,
                                        serde_json::json!({ "sessionId": session_id }),
                                        false,
                                        cx,
                                    );
                                })),
                        );
                    }
                    let remove_id = device.session_id.clone();
                    actions = actions.child(
                        widgets::text_action(&theme, ActionTone::Quiet, "Remove")
                            .id(("connect-remove", i))
                            .tab_index(0)
                            .role(gpui::Role::Button)
                            .aria_label(format!("Remove {}", device.label))
                            .on_click(cx.listener(move |page, _, _, cx| {
                                page.call(
                                    methods::REMOVE_CONNECT_DEVICE,
                                    serde_json::json!({ "sessionId": remove_id }),
                                    false,
                                    cx,
                                );
                            })),
                    );
                }
                let row = widgets::card_row(&theme, i == 0)
                    .debug_selector(move || format!("connect-device-row-{i}"))
                    .child(
                        div().flex_none().flex().items_center().child(
                            icons::icon(kind_icon(device.kind))
                                .size(px(16.0))
                                .text_color(if online {
                                    theme.accent
                                } else {
                                    theme.text_muted.opacity(0.55)
                                }),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(160.0))
                            .debug_selector(move || format!("connect-device-title-{i}"))
                            .child(title)
                            .child(widgets::meta_line(
                                &theme,
                                vec![
                                    div().child(device.ip.clone()).into_any_element(),
                                    div()
                                        .child(format!(
                                            "paired {}",
                                            fmt_paired(device.paired_at_ms)
                                        ))
                                        .into_any_element(),
                                    div()
                                        .child(if online {
                                            "connected now".to_string()
                                        } else {
                                            format!(
                                                "last seen {}",
                                                fmt_last_seen(device.last_seen_ms)
                                            )
                                        })
                                        .into_any_element(),
                                ],
                            )),
                    )
                    .child(actions);
                let row = if i == 0 {
                    row.search_anchor(SettingId::ConnectDevices)
                        .into_any_element()
                } else {
                    row.into_any_element()
                };
                devices = devices.child(row);
            }
            column = column.child(widgets::section(&theme, "Devices", devices));
        }

        if status.is_none() {
            column = column.child(div().mt(px(16.0)).text_color(theme.text_muted).child(
                match &self.status {
                    Loadable::Error(error) => error.clone(),
                    _ => "Loading…".to_string(),
                },
            ));
        }

        let scrollbar = widgets::rail(
            &mut self.scroll,
            "connect-page-scrollbar",
            &theme,
            cx,
            |page: &mut Self| &mut page.scroll,
        );
        div()
            .id("connect-page-host")
            .relative()
            .size_full()
            .on_hover(cx.listener(Self::on_scroll_hovered))
            .child(
                crate::edge_fade::edge_faded(
                    16.0,
                    true,
                    true,
                    div()
                        .id("connect-page")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll.scroll)
                        .child(column),
                )
                .fade_overflow_y(&self.scroll.scroll),
            )
            .child(page_reveal(&self.scroll.scroll))
            .children(scrollbar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uptime_formats_each_scale() {
        assert_eq!(fmt_uptime(0), "0s");
        assert_eq!(fmt_uptime(45), "45s");
        assert_eq!(fmt_uptime(12 * 60), "12m");
        assert_eq!(fmt_uptime(3 * 3600 + 5 * 60), "3h 5m");
        assert_eq!(fmt_uptime(3600), "1h 0m");
        assert_eq!(fmt_uptime(2 * 86_400 + 4 * 3600), "2d 4h");
    }

    #[test]
    fn rates_show_a_dash_when_nothing_moved() {
        assert_eq!(fmt_rate(0), "—");
        assert_eq!(fmt_rate(512), "512 B/s");
        assert_eq!(fmt_rate(2048), "2.0 KB/s");
        assert_eq!(fmt_rate(3 * 1024 * 1024), "3.0 MB/s");
    }

    #[test]
    fn qr_matrix_is_square_with_finder_patterns() {
        let matrix = qr_matrix("http://space.local:4783").expect("encodes");
        let n = matrix.len();
        assert!(n >= 21, "at least a version-1 code: {n}");
        assert!(matrix.iter().all(|row| row.len() == n), "square");

        for (oy, ox) in [(0, 0), (0, n - 7), (n - 7, 0)] {
            assert!(matrix[oy][ox], "finder outer corner");
            assert!(matrix[oy + 6][ox], "finder outer edge");
            assert!(!matrix[oy + 1][ox + 1], "finder ring is hollow");
            assert!(matrix[oy + 3][ox + 3], "finder center");
        }
    }

    #[gpui::test]
    fn renaming_a_device_keeps_its_row_metrics(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::settings::init(Default::default(), dir.path(), cx);
        });
        let (page, cx) = cx.add_window_view(|_, cx| {
            let state = cx.new(|_| AppState::new());
            let mut page = ConnectPage::new(state, "Computer".into(), cx);
            page.status = Loadable::Ready(ConnectStatus {
                enabled: true,
                running: false,
                port: Some(4783),
                host: Some("space.local".into()),
                url: None,
                devices: vec![
                    space_engine::connect::ConnectDevice {
                        session_id: "online".into(),
                        label: "Online device".into(),
                        kind: DeviceKind::Phone,
                        ip: "192.168.1.20".into(),
                        paired_at_ms: 0,
                        last_seen_ms: 0,
                        connections: 1,
                    },
                    space_engine::connect::ConnectDevice {
                        session_id: "offline".into(),
                        label: "Offline device".into(),
                        kind: DeviceKind::Computer,
                        ip: "192.168.1.21".into(),
                        paired_at_ms: 0,
                        last_seen_ms: 0,
                        connections: 0,
                    },
                ],
                computer_name: "Computer".into(),
                device_name: "Computer".into(),
                accent: None,
                pending: Vec::new(),
                stats: Default::default(),
                uptime_seconds: 0,
                last_error: None,
            });
            page
        });

        for width in [480.0, 560.0, 640.0, 720.0, 800.0, 900.0] {
            cx.simulate_resize(gpui::size(px(width), px(900.0)));
            for i in 0..2 {
                let metrics = |cx: &mut gpui::VisualTestContext| {
                    let read = |cx: &mut gpui::VisualTestContext, part: &str| {
                        let selector: &'static str =
                            Box::leak(format!("connect-device-{part}-{i}").into_boxed_str());
                        cx.debug_bounds(selector)
                            .unwrap_or_else(|| panic!("missing {selector} at width {width}"))
                    };
                    let row = read(cx, "row");
                    let title = read(cx, "title");
                    let actions = read(cx, "actions");
                    (
                        f32::from(row.size.height),
                        f32::from(title.size.width),
                        f32::from(actions.size.width),
                    )
                };
                cx.update(|window, cx| window.draw(cx).clear());
                let view = metrics(cx);
                let session = if i == 0 { "online" } else { "offline" };
                page.update(cx, |page, cx| {
                    page.editing = Some(session.into());
                    page.rename_input.update(cx, |input, cx| {
                        input.set_text(format!("Edit {session}"), cx)
                    });
                    cx.notify();
                });
                cx.update(|window, cx| window.draw(cx).clear());
                let edit = metrics(cx);
                assert_eq!(
                    edit, view,
                    "{session} device at width {width}: (row height, title width, action width) \
                     must not move when rename opens"
                );
                page.update(cx, |page, cx| {
                    page.editing = None;
                    cx.notify();
                });
                cx.update(|window, cx| window.draw(cx).clear());
            }
        }
    }
}
