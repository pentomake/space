use gpui::{App, Global, Subscription, Window};
use serde::{Deserialize, Serialize};
use space_theme::{AccentSelection, SurfacePreference, ThemeSelection};

use crate::settings::{self, SavePolicy};
use crate::theme::{Appearance, Theme};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AppearanceMode {
    #[default]
    System,
    Light,
    Dark,
}

impl AppearanceMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::System => crate::icons::MONITOR,
            Self::Light => crate::icons::SUN,
            Self::Dark => crate::icons::MOON,
        }
    }

    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];
}

pub struct AppearanceState {
    pub mode: AppearanceMode,
    pub system: Appearance,
    pub themes: ThemeSelection,
    pub accent: AccentSelection,
    pub surface: SurfacePreference,
}

impl Global for AppearanceState {}

pub fn resolve(mode: AppearanceMode, system: Appearance) -> Appearance {
    match mode {
        AppearanceMode::System => system,
        AppearanceMode::Light => Appearance::Light,
        AppearanceMode::Dark => Appearance::Dark,
    }
}

pub fn init(
    mode: AppearanceMode,
    themes: ThemeSelection,
    accent: AccentSelection,
    surface: SurfacePreference,
    cx: &mut App,
) {
    let system = Appearance::from_window(cx.window_appearance());
    tracing::debug!(?mode, ?system, "appearance: initial");
    cx.set_global(AppearanceState {
        mode,
        system,
        themes: themes.clone(),
        accent,
        surface,
    });
    sync_ns_appearance(mode);
    let appearance = resolve(mode, system);
    Theme::install_selection(
        appearance,
        themes.variant_id(model_appearance(appearance)),
        accent,
        surface,
        cx,
    );
    settings::wallpaper_colors::ensure_color(cx);
}

pub fn mode(cx: &App) -> AppearanceMode {
    cx.try_global::<AppearanceState>()
        .map(|s| s.mode)
        .unwrap_or_default()
}

pub fn themes(cx: &App) -> ThemeSelection {
    cx.try_global::<AppearanceState>()
        .map(|state| state.themes.clone())
        .unwrap_or_default()
}

pub fn accent(cx: &App) -> AccentSelection {
    cx.try_global::<AppearanceState>()
        .map(|state| state.accent)
        .unwrap_or_default()
}

pub fn surface(cx: &App) -> SurfacePreference {
    cx.try_global::<AppearanceState>()
        .map(|state| state.surface)
        .unwrap_or_default()
}

pub fn set_mode(mode: AppearanceMode, cx: &mut App) {
    if !cx.has_global::<AppearanceState>() {
        return;
    }
    let state = cx.global_mut::<AppearanceState>();
    if state.mode == mode {
        return;
    }
    state.mode = mode;
    apply(cx);
    settings::update(SavePolicy::Immediate, cx, |settings| {
        settings.appearance = mode;
    });
}

pub fn set_theme(appearance: Appearance, variant_id: impl Into<String>, cx: &mut App) {
    if !cx.has_global::<AppearanceState>() {
        return;
    }
    let variant_id = variant_id.into();
    let state = cx.global_mut::<AppearanceState>();
    if state.themes.variant_id(model_appearance(appearance)) == variant_id {
        return;
    }
    state
        .themes
        .set_variant(model_appearance(appearance), variant_id);
    let themes = state.themes.clone();
    apply(cx);
    settings::update(SavePolicy::Immediate, cx, |settings| {
        settings.theme_selection = themes;
    });
}

pub fn set_accent(accent: AccentSelection, cx: &mut App) {
    if !cx.has_global::<AppearanceState>() {
        return;
    }
    let state = cx.global_mut::<AppearanceState>();
    if state.accent == accent {
        return;
    }
    state.accent = accent;
    apply(cx);
    settings::update(SavePolicy::Immediate, cx, |settings| {
        settings.accent = accent;
    });
}

pub fn set_surface(surface: SurfacePreference, cx: &mut App) {
    if !cx.has_global::<AppearanceState>() {
        return;
    }
    let state = cx.global_mut::<AppearanceState>();
    if state.surface == surface {
        return;
    }
    state.surface = surface;
    apply(cx);
    settings::update(SavePolicy::Immediate, cx, |settings| {
        settings.surface = surface;
    });
}

pub fn observe_window(window: &mut Window, cx: &mut App) -> Subscription {
    sync(Appearance::from_window(window.appearance()), cx);
    window.observe_window_appearance(|window, cx| {
        sync(Appearance::from_window(window.appearance()), cx);
    })
}

