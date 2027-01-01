mod account_usage;
pub mod app_menus;
pub mod app_update;
pub mod appearance;
pub mod appshots;
mod asset_http;
pub mod attachments;
pub mod badges;
pub mod browser;
pub mod change_requests;
pub mod changes;
mod comment_ui;
pub mod comments;
pub mod composer;
mod composer_dock;
mod composer_markdown;
mod context_usage;
mod dictation;
pub mod edge_fade;
pub mod file_icons;
pub mod files;
pub mod frost;
mod glass;
mod haptics;
pub mod history;
pub mod icons;
pub(crate) mod image_media;
pub(crate) mod image_viewer;
pub mod links;
pub mod loaders;
pub mod markdown;
pub mod motion;
mod new_thread_background_effects;
mod new_thread_background_image;
mod new_thread_background_mask;
mod notice;
pub mod rounded_clip;
pub use space_notify as notify;
mod background_tray;
pub mod onboarding;
pub mod orb;
pub mod overscroll;
pub mod pickers;
pub mod popover;
pub mod profile;
pub mod project_actions;
pub mod pull_request_detail;
mod pull_request_media;
mod pull_request_skeleton;
#[cfg(test)]
mod pull_request_test_support;
pub mod pull_requests;
pub mod queue;
pub mod rail;
pub(crate) mod reply_images;
mod roll_text;
pub mod running_pill;
pub mod settings;
pub mod share_card;
pub mod shell;
pub mod smooth_scroll;
pub mod sound;
pub mod state;
pub(crate) mod surface_chrome;
pub mod syntax_cache;
mod taskbar;
pub mod terminal;
pub mod theme;
pub mod theme_library;
pub mod toast;
mod todo_panel;
pub(crate) mod tool_images;
pub mod tooltip;
pub mod transcript;
pub mod typography;
pub mod visuals;
pub mod voice;
mod workspace_links;

use std::path::PathBuf;

#[cfg(any(target_os = "macos", target_os = "linux"))]
use futures::FutureExt as _;
use futures::StreamExt as _;
use gpui::{App, AppContext as _, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};

pub use space_proto::HarnessId;
pub use state::EngineBootConfig;

#[derive(Debug, Clone)]
pub struct UiConfig {
    pub data_dir: PathBuf,

    pub ipc_port: u16,

    pub default_harness: HarnessId,

    pub initial_url: Option<String>,
}

impl UiConfig {
    fn boot(&self) -> EngineBootConfig {
        EngineBootConfig {
            data_dir: self.data_dir.clone(),
            ipc_port: self.ipc_port,
            default_harness: self.default_harness,
        }
    }
}

struct ReopenState {
    state: gpui::Entity<state::AppState>,
    boot: EngineBootConfig,
}

impl gpui::Global for ReopenState {}

