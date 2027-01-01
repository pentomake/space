use std::path::PathBuf;

use chrono::Datelike as _;
use gpui::{
    AnyElement, Context, Entity, EventEmitter, Focusable as _, IntoElement, PathPromptOptions,
    Render, SharedString, Task, Window, div, prelude::*, px,
};
use space_proto::{UsageBucket, UsageModelRow, UsageSummary};
use space_rpc::methods;

use super::search::{SearchAnchor, SettingId};
use super::widgets;
use crate::composer::{ComposerInput, ComposerInputEvent};
use crate::icons;
use crate::image_media::MediaImage;
use crate::popover;
use crate::profile as identity;
use crate::state::AppState;
use crate::theme::Theme;

#[derive(Debug, Clone, PartialEq)]
pub enum ProfileEvent {
    Saved {
        name: Option<String>,
        avatar: Option<String>,
    },
}

enum PendingAvatar {
    Remove,
    Set(PathBuf, MediaImage),
}

#[derive(Default)]
struct ShareDialog {
    png: Option<Vec<u8>>,

    preview: Option<Vec<u8>>,
    error: Option<SharedString>,
    copied: bool,
    saved: Option<SharedString>,
}

fn preview_png(png: &[u8]) -> Option<Vec<u8>> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?;
    let resized = image.resize_exact(1200, 675, image::imageops::FilterType::Lanczos3);
    let mut out = std::io::Cursor::new(Vec::new());
    resized.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

pub struct ProfilePage {
    state: Entity<AppState>,
    data_dir: PathBuf,
    scroll: widgets::PageScroll,
    name_input: Entity<ComposerInput>,
    _name_sub: gpui::Subscription,

    _name_blink: gpui::Subscription,
    saved_name: String,
    saved_avatar: Option<String>,
    editing: bool,
    pending_avatar: Option<PendingAvatar>,
    error: Option<SharedString>,
    summary: Option<UsageSummary>,
    usage_error: Option<SharedString>,
    _watch: Option<Task<()>>,
    share: Option<ShareDialog>,
}

impl EventEmitter<ProfileEvent> for ProfilePage {}

impl ProfilePage {
    pub fn new(
        state: Entity<AppState>,
        name: String,
        avatar: Option<String>,
        data_dir: PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        let name_input = cx.new(|cx| {
            ComposerInput::new("", cx)
                .with_single_line()
                .with_text_metrics(21.0, 28.0)
                .with_accessibility_role(gpui::Role::TextInput)
        });
        name_input.update(cx, |input, cx| input.set_text(name.clone(), cx));
        let name_sub = cx.subscribe(&name_input, |this: &mut Self, _, event, cx| match event {
            ComposerInputEvent::Submitted => {
                if this.editing {
                    this.confirm_edit(cx);
                }
            }
            ComposerInputEvent::Edited | ComposerInputEvent::CursorMoved => cx.notify(),
            _ => {}
        });

        let name_blink = cx.observe(&name_input, |_, _, cx| cx.notify());
        let mut page = Self {
            state,
            data_dir,
            scroll: widgets::PageScroll::default(),
            name_input,
            _name_sub: name_sub,
            _name_blink: name_blink,
            saved_name: name,
            saved_avatar: avatar,
            editing: false,
            pending_avatar: None,
            error: None,
            summary: None,
            usage_error: None,
            _watch: None,
            share: None,
        };
        page.restart_watch(cx);
        page
    }

    pub fn has_escape_surface(&self) -> bool {
        self.editing || self.share.is_some()
    }