fn sync(system: Appearance, cx: &mut App) {
    if !cx.has_global::<AppearanceState>() {
        return;
    }
    let state = cx.global_mut::<AppearanceState>();
    if state.system == system {
        return;
    }
    tracing::debug!(?system, "appearance: system changed");
    state.system = system;
    apply(cx);
}

pub fn apply(cx: &mut App) {
    let Some(state) = cx.try_global::<AppearanceState>() else {
        return;
    };
    sync_ns_appearance(state.mode);
    let wanted = resolve(state.mode, state.system);
    let accent = state.accent;
    let surface = state.surface;
    let variant_id = state.themes.variant_id(model_appearance(wanted)).to_owned();
    let changed = !cx.try_global::<Theme>().is_some_and(|theme| {
        theme.appearance == wanted
            && theme.variant_id.as_ref() == variant_id
            && theme.accent_selection == accent
            && theme.surface_preference == surface
            && theme.wallpaper_color == settings::wallpaper_colors::active(cx)
    });
    if changed {
        tracing::debug!(?wanted, %variant_id, "appearance: installing palette");
        Theme::install_selection(wanted, &variant_id, accent, surface, cx);
        cx.refresh_windows();
    }

    reapply_window_background(cx);
}

pub fn apply_registry_change(cx: &mut App) {
    let Some(state) = cx.try_global::<AppearanceState>() else {
        return;
    };
    let wanted = resolve(state.mode, state.system);
    let accent = state.accent;
    let surface = state.surface;
    let variant_id = state.themes.variant_id(model_appearance(wanted)).to_owned();
    Theme::reinstall_selection(wanted, &variant_id, accent, surface, cx);
    cx.refresh_windows();
    reapply_window_background(cx);
}

fn model_appearance(appearance: Appearance) -> space_theme::Appearance {
    match appearance {
        Appearance::Dark => space_theme::Appearance::Dark,
        Appearance::Light => space_theme::Appearance::Light,
    }
}

#[cfg(target_os = "macos")]
fn sync_ns_appearance(mode: AppearanceMode) {
    use objc::runtime::Object;
    use objc::{class, msg_send, sel, sel_impl};

    let name = match mode {
        AppearanceMode::System => None,
        AppearanceMode::Light => Some(c"NSAppearanceNameAqua"),
        AppearanceMode::Dark => Some(c"NSAppearanceNameDarkAqua"),
    };
    unsafe {
        let appearance: *mut Object = match name {
            None => std::ptr::null_mut(),
            Some(name) => {
                let name: *mut Object =
                    msg_send![class!(NSString), stringWithUTF8String: name.as_ptr()];
                msg_send![class!(NSAppearance), appearanceNamed: name]
            }
        };
        let app: *mut Object = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, setAppearance: appearance];
    }
}

#[cfg(not(target_os = "macos"))]
fn sync_ns_appearance(_mode: AppearanceMode) {}

pub fn reapply_window_background(cx: &mut App) {
    cx.defer(apply_window_background);
}

fn apply_window_background(cx: &mut App) {
    let Some(wanted) = cx
        .try_global::<Theme>()
        .map(|theme| theme.window_background_appearance())
    else {
        return;
    };
    for window in cx.windows() {
        if let Err(error) = window.update(cx, |_, window, _| {
            window.set_background_appearance(wanted);
        }) {
            tracing::warn!(%error, "appearance: window background not applied");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_mode_follows_the_os() {
        assert_eq!(
            resolve(AppearanceMode::System, Appearance::Light),
            Appearance::Light
        );
        assert_eq!(
            resolve(AppearanceMode::System, Appearance::Dark),
            Appearance::Dark
        );
    }

    #[test]
    fn pinned_modes_ignore_the_os() {
        for system in [Appearance::Light, Appearance::Dark] {
            assert_eq!(resolve(AppearanceMode::Light, system), Appearance::Light);
            assert_eq!(resolve(AppearanceMode::Dark, system), Appearance::Dark);
        }
    }

    #[test]
    fn default_mode_is_system() {
        assert_eq!(AppearanceMode::default(), AppearanceMode::System);
    }

    #[test]
    fn mode_serialises_stably() {
        for (mode, json) in [
            (AppearanceMode::System, "\"system\""),
            (AppearanceMode::Light, "\"light\""),
            (AppearanceMode::Dark, "\"dark\""),
        ] {
            assert_eq!(serde_json::to_string(&mode).unwrap(), json);
            assert_eq!(
                serde_json::from_str::<AppearanceMode>(json).unwrap(),
                mode,
                "{json} should parse back"
            );
        }
    }
}