pub fn run_app(config: UiConfig) {
    let runtime = tokio::runtime::Runtime::new().expect("desktop Tokio runtime");
    let runtime_handle = runtime.handle().clone();
    let app = gpui_platform::application()
        .with_assets(icons::Assets)
        .with_http_client(asset_http::AssetHttpClient::new(runtime_handle.clone()));
    let (url_tx, mut url_rx) = futures::channel::mpsc::unbounded::<String>();
    let callback_tx = url_tx.clone();
    app.on_open_urls(move |urls| {
        for url in urls {
            let _ = callback_tx.unbounded_send(url);
        }
    });
    if let Some(url) = config.initial_url.clone() {
        let _ = url_tx.unbounded_send(url);
    }

    app.on_reopen(|cx| {
        if cx.windows().is_empty()
            && let Some(reopen) = cx.try_global::<ReopenState>()
        {
            let (state, boot) = (reopen.state.clone(), reopen.boot.clone());
            open_main_window(state, boot, cx);
        }
    });
    app.run(move |cx: &mut App| {
        gpui_tokio::init_from_handle(cx, runtime_handle);
        gpui_base::init(cx);
        let data_dir = config.boot().data_dir.clone();
        let mut ui_settings = settings::UiSettings::load(&data_dir);

        ui_settings
            .keymap
            .adopt_layout_neutral(&settings::key_equivalents(cx));
        settings::init(ui_settings.clone(), data_dir.clone(), cx);

        sound::prepare();
        let font_availability = typography::register_fonts(cx);

        typography::init(
            ui_settings.ui_font_family.clone(),
            ui_settings.ui_font_size,
            ui_settings.terminal_font_family.clone(),
            ui_settings.terminal_font_size,
            ui_settings.code_font_family.clone(),
            ui_settings.code_font_size,
            font_availability,
            cx,
        );
        theme_library::init(data_dir.clone(), cx);
        appearance::init(
            ui_settings.appearance,
            ui_settings.theme_selection,
            ui_settings.accent,
            ui_settings.surface,
            cx,
        );
        history::init(
            ui_settings.git_history_columns,
            ui_settings.git_history_column_widths,
            ui_settings.git_history_column_order,
            ui_settings.git_history_author_display,
            cx,
        );
        motion::init(
            ui_settings.reduce_motion,
            ui_settings.pause_animations_in_background,
            cx,
        );
        composer::init(cx, ui_settings.composer_send_behavior);
        appshots::set_enabled(ui_settings.appshots_enabled);
        terminal::panel::init(cx);
        app_menus::init(cx);
        app_update::AppUpdate::init(data_dir.clone(), cx);
        cx.register_url_scheme("space").detach();

        let state = cx.new(|cx| {
            let mut state = state::AppState::new();
            state.watch_clock_transitions(cx);
            state
        });
        let url_state = state.clone();
        cx.spawn(async move |cx| {
            while let Some(url) = url_rx.next().await {
                if let Some(target) = notify::link_target(&url) {
                    let target = target.to_owned();
                    let _ = cx.update(|cx| open_notification_target(target, &url_state, cx));
                    continue;
                }
                url_state.update(cx, |state, cx| state.open_deep_link(&url, cx));
            }
        })
        .detach();

        let (click_tx, mut click_rx) = futures::channel::mpsc::unbounded::<String>();
        notify::on_click(move |chat_id| {
            let _ = click_tx.unbounded_send(chat_id);
        });
        let click_state = state.clone();
        cx.spawn(async move |cx| {
            while let Some(target) = click_rx.next().await {
                let _ = cx.update(|cx| open_notification_target(target, &click_state, cx));
            }
        })
        .detach();

        space_engine::desktop_notify::enable();
        if std::env::var_os("SPACE_EMBED_ENGINE")
            .is_none_or(|value| value.is_empty() || value == "0")
        {
            state::launch_background_engine();
        }
        state::AppState::bootstrap(state.clone(), config.boot(), cx);

        let quit_state = state.clone();
        cx.on_app_quit(move |cx| {
            settings::flush(cx);
            app_update::install_on_quit(cx);

            let unfocus = quit_state.read(cx).viewport_closing();
            let shutdown =
                quit_state.read(cx).engine().cloned().map(|handle| {
                    gpui_tokio::Tokio::spawn(cx, async move { handle.shutdown().await })
                });
            async move {
                if let Some(unfocus) = unfocus {
                    unfocus.await;
                }
                if let Some(task) = shutdown {
                    let _ = task.await;
                }
            }
        })
        .detach();

        cx.set_global(ReopenState {
            state: state.clone(),
            boot: config.boot(),
        });
        open_main_window(state, config.boot(), cx);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        start_appshot_service(config.boot().data_dir, cx);

        cx.set_menus(app_menus::app_menus());

        cx.on_keyboard_layout_change(|cx| {
            let settings = settings::current(cx);
            shell::apply_keymap(cx, &settings.keymap, settings.composer_send_behavior);
            cx.set_menus(app_menus::app_menus());
            cx.refresh_windows();
        })
        .detach();
        cx.activate(true);
    });
}

pub(crate) fn activate_main_window(cx: &mut App) {
    cx.activate(true);
    if cx.windows().is_empty()
        && let Some(reopen) = cx.try_global::<ReopenState>()
    {
        let (state, boot) = (reopen.state.clone(), reopen.boot.clone());
        open_main_window(state, boot, cx);
    }
}