    pub fn dismiss_on_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.share.take().is_some() {
            cx.notify();
            return true;
        }
        if !self.editing {
            return false;
        }
        self.cancel_edit(cx);
        true
    }

    fn begin_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = true;
        self.pending_avatar = None;
        self.error = None;
        let name = self.saved_name.clone();
        let input = self.name_input.clone();
        input.update(cx, |input, cx| input.set_text(name, cx));
        window.focus(&input.focus_handle(cx), cx);
        cx.notify();
    }

    fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.editing = false;
        self.pending_avatar = None;
        self.error = None;
        let name = self.saved_name.clone();
        self.name_input
            .update(cx, |input, cx| input.set_text(name, cx));
        cx.notify();
    }

    fn confirm_edit(&mut self, cx: &mut Context<Self>) {
        let typed = self.name_input.read(cx).text().trim().to_string();
        let name = if typed.is_empty() {
            identity::os_user_name()
        } else {
            typed
        };
        let avatar = match &self.pending_avatar {
            Some(PendingAvatar::Set(path, _)) => match identity::store_avatar(&self.data_dir, path)
            {
                Ok(file) => Some(file),
                Err(message) => {
                    self.error = Some(message.into());
                    cx.notify();
                    return;
                }
            },
            Some(PendingAvatar::Remove) => {
                identity::remove_avatar(&self.data_dir);
                None
            }
            None => self.saved_avatar.clone(),
        };
        self.saved_name = name.clone();
        self.saved_avatar = avatar.clone();
        self.editing = false;
        self.pending_avatar = None;
        self.error = None;
        let name_override = (name != identity::os_user_name()).then_some(name);
        cx.emit(ProfileEvent::Saved {
            name: name_override,
            avatar,
        });
        cx.notify();
    }

    fn current_media(&self) -> Option<MediaImage> {
        if self.editing {
            match &self.pending_avatar {
                Some(PendingAvatar::Set(_, media)) => return Some(media.clone()),
                Some(PendingAvatar::Remove) => return None,
                _ => {}
            }
        }
        identity::avatar_media(&self.data_dir, self.saved_avatar.as_deref())
    }

    fn pick_avatar(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose a profile picture".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };

            let decoded = cx
                .background_executor()
                .spawn(async move {
                    let metadata = std::fs::metadata(&path)
                        .map_err(|err| format!("Couldn't read that image: {err}"))?;
                    if !metadata.is_file() {
                        return Err("Pick an image file.".to_string());
                    }
                    if metadata.len() > identity::MAX_AVATAR_BYTES {
                        return Err("Pick an image smaller than 4 MB.".to_string());
                    }
                    let bytes = std::fs::read(&path)
                        .map_err(|err| format!("Couldn't read that image: {err}"))?;
                    let media = crate::image_media::decode_raster_image(
                        bytes,
                        identity::MAX_AVATAR_BYTES as usize,
                    )
                    .map_err(|_| "That file isn't a supported image.".to_string())?;
                    Ok((path, media))
                })
                .await;
            this.update(cx, |this, cx| {
                match decoded {
                    Ok((path, media)) => {
                        this.pending_avatar = Some(PendingAvatar::Set(path, media));
                        this.error = None;
                    }
                    Err(message) => this.error = Some(message.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn restart_watch(&mut self, cx: &mut Context<Self>) {
        self._watch = None;
        self.summary = None;
        self.usage_error = None;
        let Some(engine) = self.state.read(cx).engine().cloned() else {
            self.usage_error = Some("Not connected to the engine.".into());
            return;
        };
        let offset = chrono::Local::now().offset().local_minus_utc() / 60;
        self._watch = Some(cx.spawn(async move |this, cx| {
            let params = serde_json::json!({ "utcOffsetMinutes": offset });
            let mut stream = match engine
                .client()
                .subscribe_checked(methods::WATCH_USAGE_SUMMARY, params)
                .await
            {
                Ok(stream) => stream,
                Err(err) => {
                    let message = match err {
                        space_rpc::RpcError::UnknownMethod(_) => {
                            "This Space Engine doesn't track usage yet. Restart Space so \
                             the updated engine starts."
                                .to_string()
                        }
                        err => format!("{err}"),
                    };
                    this.update(cx, |this, cx| {
                        this.usage_error = Some(message.into());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            while let Some(value) = stream.recv().await {
                let Ok(summary) = serde_json::from_value::<UsageSummary>(value) else {
                    continue;
                };
                if this
                    .update(cx, |this, cx| {
                        this.summary = Some(summary);
                        this.usage_error = None;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn open_share(&mut self, cx: &mut Context<Self>) {
        if self.share.is_some() {
            return;
        }
        let name = self.saved_name.clone();
        let avatar = identity::avatar_path(&self.data_dir, self.saved_avatar.as_deref());
        let summary = self.summary.clone();
        let theme = Theme::of(cx).for_settings_surface();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let card = crate::share_card::ShareCard {
                        name: &name,
                        avatar: avatar.as_deref(),
                        summary: summary.as_ref(),
                    };
                    crate::share_card::png(&card, &theme)
                })
                .await;
            this.update(cx, |this, cx| {
                let mut dialog = ShareDialog::default();
                match result {
                    Ok(png) => {
                        dialog.preview = preview_png(&png);
                        dialog.png = Some(png);
                    }
                    Err(error) => dialog.error = Some(error.into()),
                }
                this.share = Some(dialog);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn copy_share(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.share.as_mut() else {
            return;
        };
        let Some(png) = dialog.png.clone() else {
            return;
        };
        let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, png);
        cx.write_to_clipboard(gpui::ClipboardItem::new_image(&image));
        dialog.copied = true;
        cx.notify();
    }

    fn save_share(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.share.as_mut() else {
            return;
        };
        let Some(png) = dialog.png.clone() else {
            return;
        };
        let directory = home_dir();
        let receiver = cx.prompt_for_new_path(&directory, Some("space-activity.png"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = receiver.await else {
                return;
            };
            let result = std::fs::write(&path, png);
            this.update(cx, |this, cx| {
                if let Some(dialog) = this.share.as_mut() {
                    dialog.saved = Some(match result {
                        Ok(()) => format!("Saved to {}", path.display()).into(),
                        Err(error) => format!("Couldn't save the picture: {error}").into(),
                    });
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_header(
        &self,
        window: &mut Window,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let media = self.current_media();
        let name = self.saved_name.clone();

        let avatar_name = if self.editing {
            self.name_input.read(cx).text().to_string()
        } else {
            name.clone()
        };
        let has_picture = media.is_some();
        let avatar = div()
            .relative()
            .flex_none()
            .child(identity::avatar_element(
                64.0,
                &avatar_name,
                media.as_ref(),
                theme,
            ))
            .when(self.editing, |el| {
                el.child(
                    div()
                        .id("profile-avatar-edit")
                        .absolute()
                        .bottom(px(-3.0))
                        .right(px(-3.0))
                        .size(px(24.0))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .role(gpui::Role::Button)
                        .aria_label(if has_picture {
                            "Remove profile picture"
                        } else {
                            "Add profile picture"
                        })
                        .tab_index(0)
                        .cursor_pointer()
                        .focus_visible(|style| style.border_2().border_color(theme.accent))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if has_picture {
                                this.pending_avatar = Some(PendingAvatar::Remove);
                                cx.notify();
                            } else {
                                this.pick_avatar(cx);
                            }
                        }))
                        .child(
                            div().size_full().rounded_full().overflow_hidden().child(
                                crate::frost::frosted(
                                    12.0,
                                    12.0,
                                    div()
                                        .size_full()
                                        .rounded_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .bg(theme.bg.opacity(0.55))
                                        .child(
                                            icons::icon(if has_picture {
                                                icons::TRASH_BIN_MINIMALISTIC
                                            } else {
                                                icons::PEN
                                            })
                                            .size(px(13.0))
                                            .text_color(theme.text),
                                        ),
                                ),
                            ),
                        ),
                )
            });
        let name_block = self
            .render_name_block(window, theme, cx)
            .search_anchor(SettingId::ProfileName);
        let control = if self.editing {
            widgets::icon_action(theme, "profile-edit-confirm", "profile-edit-hover")
                .aria_label("Save profile")
                .on_click(cx.listener(|this, _, _, cx| this.confirm_edit(cx)))
                .child(icons::icon(icons::CHECK).size(px(14.0)).text_color(
                    crate::motion::hover_blend("profile-edit-hover", theme.text_muted, theme.text),
                ))
        } else {
            widgets::icon_action(theme, "profile-edit", "profile-edit-hover")
                .aria_label("Edit profile")
                .on_click(cx.listener(|this, _, window, cx| this.begin_edit(window, cx)))
                .child(icons::icon(icons::PEN).size(px(14.0)).text_color(
                    crate::motion::hover_blend("profile-edit-hover", theme.text_muted, theme.text),
                ))
        };
        let share = widgets::icon_action(theme, "profile-share", "profile-share-hover")
            .aria_label("Share activity")
            .on_click(cx.listener(|this, _, _, cx| this.open_share(cx)))
            .child(icons::icon(icons::SHARE).size(px(16.0)).text_color(
                crate::motion::hover_blend("profile-share-hover", theme.text_muted, theme.text),
            ));
        let (lifetime, peak, streak) = match &self.summary {
            Some(summary) => (summary.lifetime, summary.peak_day.clone(), summary.streak),
            None => Default::default(),
        };
        let has_usage = lifetime.runs > 0;
        let cell =
            |ix: usize, value: SharedString, label: &'static str, tip: Option<SharedString>| {
                let cell = div()
                    .id(("profile-stat", ix))
                    .flex_1()
                    .min_w(px(88.0))
                    .px(px(10.0))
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
                    );
                match tip {
                    Some(tip) => cell.tooltip(widgets::text_tooltip(tip)),
                    None => cell,
                }
            };

        let separator = || {
            div()
                .w(px(1.0))
                .h(px(28.0))
                .flex_none()
                .bg(widgets::row_divider(theme))
        };
        widgets::section_card(theme)
            .child(
                div()
                    .relative()
                    .px(px(24.0))
                    .pt(px(20.0))
                    .pb(px(16.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.0))
                    .child(avatar)
                    .child(name_block)
                    .when_some(self.error.clone(), |el, error| {
                        el.child(
                            div()
                                .text_size(crate::typography::ui_rems(12.0))
                                .text_color(theme.danger)
                                .child(error),
                        )
                    })
                    .child(
                        widgets::card_corner_actions()
                            .when(!self.editing, |row| row.child(share))
                            .child(control),
                    ),
            )
            .child(
                div()
                    .mx(px(16.0))
                    .h(px(1.0))
                    .bg(widgets::row_divider(theme)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .child(cell(
                        0,
                        if has_usage {
                            format_compact(lifetime.total()).into()
                        } else {
                            "—".into()
                        },
                        "Lifetime tokens",
                        has_usage.then(|| {
                            SharedString::from(format!(
                                "{} in · {} out",
                                format_count(lifetime.input),
                                format_count(lifetime.output)
                            ))
                        }),
                    ))
                    .child(separator())
                    .child(cell(
                        1,
                        peak.as_ref()
                            .map(|peak| SharedString::from(format_compact(peak.total())))
                            .unwrap_or_else(|| "—".into()),
                        "Peak day",
                        peak.as_ref().map(|peak| {
                            SharedString::from(format!(
                                "{} · {} tokens",
                                peak.label,
                                format_count(peak.total())
                            ))
                        }),
                    ))
                    .child(separator())
                    .child(cell(
                        2,
                        if lifetime.runs == 0 {
                            "—".into()
                        } else {
                            lifetime.runs.to_string().into()
                        },
                        "Total prompts",
                        None,
                    ))
                    .child(separator())
                    .child(cell(
                        3,
                        format_days(streak.current).into(),
                        "Current streak",
                        None,
                    ))
                    .child(separator())
                    .child(cell(
                        4,
                        format_days(streak.longest).into(),
                        "Longest streak",
                        None,
                    )),
            )
            .into_any_element()
    }

    fn render_share_dialog(
        &mut self,
        viewport: gpui::Size<gpui::Pixels>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.share.as_ref()?;

        let picture = dialog.preview.clone().or_else(|| dialog.png.clone());
        let error = dialog.error.clone();
        let saved = dialog.saved.clone();
        let copied = dialog.copied;
        let ready = dialog.png.is_some();
        let preview = match (&picture, &error) {
            (Some(png), _) => div()
                .w_full()
                .aspect_ratio(16.0 / 9.0)
                .child(crate::rounded_clip::rounded_clip(
                    16.0,
                    gpui::img(std::sync::Arc::new(gpui::Image::from_bytes(
                        gpui::ImageFormat::Png,
                        png.clone(),
                    )))
                    .size_full()
                    .object_fit(gpui::ObjectFit::Contain),
                ))
                .into_any_element(),
            (None, Some(error)) => div()
                .w_full()
                .h(px(200.0))
                .rounded(px(12.0))
                .bg(theme.danger.opacity(0.08))
                .flex()
                .items_center()
                .justify_center()
                .px(px(24.0))
                .text_size(crate::typography::ui_rems(12.5))
                .text_color(theme.danger)
                .child(error.clone())
                .into_any_element(),
            (None, None) => div()
                .w_full()
                .aspect_ratio(16.0 / 9.0)
                .rounded(px(12.0))
                .bg(theme.wash(0.05))
                .flex()
                .items_center()
                .justify_center()
                .text_size(crate::typography::ui_rems(12.5))
                .text_color(theme.text_muted)
                .child("Composing your activity card…")
                .into_any_element(),
        };
        let card = popover::dialog_card(theme)
            .w(px(640.0))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(16.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(popover::dialog_title(theme, "Share your activity"))
                            .child(
                                popover::dialog_body(
                                    theme,
                                    "Your profile, activity and figures as one picture, in your current theme.",
                                )
                                .mt(px(4.0)),
                            ),
                    )
                    .child(
                        div()
                            .id("profile-share-close")
                            .size(px(28.0))
                            .rounded(px(7.0))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.surface_raised.opacity(0.28))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|style| style.bg(theme.surface_raised_hover))
                            .tooltip(widgets::text_tooltip("Close"))
                            .tab_index(0)
                            .role(gpui::Role::Button)
                            .aria_label("Close")
                            .focus_visible(|s| s.border_2().border_color(theme.accent).opacity(1.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.share = None;
                                cx.notify();
                            }))
                            .child(
                                icons::icon(icons::CLOSE)
                                    .size(px(12.0))
                                    .text_color(theme.text_muted),
                            ),
                    ),
            )
            .child(div().mt(px(16.0)).child(preview))
            .child(
                div()
                    .mt(px(16.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .when_some(saved, |row, saved| {
                        row.child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .text_size(crate::typography::ui_rems(11.5))
                                .text_color(theme.text_muted)
                                .child(saved),
                        )
                    })
                    .child(
                        widgets::text_action(
                            theme,
                            widgets::ActionTone::Filled,
                            if copied { "Copied" } else { "Copy image" },
                        )
                        .id("profile-share-copy")
                        .tab_index(0)
                        .role(gpui::Role::Button)
                        .when(!ready, |el| el.opacity(0.5))
                        .when(ready, |el| {
                            el.on_click(cx.listener(|this, _, _, cx| this.copy_share(cx)))
                        }),
                    )
                    .child(
                        widgets::text_action(theme, widgets::ActionTone::Solid, "Save image")
                            .id("profile-share-save")
                            .tab_index(0)
                            .role(gpui::Role::Button)
                            .when(!ready, |el| el.opacity(0.5))
                            .when(ready, |el| {
                                el.on_click(cx.listener(|this, _, _, cx| this.save_share(cx)))
                            }),
                    ),
            );
        Some(popover::modal(
            "profile-share-dialog",
            viewport,
            card.into_any_element(),
        ))
    }

    fn render_name_block(
        &self,
        window: &mut Window,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (text, cursor) = if self.editing {
            let text = self.name_input.read(cx).text().to_string();
            let cursor = self.name_input.read(cx).cursor_offset().min(text.len());
            (text, cursor)
        } else {
            let text = self.saved_name.clone();
            let cursor = text.len();
            (text, cursor)
        };

        let available = (widgets::column_width(window, cx) - 48.0).max(120.0);
        let rows = wrap_name(window, theme, &text, available);
        let mut block = div()
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .children(rows.iter().map(|row| {
                div()
                    .w_full()
                    .h(px(28.0))
                    .flex()
                    .justify_center()
                    .font_family(theme.font_sans.clone())
                    .text_size(crate::typography::ui_rems(21.0))
                    .line_height(crate::typography::ui_rems(28.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.text)
                    .child(text[row.range.clone()].to_string())
            }));
        if self.editing {
            let (caret_x, caret_row) =
                caret_in_rows(window, theme, &text, cursor, &rows, available);

            let caret_shown = self.name_input.update(cx, |input, cx| {
                input.caret_shown(window, cx) && !input.has_selection()
            });
            block = block
                .child(
                    div()
                        .absolute()
                        .left(px(caret_x))
                        .top(px(caret_row as f32 * 28.0))
                        .w(px(2.0))
                        .h(px(28.0))
                        .bg(theme.caret)
                        .opacity(if caret_shown { 1.0 } else { 0.0 }),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .right_0()
                        .bottom_0()
                        .opacity(0.0)
                        .child(self.name_input.clone()),
                );
        }
        block
    }

    fn render_activity(&self, theme: &Theme) -> AnyElement {
        let daily = self
            .summary
            .as_ref()
            .map(|summary| summary.daily.as_slice())
            .unwrap_or(&[]);
        let max = daily
            .iter()
            .map(UsageBucket::total)
            .max()
            .unwrap_or(0)
            .max(1);
        let weeks: Vec<&[UsageBucket]> = daily.chunks(7).collect();

        let labels = activity_month_labels(daily);
        let grid =
            div()
                .w_full()
                .flex()
                .flex_row()
                .gap(px(3.0))
                .children(weeks.iter().enumerate().map(|(week_ix, week)| {
                    div()
                        .id(("profile-week", week_ix))
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .children(week.iter().enumerate().map(|(day_ix, bucket)| {
                            let total = bucket.total();
                            div()
                                .id(("profile-day", week_ix * 7 + day_ix))
                                .w_full()
                                .aspect_ratio(1.0)
                                .rounded(px(2.0))
                                .bg(activity_color(theme, total, max))
                                .tooltip(widgets::text_tooltip(format!(
                                    "{} · {}",
                                    bucket.label,
                                    if total == 0 {
                                        "no activity".to_string()
                                    } else {
                                        format!("{} tokens", format_count(total))
                                    }
                                )))
                        }))
                }));
        let month_row = div()
            .relative()
            .w_full()
            .flex()
            .flex_row()
            .gap(px(3.0))
            .children(labels.iter().enumerate().map(|(ix, label)| {
                let align_end = ix + 2 >= labels.len();
                div()
                    .id(("profile-month", ix))
                    .relative()
                    .flex_1()
                    .min_w(px(0.0))
                    .h(px(12.0))
                    .when_some(label.clone(), move |cell, label| {
                        let text = div()
                            .absolute()
                            .top(px(0.0))
                            .whitespace_nowrap()
                            .text_size(crate::typography::ui_rems(10.5))
                            .text_color(theme.text_muted)
                            .child(label);
                        cell.child(if align_end {
                            text.right(px(0.0))
                        } else {
                            text.left(px(0.0))
                        })
                    })
            }));
        let legend = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(3.0))
            .text_size(crate::typography::ui_rems(10.5))
            .text_color(theme.text_muted)
            .child("Less")
            .children((0..5).map(|step| {
                div()
                    .size(px(9.0))
                    .rounded(px(2.0))
                    .bg(activity_color(theme, step as u64, 4))
            }))
            .child("More");
        div()
            .mt(px(32.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(widgets::section_label(theme, "Activity"))
                    .child(div().pr(px(8.0)).child(legend)),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(grid)
                    .child(month_row),
            )
            .into_any_element()
    }

    fn render_models(&self, theme: &Theme) -> Option<AnyElement> {
        let summary = self.summary.as_ref()?;
        if summary.by_model.is_empty() {
            return None;
        }
        let total = summary.lifetime.total().max(1);
        let mut card = widgets::section_card(theme).mt_0();
        for (ix, row) in summary.by_model.iter().enumerate() {
            card = card.child(self.render_model_row(theme, row, total, ix == 0));
        }
        Some(widgets::section(theme, "Models", card).into_any_element())
    }

    fn render_model_row(
        &self,
        theme: &Theme,
        row: &UsageModelRow,
        total: u64,
        first: bool,
    ) -> AnyElement {
        let share = row.total() as f32 / total as f32;
        let (icon_path, tint) = crate::pickers::harness_brand_icon(row.harness);
        widgets::card_row(theme, first)
            .child(
                crate::icons::icon(icon_path)
                    .size(px(16.0))
                    .text_color(tint.unwrap_or(theme.text_muted)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(crate::typography::ui_rems(widgets::ROW_TITLE_SIZE))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.text)
                    .child(model_display_name(&row.model)),
            )
            .child(
                div()
                    .w(px(140.0))
                    .flex_none()
                    .h(px(4.0))
                    .rounded_full()
                    .bg(theme.wash(0.08))
                    .child(
                        div()
                            .h_full()
                            .w(px((140.0 * share).max(2.0)))
                            .rounded_full()
                            .bg(theme.accent.opacity(0.85)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_baseline()
                    .gap(px(10.0))
                    .child(
                        div()
                            .w(px(46.0))
                            .text_right()
                            .text_size(crate::typography::ui_rems(12.5))
                            .text_color(theme.text)
                            .child(format_share(share)),
                    )
                    .child(
                        div()
                            .w(px(58.0))
                            .text_right()
                            .text_size(crate::typography::ui_rems(11.5))
                            .text_color(theme.text_muted)
                            .child(format_compact(row.total())),
                    ),
            )
            .into_any_element()
    }
}

impl popover::ScrollRailHost for ProfilePage {
    fn rail_bar(&mut self) -> &mut popover::MenuScrollbarState {
        self.scroll.rail_bar()
    }

    fn rail_scroll(&self) -> Option<gpui::ScrollHandle> {
        self.scroll.rail_scroll()
    }
}

impl Render for ProfilePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).for_settings_surface();
        let header = self.render_header(window, &theme, cx);
        let activity = self
            .render_activity(&theme)
            .search_anchor(SettingId::ProfileActivity);
        let models = self.render_models(&theme);
        let usage_error = self.usage_error.clone();
        let scrollbar = popover::rail(self, "profile-settings-page-scrollbar", &theme, cx);
        div()
            .id("profile-settings-page-host")
            .relative()
            .size_full()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if this.scroll.set_list_hovered(*hovered) {
                    cx.notify();
                }
            }))
            .child(
                crate::edge_fade::edge_faded(
                    16.0,
                    true,
                    true,
                    div()
                        .id("profile-settings-page")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll.scroll)
                        .child(
                            widgets::page_column()
                                .child(widgets::page_heading(
                                    &theme,
                                    "Profile",
                                    None,
                                    "Your name and picture, plus the activity recorded on this device.",
                                ))
                                .child(header)
                                .child(activity)
                                .child(
                                    div()
                                        .when_some(models, |el, models| el.child(models))
                                        .search_anchor(SettingId::ProfileModels),
                                )
                                .when_some(usage_error, |column, error| {
                                    column.child(widgets::section(
                                        &theme,
                                        "Engine",
                                        widgets::section_card(&theme).mt_0().child(
                                            widgets::card_row(&theme, true).child(
                                                div()
                                                    .flex_1()
                                                    .text_size(crate::typography::ui_rems(12.5))
                                                    .text_color(theme.text_muted)
                                                    .child(error),
                                            ),
                                        ),
                                    ))
                                }),
                        ),
                )
                .fade_overflow_y(&self.scroll.scroll),
            )
            .child(widgets::page_reveal(&self.scroll.scroll))
            .children(scrollbar)
            .children(self.render_share_dialog(window.viewport_size(), &theme, cx))
    }
}

struct NameRow {
    range: std::ops::Range<usize>,
    width: f32,
}

fn wrap_name(window: &mut Window, theme: &Theme, text: &str, max_width: f32) -> Vec<NameRow> {
    if text.is_empty() {
        return vec![NameRow {
            range: 0..0,
            width: 0.0,
        }];
    }
    let mut rows = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let mut fit_end = start;
        let mut last_break: Option<usize> = None;
        for (ix, ch) in text[start..].char_indices() {
            let end = start + ix + ch.len_utf8();
            if ch.is_whitespace() {
                last_break = Some(end);
            }
            if measure_name_width(window, &text[start..end], theme) <= max_width {
                fit_end = end;
            } else {
                break;
            }
        }
        if fit_end >= text.len() {
            rows.push(NameRow {
                range: start..text.len(),
                width: measure_name_width(window, text[start..].trim_end(), theme),
            });
            break;
        }

        let break_at = if fit_end == start {
            text[start..]
                .chars()
                .next()
                .map(|ch| start + ch.len_utf8())
                .unwrap_or(text.len())
        } else {
            last_break
                .filter(|at| *at > start && *at <= fit_end)
                .unwrap_or(fit_end)
        };
        rows.push(NameRow {
            range: start..break_at,
            width: measure_name_width(window, text[start..break_at].trim_end(), theme),
        });
        start = break_at;
    }
    rows
}

fn caret_in_rows(
    window: &mut Window,
    theme: &Theme,
    text: &str,
    cursor: usize,
    rows: &[NameRow],
    max_width: f32,
) -> (f32, usize) {
    for (ix, row) in rows.iter().enumerate() {
        if cursor <= row.range.end || ix + 1 == rows.len() {
            let at = cursor.clamp(row.range.start, row.range.end);
            let prefix = &text[row.range.start..at];
            let x = (max_width - row.width) / 2.0 + measure_name_width(window, prefix, theme);
            return (x, ix);
        }
    }
    (0.0, 0)
}

fn measure_name_width(window: &mut Window, name: &str, theme: &Theme) -> f32 {
    if name.is_empty() {
        return 0.0;
    }
    let mut font = window.text_style().font();
    font.family = theme.font_sans.clone();
    font.weight = gpui::FontWeight::MEDIUM;
    let run = gpui::TextRun {
        len: name.len(),
        font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let font_size = crate::typography::ui_rems(21.0).to_pixels(window.rem_size());
    let line = window
        .text_system()
        .shape_line(name.to_string().into(), font_size, &[run], None);
    f32::from(line.width)
}

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
}

pub(crate) fn wall_date(at_ms: i64) -> chrono::NaiveDateTime {
    chrono::DateTime::from_timestamp_millis(at_ms)
        .map(|date| date.naive_utc())
        .unwrap_or_default()
}

const MIN_MONTH_LABEL_SPACING: usize = 3;

pub(crate) fn activity_month_labels(daily: &[UsageBucket]) -> Vec<Option<String>> {
    let weeks: Vec<&[UsageBucket]> = daily.chunks(7).collect();
    let mut labels: Vec<Option<String>> = vec![None; weeks.len()];
    let mut last_month = None;
    let mut last_kept: Option<usize> = None;
    for (ix, week) in weeks.iter().enumerate() {
        let Some(first) = week.first() else {
            continue;
        };
        let date = wall_date(first.at);
        let month = (date.year(), date.month());
        if last_month == Some(month) {
            continue;
        }
        last_month = Some(month);
        if let Some(prev) = last_kept
            && ix - prev < MIN_MONTH_LABEL_SPACING
        {
            labels[prev] = None;
        }
        labels[ix] = Some(date.format("%b").to_string());
        last_kept = Some(ix);
    }
    labels
}

pub(crate) fn activity_color(theme: &Theme, total: u64, max: u64) -> gpui::Hsla {
    if total == 0 {
        return theme.wash(0.06);
    }
    let level = ((total as f32 / max as f32) * 4.0).ceil().clamp(1.0, 4.0);
    theme.accent.opacity(0.2 + 0.2 * level)
}

pub fn format_days(days: u32) -> String {
    if days == 0 {
        "—".to_string()
    } else {
        format!("{days} day")
    }
}

pub fn format_count(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (ix, ch) in digits.chars().enumerate() {
        if ix > 0 && (digits.len() - ix) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn format_compact(value: u64) -> String {
    const UNITS: [(u64, &str); 3] = [(1_000_000_000, "b"), (1_000_000, "m"), (1_000, "k")];
    for (scale, suffix) in UNITS {
        if value >= scale {
            let scaled = value as f64 / scale as f64;
            let truncated = (scaled * 100.0).floor() / 100.0;
            let mut text = format!("{truncated:.2}");
            while text.ends_with('0') {
                text.pop();
            }
            if text.ends_with('.') {
                text.pop();
            }
            return format!("{text}{suffix}");
        }
    }
    value.to_string()
}

pub fn format_share(share: f32) -> String {
    let percent = (share.max(0.0) * 100.0).min(100.0);
    if percent >= 10.0 {
        format!("{percent:.0}%")
    } else if percent >= 0.1 {
        format!("{percent:.1}%")
    } else {
        "<0.1%".to_string()
    }
}

pub fn short_model_name(model: &str) -> String {
    model
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(model)
        .to_string()
}

pub fn model_display_name(model: &str) -> String {
    let base = short_model_name(model);
    let mut words: Vec<String> = Vec::new();
    for word in base.split(['-', '_', ' ']).filter(|word| !word.is_empty()) {
        let lower = word.to_ascii_lowercase();
        let pretty = match lower.as_str() {
            "gpt" => "GPT".to_string(),
            "api" => "API".to_string(),
            "llm" => "LLM".to_string(),
            "ai" => "AI".to_string(),
            "mcp" => "MCP".to_string(),
            "ui" => "UI".to_string(),
            "id" => "ID".to_string(),
            _ => {
                let mut chars = word.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => continue,
                }
            }
        };

        if let Some(previous) = words.last_mut()
            && previous.len() <= 2
            && pretty.len() <= 2
            && previous.chars().all(|c| c.is_ascii_digit())
            && pretty.chars().all(|c| c.is_ascii_digit())
        {
            previous.push('.');
            previous.push_str(&pretty);
        } else {
            words.push(pretty);
        }
    }
    if words.is_empty() {
        base
    } else {
        words.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_counts_group_in_threes() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_000), "1,000");
        assert_eq!(format_count(1_234_567), "1,234,567");
        assert_eq!(format_count(1_000_000_000), "1,000,000,000");
    }

    #[test]
    fn compact_counts_truncate_and_drop_zeros() {
        assert_eq!(format_compact(0), "0");
        assert_eq!(format_compact(999), "999");
        assert_eq!(format_compact(1_000), "1k");
        assert_eq!(format_compact(4_528), "4.52k");
        assert_eq!(format_compact(12_345), "12.34k");
        assert_eq!(format_compact(1_234_567), "1.23m");
        assert_eq!(format_compact(2_000_000_000), "2b");
    }

    #[test]
    fn shares_read_as_percentages() {
        assert_eq!(format_share(0.623), "62%");
        assert_eq!(format_share(0.042), "4.2%");
        assert_eq!(format_share(0.0004), "<0.1%");
        assert_eq!(format_share(1.0), "100%");
    }

    #[test]
    fn model_names_drop_the_provider_prefix() {
        assert_eq!(short_model_name("opencode/gpt-5.1"), "gpt-5.1");
        assert_eq!(short_model_name("anthropic/claude-sonnet"), "claude-sonnet");
        assert_eq!(short_model_name("a/b/c"), "c");
        assert_eq!(short_model_name("gpt-5.1"), "gpt-5.1");
        assert_eq!(short_model_name("trailing/"), "trailing");
        assert_eq!(short_model_name(""), "");
    }

    #[test]
    fn model_names_read_like_the_picker() {
        assert_eq!(model_display_name("big-pickle"), "Big Pickle");
        assert_eq!(model_display_name("opencode/big-pickle"), "Big Pickle");
        assert_eq!(model_display_name("gpt-5.1"), "GPT 5.1");
        assert_eq!(model_display_name("claude-sonnet-4-5"), "Claude Sonnet 4.5");
        assert_eq!(model_display_name("muse_spark"), "Muse Spark");
        assert_eq!(model_display_name(""), "");
    }

    #[test]
    fn streak_cells_read_dash_until_a_day_exists() {
        assert_eq!(format_days(0), "—");
        assert_eq!(format_days(1), "1 day");
        assert_eq!(format_days(2), "2 day");
    }

    fn buckets_from(start: chrono::NaiveDate, days: i64) -> Vec<UsageBucket> {
        (0..days)
            .map(|offset| {
                let date = start + chrono::TimeDelta::days(offset);
                UsageBucket {
                    label: String::new(),
                    at: date
                        .and_hms_opt(0, 0, 0)
                        .unwrap()
                        .and_utc()
                        .timestamp_millis(),
                    input: 0,
                    output: 0,
                }
            })
            .collect()
    }

    fn labelled_columns(labels: &[Option<String>]) -> Vec<(usize, &str)> {
        labels
            .iter()
            .enumerate()
            .filter_map(|(ix, label)| label.as_deref().map(|label| (ix, label)))
            .collect()
    }

    #[test]
    fn month_labels_never_collide_at_the_left_edge() {
        let daily = buckets_from(chrono::NaiveDate::from_ymd_opt(2025, 12, 28).unwrap(), 70);
        let labels = activity_month_labels(&daily);
        assert_eq!(labels[0], None, "the one-week Dec stub gives way to Jan");
        assert_eq!(labels[1].as_deref(), Some("Jan"));
        assert_eq!(labels[5].as_deref(), Some("Feb"));
        let kept = labelled_columns(&labels);
        assert!(
            kept.windows(2).all(|pair| pair[1].0 - pair[0].0 >= 3),
            "kept labels crowd each other: {kept:?}"
        );
    }

    #[test]
    fn month_labels_keep_their_columns_when_months_are_weeks_apart() {
        let daily = buckets_from(chrono::NaiveDate::from_ymd_opt(2026, 1, 4).unwrap(), 70);
        let labels = activity_month_labels(&daily);
        assert_eq!(labels[0].as_deref(), Some("Jan"));
        assert_eq!(labels[4].as_deref(), Some("Feb"));
        assert_eq!(labels[8].as_deref(), Some("Mar"));
    }

    #[test]
    fn month_labels_keep_their_distance_at_every_start_date() {
        let mut start = chrono::NaiveDate::from_ymd_opt(2025, 12, 7).unwrap();
        for _ in 0..60 {
            let daily = buckets_from(start, 371);
            let labels = activity_month_labels(&daily);
            let kept = labelled_columns(&labels);
            assert!(
                kept.windows(2).all(|pair| pair[1].0 - pair[0].0 >= 3),
                "labels crowd from {start}: {kept:?}"
            );
            start += chrono::TimeDelta::days(7);
        }
    }

    #[test]
    fn activity_colors_step_from_empty_to_accent() {
        let theme = Theme::default();
        let empty = activity_color(&theme, 0, 100);
        assert_eq!(empty, theme.wash(0.06));
        let low = activity_color(&theme, 1, 100);
        let high = activity_color(&theme, 100, 100);
        assert!(low.a < high.a);
        assert_eq!(high.a, theme.accent.opacity(1.0).a);
    }
}