fn open_notification_target(target: String, state: &gpui::Entity<state::AppState>, cx: &mut App) {
    activate_main_window(cx);
    let shell = cx
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<shell::Shell>());
    match shell {
        Some(shell) => {
            let _ = shell.update(cx, |shell, window, cx| {
                window.activate_window();
                if target == notify::AGENT_UPDATES_TARGET {
                    shell.open_settings(shell::SettingsSection::Harnesses, cx);
                } else {
                    shell.open_chat(target, cx);
                }
            });
        }
        None if target != notify::AGENT_UPDATES_TARGET => {
            state.update(cx, |state, cx| state.select_chat(Some(target), cx))
        }
        None => {}
    }
}

fn restored_main_window_bounds(cx: &App) -> (Bounds<gpui::Pixels>, Option<gpui::DisplayId>) {
    let fallback = (Bounds::centered(None, size(px(1320.), px(880.)), cx), None);
    let Some(saved) = settings::current(cx).window_geometry else {
        return fallback;
    };
    let displays = cx.displays();
    let primary = cx
        .primary_display()
        .and_then(|primary| {
            displays
                .iter()
                .position(|display| display.id() == primary.id())
        })
        .unwrap_or(0);
    let geometries: Vec<_> = displays
        .iter()
        .map(|display| {
            let mut geometry = settings::WindowGeometry::from_bounds(display.visible_bounds());
            geometry.display_uuid = display.uuid().ok();
            geometry
        })
        .collect();
    saved
        .restore(&geometries, primary)
        .map_or(fallback, |(index, geometry)| {
            (geometry.bounds(), Some(displays[index].id()))
        })
}

fn save_main_window_geometry(window: &gpui::Window, cx: &mut App) {
    save_window_geometry(window, true, cx);
}

fn save_window_geometry(window: &gpui::Window, query_display: bool, cx: &mut App) {
    if window.is_fullscreen() {
        return;
    }

    let WindowBounds::Windowed(bounds) = window.window_bounds() else {
        return;
    };
    let mut geometry = settings::WindowGeometry::from_bounds(bounds);
    geometry.display_uuid = if query_display {
        window.display(cx).and_then(|display| display.uuid().ok())
    } else {
        settings::current(cx)
            .window_geometry
            .and_then(|saved| saved.display_uuid)
    };
    if geometry.is_valid() {
        settings::update(settings::SavePolicy::Debounced, cx, |settings| {
            settings.window_geometry = Some(geometry);
        });
    }
}

fn observe_main_window_geometry<T: 'static>(window: &mut gpui::Window, cx: &gpui::Context<T>) {
    cx.observe_window_bounds(window, |_, window, cx| {
        save_main_window_geometry(window, cx);
    })
    .detach();
}

fn open_main_window(
    state: gpui::Entity<state::AppState>,
    boot: EngineBootConfig,
    cx: &mut App,
) -> gpui::WindowHandle<shell::Shell> {
    let (bounds, display_id) = restored_main_window_bounds(cx);
    let handle = cx
        .open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                display_id,
                window_min_size: Some(size(px(900.), px(600.))),

                titlebar: Some(TitlebarOptions {
                    title: cfg!(target_os = "windows").then(|| "Space".into()),
                    appears_transparent: true,

                    traffic_light_position: Some(gpui::point(px(14.), px(14.))),
                }),

                app_owns_titlebar_drag: true,

                window_decorations: cfg!(target_os = "linux")
                    .then_some(gpui::WindowDecorations::Client),

                window_background: theme::Theme::of(cx).window_background_appearance(),
                app_id: Some("space".into()),
                ..Default::default()
            },
            move |window, cx| {
                window.set_rem_size(px(typography::font_size(cx).pixels()));

                appearance::observe_window(window, cx).detach();
                let shell = cx.new(|cx| {
                    observe_main_window_geometry(window, cx);
                    shell::Shell::new(state, boot, cx)
                });
                save_main_window_geometry(window, cx);
                let weak_shell = shell.downgrade();
                window.on_window_should_close(cx, move |window, cx| {
                    let should_close = weak_shell
                        .update(cx, |shell, cx| shell.prepare_window_close(cx))
                        .unwrap_or(true);
                    if should_close {
                        save_window_geometry(window, false, cx);
                        settings::flush(cx);
                    }
                    should_close
                });
                shell
            },
        )
        .expect("failed to open window");

    appearance::reapply_window_background(cx);
    handle
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn start_appshot_service(activation_dir: std::path::PathBuf, cx: &mut App) {
    let mut shortcuts = appshots::start_global_shortcut(activation_dir);
    cx.spawn(async move |cx| {
        while shortcuts.next().await.is_some() {
            if !appshots::capture_allowed() {
                continue;
            }
            let Some(capture) = cx.update(start_appshot_capture) else {
                continue;
            };
            let capture = capture.await;

            while matches!(shortcuts.next().now_or_never(), Some(Some(()))) {}
            cx.update(|cx| deliver_appshot(capture, cx));
        }
    })
    .detach();
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn start_appshot_capture(
    cx: &mut App,
) -> Option<gpui::Task<Result<appshots::CapturedAppshot, appshots::CaptureError>>> {
    if cx.active_window().is_some() {
        return None;
    }
    Some(
        cx.background_executor()
            .spawn(async { appshots::capture_active_window().await }),
    )
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod appshot_activation_tests {
    use super::*;

    struct ViewerWindow;

    impl gpui::Render for ViewerWindow {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            gpui::div()
        }
    }

    #[gpui::test]
    fn appshot_capture_skips_any_focused_viewer_window(cx: &mut gpui::TestAppContext) {
        for _ in 0..2 {
            let window = cx.add_window(|_, _| ViewerWindow);
            window
                .update(cx, |_, window, _| window.activate_window())
                .unwrap();
            cx.run_until_parked();
            cx.update(|cx| {
                assert!(cx.active_window().is_some());
                assert!(start_appshot_capture(cx).is_none());
            });
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn deliver_appshot(
    result: Result<appshots::CapturedAppshot, appshots::CaptureError>,
    cx: &mut App,
) {
    use std::collections::VecDeque;
    use std::sync::{Mutex, OnceLock};

    fn pending() -> &'static Mutex<VecDeque<appshots::CapturedAppshot>> {
        static PENDING: OnceLock<Mutex<VecDeque<appshots::CapturedAppshot>>> = OnceLock::new();
        PENDING.get_or_init(|| Mutex::new(VecDeque::new()))
    }

    if matches!(
        result,
        Err(appshots::CaptureError::Cancelled | appshots::CaptureError::SelfCapture)
    ) {
        return;
    }
    let mut captures = pending()
        .lock()
        .map(|mut queue| queue.drain(..).collect::<VecDeque<_>>())
        .unwrap_or_default();
    let error = match result {
        Ok(appshot) => {
            captures.push_back(appshot);
            None
        }
        Err(error) => Some(error),
    };
    let handle = cx
        .window_stack()
        .unwrap_or_else(|| cx.windows())
        .into_iter()
        .find_map(|handle| handle.downcast::<shell::Shell>())
        .or_else(|| {
            let reopen = cx.try_global::<ReopenState>()?;
            Some(open_main_window(
                reopen.state.clone(),
                reopen.boot.clone(),
                cx,
            ))
        });
    let Some(handle) = handle else {
        if !captures.is_empty() {
            let count = captures.len();
            if let Ok(mut queue) = pending().lock() {
                queue.extend(captures);
            }
            tracing::warn!(
                count,
                "Appshot captured with no Space window; preserving it for the next delivery"
            );
        }
        return;
    };
    let captured = !captures.is_empty();
    cx.activate(true);
    let _ = handle.update(cx, |shell, window, cx| {
        window.activate_window();
        for appshot in captures {
            shell.receive_appshot(appshot, window, cx);
        }
        if let Some(error) = error {
            shell.show_appshot_error(error.to_string(), window, cx);
        }
    });
    if captured {
        appshots::foreground_after_capture();
    }
}
