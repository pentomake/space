use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, Utc};
use gpui::{
    Action, AnyElement, App, ClipboardItem, Context, Empty, Entity, FocusHandle, Focusable as _,
    IntoElement, KeyBinding, Keystroke, ModifiersChangedEvent, MouseButton, MouseDownEvent,
    MouseUpEvent, NavigationDirection, Pixels, Point, Render, SharedString, Subscription, Task,
    Window, WindowControlArea, actions, div, prelude::*, px,
};

use space_proto::{ChatConfig, HarnessId, WorkspaceScope};
use space_rpc::methods;

use crate::changes::{Changes, ChangesEvent, DiscardWorkingTreeRequest};
use crate::composer::{Composer, ComposerEvent, ComposerInput, ComposerInputEvent};
use crate::files::{
    FileColumn, FilesCloseDisposition, FilesEvent, FilesSurface, WorkspacePathDrag,
};
use crate::icons::{self, icon};
use crate::loaders;
use crate::motion::{
    self, AnimationExt as _, MotionSpec, PANEL_RESIZE, RESIZE, SPLASH_OUT, TAB_SLIDE,
};
use crate::popover::{self, Loadable};
use crate::pull_requests::PullRequestsPage;
use crate::rail;
use crate::settings::accounts::AccountsPage;
use crate::settings::appearance::{AppearancePage, AppearanceSettingsEvent};
use crate::settings::archived::ArchivedPage;
use crate::settings::connect::ConnectPage;
use crate::settings::files::{FilesSettingsEvent, FilesSettingsPage};
use crate::settings::harnesses::HarnessesPage;
use crate::settings::notifications::{NotificationsEvent, NotificationsPage};
use crate::settings::profile::{ProfileEvent, ProfilePage};
use crate::settings::shortcuts::{ShortcutsEvent, ShortcutsPage};
use crate::settings::{
    self, CHAT_PANEL_MIN, ComposerSendBehavior, FILES_PANEL_MIN, JUMP_SLOTS, KeymapConfig,
    RIGHT_PANE_MIN, SIDEBAR_DEFAULT, SIDEBAR_MAX, SIDEBAR_MIN, SavePolicy, ShortcutId,
    SidebarOrganization, SidebarSort, TERMINAL_DEFAULT_HEIGHT, TERMINAL_MAX_VH,
    TERMINAL_MIN_HEIGHT, UiSettings, badge_combo, jump_hints_visible, modifier_send_hint_visible,
    platform_combo, sidebar_pin_profile_key,
};
use crate::state::{
    AppState, ConnectionStatus, EngineBootConfig, GatePhase, Indicator, format_time_ago,
};
use crate::terminal::panel::{TerminalPanel, ToggleTerminal, clamp_terminal_height};
use crate::theme::Theme;
use crate::transcript::{self, Transcript, TranscriptEvent};

mod actions_ui;
mod chat_dropzone;
#[cfg(test)]
mod chat_dropzone_tests;
mod chat_pull_requests;
#[cfg(test)]
mod chat_rename_tests;
mod command_palette;
mod file_mutations;
mod files_panel;
mod harness_updates;
mod navigation_focus;
#[cfg(test)]
mod navigation_tests;
mod panel_layout;
use panel_layout::{AuxiliaryPanel, FitInputs, HorizontalPanelFit, panel_content_tween};
#[cfg(test)]
mod panel_interaction_tests;
pub(crate) mod project_icon;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod pull_request_destination_tests;
mod pull_request_pane;
mod search_warm;
mod session_hover_card;
mod session_info;
mod session_lanes;
mod settings_search;
mod side_chats;
mod sidebar_pins;
mod sidebar_sections;
pub(crate) mod spaces;
mod thread_search;
use side_chats::SideChatTab;
mod tabs;
use tabs::NewSessionTarget;
mod voice_stage;
use voice_stage::VOICE_STAGE_ORB_SCALE;

use spaces::{AddSpaceFlow, RenameSpaceDialog};

fn connection_pill_caption(conn: &space_proto::Connectivity) -> Option<(&'static str, bool)> {
    use space_proto::{ChatSyncState, ConnectivityState as S};
    if conn
        .chats
        .iter()
        .any(|chat| chat.sync_state == ChatSyncState::StorageError)
    {
        return Some(("Changes could not be saved", true));
    }
    match conn.state {
        S::Disabled | S::Connected => None,
        S::Offline => Some(("Offline — sends are saved", true)),
        S::Reconnecting => Some(("Reconnecting…", false)),
    }
}

actions!(
    shell,
    [
        SaveFile,
        RandomWallpaper,
        ToggleSidebar,
        ToggleChanges,
        ToggleFiles,
        AddSpacePalette,
        ToggleCommandPalette,
        OpenModelPicker,
        NewSession,
        OpenSettings,
        NextSession,
        PrevSession,
        ArchiveSession
    ]
);

pub(crate) fn restore_focus_if_empty_on_next_frame<T: 'static>(
    focus: FocusHandle,
    window: &mut Window,
    cx: &mut Context<T>,
) {
    window.on_next_frame(move |window, cx| {
        if window.focused(cx).is_none() {
            window.focus(&focus, cx);
        }
    });
    cx.notify();
}

pub(crate) fn restore_mounted_focus(
    root: &FocusHandle,
    preferred: &FocusHandle,
    unfocused: &FocusHandle,
    window: &mut Window,
    cx: &mut App,
) {
    let preferred_mounted = root.contains(preferred, window);
    if !root.contains_focused(window, cx) || (root.is_focused(window) && preferred_mounted) {
        let target = if window.focused(cx).is_none() {
            unfocused
        } else if preferred_mounted {
            preferred
        } else {
            root
        };
        window.focus(target, cx);
    }
}

fn move_settings_focus(
    start: &FocusHandle,
    end: &FocusHandle,
    reverse: bool,
    window: &mut Window,
    cx: &mut App,
) {
    if reverse {
        window.focus_prev(cx);
    } else {
        window.focus_next(cx);
    }
    if !start.contains_focused(window, cx) {
        if reverse {
            window.focus(end, cx);
            window.focus_prev(cx);
        } else {
            window.focus(start, cx);
            window.focus_next(cx);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum ChatMenuPage {
    Root,
    Copy,
}

const CHAT_MENU_ROW_RENAME: u8 = 0;
const CHAT_MENU_ROW_PIN: u8 = 1;
const CHAT_MENU_ROW_ARCHIVE: u8 = 2;
const CHAT_MENU_ROW_COPY: u8 = 3;
const CHAT_MENU_ROW_DELETE: u8 = 4;
const CHAT_MENU_ROW_TAB: u8 = 5;

#[derive(Clone, Copy)]
enum TabCloseAction {
    This,
    Others,
    Left,
    Right,
}

#[derive(Clone)]
struct ChatMenuState {
    chat_id: String,
    tab: Option<(String, RightSurface)>,
    position: Point<Pixels>,
    page: ChatMenuPage,
}

pub(super) use crate::motion::DisclosureMotion as SidebarDisclosureMotion;

const PANE_RESIZE_HITBOX_HALF_WIDTH: f32 = 10.0;
const PANE_RESIZE_HITBOX_TOP: f32 = Theme::TITLEBAR_HEIGHT;

pub(crate) const LINUX_WINDOW_CORNER_RADIUS: f32 = 10.0;
const TERMINAL_RESIZE_HITBOX_HEIGHT: f32 = 10.0;

fn stable_panel_content_width(target: f32, transition: Option<(f32, f32)>) -> f32 {
    transition.map(|(from, to)| from.max(to)).unwrap_or(target)
}

fn right_panel_content_width(
    target: f32,
    transition: Option<(f32, f32)>,
    takeover_width: Option<f32>,
) -> f32 {
    takeover_width.unwrap_or_else(|| stable_panel_content_width(target, transition))
}

fn conversation_width(viewport: f32, sidebar: f32, right: f32) -> f32 {
    (viewport - sidebar - right).max(0.0)
}

fn chat_copy_path(chat: &space_proto::Chat) -> Option<&str> {
    chat.cwd
        .as_deref()
        .map(str::trim)
        .filter(|cwd| is_host_absolute_path(cwd))
}

fn is_host_absolute_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        || path.starts_with("\\\\")
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/'))
}

fn composer_target_width(panel_width: f32, content_width: f32, docked: bool) -> f32 {
    let panel_width = panel_width.max(0.0);
    if !docked {
        return panel_width.min(crate::composer::COMPOSER_MAX_WIDTH);
    }

    (content_width + 2.0 * Theme::SPACE_LG).min(panel_width)
}

fn titlebar_new_session_alpha(route: &Route, has_selected_chat: bool) -> f32 {
    if matches!(route, Route::PullRequests) || (matches!(route, Route::Chat) && has_selected_chat) {
        1.0
    } else {
        0.0
    }
}

#[derive(Clone, PartialEq, Action)]
#[action(namespace = shell, no_json)]
pub struct JumpSession(pub usize);

#[derive(Clone, PartialEq, Action)]
#[action(namespace = shell, no_json)]
pub struct SelectPaletteTab(pub usize);

pub fn titlebar_cluster_start(fullscreen: bool) -> f32 {
    if fullscreen { 12.0 } else { 88.0 }
}

pub fn titlebar_spacer_width(is_macos: bool, fullscreen: bool, container_pad: f32) -> f32 {
    if !is_macos {
        return 0.0;
    }
    (titlebar_cluster_start(fullscreen) - container_pad).max(0.0)
}

pub const TITLEBAR_CONTROL_GAP: f32 = 2.0;

pub const TITLEBAR_GROUP_GAP: f32 = Theme::SPACE_SM;

pub const TITLEBAR_IDENTITY_GAP: f32 = Theme::SPACE_MD;

pub const TITLEBAR_ACTION_EDGE_INSET: f32 = 6.0;

pub const CLUSTER_BUTTONS_WIDTH: f32 = 24.0 * 3.0 + TITLEBAR_GROUP_GAP + TITLEBAR_CONTROL_GAP;

pub const TITLEBAR_ACTION_SLOT_WIDTH: f32 = TITLEBAR_GROUP_GAP + 24.0;

const TITLEBAR_CLUSTER_PAD: f32 = 10.0;

pub fn caption_buttons_width(count: usize) -> f32 {
    if count == 0 {
        return 0.0;
    }
    count as f32 * 24.0 + (count as f32 - 1.0) * 2.0
}

pub fn cluster_buttons_start(is_macos: bool, fullscreen: bool, linux_left_captions: usize) -> f32 {
    if is_macos {
        titlebar_cluster_start(fullscreen)
    } else if linux_left_captions > 0 {
        10.0 + caption_buttons_width(linux_left_captions) + 2.0
    } else {
        10.0
    }
}

pub fn cluster_clearance(
    is_macos: bool,
    fullscreen: bool,
    linux_left_captions: usize,
    container_pad: f32,
) -> f32 {
    (cluster_buttons_start(is_macos, fullscreen, linux_left_captions) + CLUSTER_BUTTONS_WIDTH + 8.0
        - container_pad)
        .max(0.0)
}

pub fn apply_keymap(
    cx: &mut App,
    keymap: &KeymapConfig,
    composer_send_behavior: ComposerSendBehavior,
) {
    fn valid_or_default(combo: &str, fallback: &str) -> String {
        let candidate = platform_combo(combo);
        if Keystroke::parse(&candidate).is_ok() {
            candidate
        } else {
            tracing::warn!(%combo, "unparseable shortcut combo; using default");
            platform_combo(fallback)
        }
    }
    let equivalents = crate::settings::key_equivalents(cx);
    crate::appshots::set_shortcut(&keymap.capture_appshot, &equivalents);
    cx.clear_key_bindings();

    gpui_base::init(cx);
    crate::composer::init(cx, composer_send_behavior);
    cx.bind_keys([KeyBinding::new(
        &valid_or_default(
            &keymap.toggle_dictation,
            ShortcutId::ToggleDictation.default_combo(),
        ),
        crate::composer::ToggleDictation,
        Some("MessageComposer"),
    )]);

    crate::app_menus::bind_keys(cx);
    cx.bind_keys([
        KeyBinding::new(
            &valid_or_default(&keymap.random_wallpaper, "mod-u"),
            RandomWallpaper,
            None,
        ),
        KeyBinding::new(
            &valid_or_default(&keymap.save_file, "mod-s"),
            SaveFile,
            None,
        ),
        KeyBinding::new(
            &valid_or_default(&keymap.toggle_sidebar, "mod-b"),
            ToggleSidebar,
            None,
        ),
        KeyBinding::new(
            &valid_or_default(&keymap.toggle_changes, "mod-r"),
            ToggleChanges,
            None,
        ),
        KeyBinding::new(
            &valid_or_default(&keymap.toggle_files, "mod-e"),
            ToggleFiles,
            None,
        ),
        KeyBinding::new(
            &valid_or_default(&keymap.toggle_terminal, "mod-j"),
            ToggleTerminal,
            None,
        ),
        KeyBinding::new(
            &valid_or_default(&keymap.new_session, "mod-n"),
            NewSession,
            None,
        ),
        KeyBinding::new(
            &valid_or_default(
                &keymap.next_session,
                crate::settings::ShortcutId::NextSession.default_combo(),
            ),
            NextSession,
            None,
        ),
        KeyBinding::new(
            &valid_or_default(
                &keymap.prev_session,
                crate::settings::ShortcutId::PrevSession.default_combo(),
            ),
            PrevSession,
            None,
        ),
        KeyBinding::new(
            &valid_or_default(&keymap.archive_session, "mod-shift-a"),
            ArchiveSession,
            None,
        ),
        KeyBinding::new(
            &valid_or_default(&keymap.new_project, ShortcutId::NewProject.default_combo()),
            AddSpacePalette,
            None,
        ),
        KeyBinding::new(&platform_combo("mod-k"), ToggleCommandPalette, None),
        KeyBinding::new(
            &valid_or_default(&keymap.open_model_picker, "mod-/"),
            OpenModelPicker,
            None,
        ),
    ]);
    crate::browser::bind_keys(cx, keymap);

    cx.bind_keys((0..JUMP_SLOTS).filter_map(|slot| {
        let id = ShortcutId::JumpSession(slot);
        let combo = keymap.get(id);
        if combo.is_empty() {
            return None;
        }
        Some(KeyBinding::new(
            &valid_or_default(combo, id.default_combo()),
            JumpSession(slot),
            None,
        ))
    }));

    let palette_input = format!("{} > PaletteSearch", command_palette::KEY_CONTEXT);
    cx.bind_keys((0..command_palette::Tab::ALL.len()).flat_map(|ix| {
        let combo = platform_combo(&format!("mod-{}", ix + 1));
        [
            KeyBinding::new(&combo, SelectPaletteTab(ix), Some(&palette_input)),
            KeyBinding::new(
                &combo,
                SelectPaletteTab(ix),
                Some(command_palette::KEY_CONTEXT),
            ),
        ]
    }));
    localize_key_bindings(cx, &equivalents);
    crate::settings::set_bound_key_equivalents(equivalents);
}

fn localize_key_bindings(cx: &mut App, equivalents: &crate::settings::KeyEquivalents) {
    if equivalents.is_empty() {
        return;
    }
    let bindings: Vec<KeyBinding> = cx
        .key_bindings()
        .borrow()
        .bindings()
        .map(|binding| localize_binding(binding, equivalents))
        .collect();
    cx.clear_key_bindings();
    cx.bind_keys(bindings);
}

fn localize_binding(
    binding: &KeyBinding,
    equivalents: &crate::settings::KeyEquivalents,
) -> KeyBinding {
    let mut moved = false;
    let source = binding
        .keystrokes()
        .iter()
        .map(|keystroke| {
            let keystroke = keystroke.inner();
            let key = crate::settings::localize_key(&keystroke.key, equivalents);
            moved |= key != keystroke.key.as_str();
            Keystroke {
                key: key.into_owned(),
                ..keystroke.clone()
            }
            .unparse()
        })
        .collect::<Vec<_>>()
        .join(" ");
    if !moved {
        return binding.clone();
    }
    match KeyBinding::load(
        &source,
        binding.action().boxed_clone(),
        binding.predicate(),
        false,
        binding.action_input(),
        &gpui::DummyKeyboardMapper,
    ) {
        Ok(mut localized) => {
            if let Some(meta) = binding.meta() {
                localized.set_meta(meta);
            }
            localized
        }
        Err(error) => {
            tracing::warn!(%error, %source, "unbindable localized shortcut; keeping US key");
            binding.clone()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsSection {
    Profile,
    Harnesses,
    Agents,
    Appearance,
    Connect,
    Files,
    Notifications,
    Voice,
    Shortcuts,
    #[default]
    General,
    Appshots,
    Archived,
}

impl SettingsSection {
    pub const ALL: [SettingsSection; 11] = [
        SettingsSection::Profile,
        SettingsSection::General,
        SettingsSection::Appearance,
        SettingsSection::Connect,
        SettingsSection::Notifications,
        SettingsSection::Voice,
        SettingsSection::Shortcuts,
        SettingsSection::Harnesses,
        SettingsSection::Files,
        SettingsSection::Appshots,
        SettingsSection::Archived,
    ];

    fn canonical(self) -> Self {
        if self == Self::Agents {
            Self::Harnesses
        } else {
            self
        }
    }

    fn visible_in_nav(self) -> bool {
        self != Self::Agents && (self != Self::Appshots || crate::appshots::is_desktop())
    }

    fn shown_in_nav(self) -> bool {
        self.visible_in_nav()
    }

    pub(crate) fn reopenable(self) -> Self {
        let section = self.canonical();
        if section.visible_in_nav() {
            section
        } else {
            Self::General
        }
    }

    fn slug(self) -> &'static str {
        match self {
            SettingsSection::Profile => "profile",
            SettingsSection::Harnesses => "providers",
            SettingsSection::Agents => "agents",
            SettingsSection::Appearance => "appearance",
            SettingsSection::Connect => "connect",
            SettingsSection::Files => "files",
            SettingsSection::Notifications => "notifications",
            SettingsSection::Voice => "voice",
            SettingsSection::Shortcuts => "shortcuts",
            SettingsSection::General => "general",
            SettingsSection::Appshots => "appshots",
            SettingsSection::Archived => "archived",
        }
    }

    fn from_slug(slug: &str) -> Option<Self> {
        Some(match slug {
            "profile" => SettingsSection::Profile,
            "providers" | "harnesses" => SettingsSection::Harnesses,
            "agents" => SettingsSection::Agents,
            "appearance" => SettingsSection::Appearance,
            "connect" => SettingsSection::Connect,
            "files" => SettingsSection::Files,
            "notifications" => SettingsSection::Notifications,
            "voice" => SettingsSection::Voice,
            "shortcuts" => SettingsSection::Shortcuts,
            "general" | "conversations" => SettingsSection::General,
            "appshots" => SettingsSection::Appshots,
            "archived" => SettingsSection::Archived,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            SettingsSection::Profile => "Profile",
            SettingsSection::Harnesses => "Providers",
            SettingsSection::Agents => "Accounts",
            SettingsSection::Appearance => "Appearance",
            SettingsSection::Connect => "Connect",
            SettingsSection::Files => "Files",
            SettingsSection::Notifications => "Notifications",
            SettingsSection::Voice => "Voice",
            SettingsSection::Shortcuts => "Shortcuts",
            SettingsSection::General => "General",
            SettingsSection::Appshots => "Appshots",
            SettingsSection::Archived => "Archived sessions",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            SettingsSection::Profile => icons::USER,
            SettingsSection::Harnesses => icons::WIDGET,
            SettingsSection::Agents => icons::KEY_MINIMALISTIC,
            SettingsSection::Appearance => icons::TUNING,
            SettingsSection::Connect => icons::GLOBAL,
            SettingsSection::Files => icons::FOLDER,
            SettingsSection::Notifications => icons::BELL,
            SettingsSection::Voice => icons::MICROPHONE,
            SettingsSection::Shortcuts => icons::KEYBOARD,
            SettingsSection::General => icons::SETTINGS,
            SettingsSection::Appshots => icons::MONITOR,
            SettingsSection::Archived => icons::ARCHIVE_MINIMALISTIC,
        }
    }
}

impl serde::Serialize for SettingsSection {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.slug())
    }
}

impl<'de> serde::Deserialize<'de> for SettingsSection {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Ok(value.as_str().and_then(Self::from_slug).unwrap_or_default())
    }
}

fn settings_open_route(route: &str, remembered: SettingsSection) -> Option<SettingsSection> {
    if route == "settings" {
        return Some(remembered.reopenable());
    }
    route
        .strip_prefix("settings/")
        .and_then(SettingsSection::from_slug)
        .map(SettingsSection::canonical)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Chat,
    PullRequests,
    Settings(SettingsSection),
}

fn right_pane_max_width(viewport: f32, sidebar: f32, chat_floor: f32) -> f32 {
    (viewport - sidebar - chat_floor).max(0.0)
}

fn right_pane_takeover_width(viewport: f32, sidebar: f32) -> f32 {
    (viewport - sidebar).max(0.0)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RightSurface {
    #[default]
    Picker,
    File(u64),
    Browser(u64),
    Diff(u64),
    Terminal(u64),

    Subagent(u64),
    SideChat(u64),

    PullRequest(u64),
}

fn push_unique_right_surface(tabs: &mut Vec<RightSurface>, surface: RightSurface) -> bool {
    if tabs.contains(&surface) {
        false
    } else {
        tabs.push(surface);
        true
    }
}

fn workspace_file_title(path: &str) -> SharedString {
    path.rsplit('/').next().unwrap_or(path).to_string().into()
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ChatPanels {
    pub files_open: bool,
    files_opened_at: u64,
    pub terminal_open: bool,

    pub changes_open: bool,

    right_expanded: bool,

    changes_opened_at: u64,

    pub right_active: RightSurface,
}

#[derive(Debug, Default)]
pub struct SessionPanels {
    map: std::collections::HashMap<String, ChatPanels>,

    right_tab_history: std::collections::HashMap<String, Vec<RightSurface>>,
}

impl SessionPanels {
    pub fn get(&self, key: &str) -> ChatPanels {
        self.map.get(key).copied().unwrap_or_default()
    }

    pub fn toggle_terminal(&mut self, key: &str) -> bool {
        let entry = self.map.entry(key.to_string()).or_default();
        entry.terminal_open = !entry.terminal_open;
        entry.terminal_open
    }

    pub fn toggle_changes(&mut self, key: &str) -> bool {
        let entry = self.map.entry(key.to_string()).or_default();
        entry.changes_open = !entry.changes_open;
        entry.changes_open
    }

    pub fn update(&mut self, key: &str, f: impl FnOnce(&mut ChatPanels)) {
        let panel = self.map.entry(key.to_string()).or_default();
        let previous = panel.right_active;
        f(panel);
        let surface = panel.right_active;
        if surface != previous && surface != RightSurface::Picker {
            let history = self.right_tab_history.entry(key.to_string()).or_default();
            history.retain(|visited| *visited != surface);
            history.push(surface);
        }
    }

    fn forget_right_surface(&mut self, key: &str, surface: RightSurface) {
        if let Some(history) = self.right_tab_history.get_mut(key) {
            history.retain(|visited| *visited != surface);
            if history.is_empty() {
                self.right_tab_history.remove(key);
            }
        }
    }

    fn right_surface_fallback(
        &self,
        key: &str,
        mut available: impl Iterator<Item = RightSurface>,
    ) -> RightSurface {
        let Some(first) = available.next() else {
            return RightSurface::Picker;
        };
        let Some(history) = self.right_tab_history.get(key) else {
            return first;
        };
        let live: std::collections::HashSet<_> = std::iter::once(first).chain(available).collect();
        history
            .iter()
            .rev()
            .find(|surface| live.contains(surface))
            .copied()
            .unwrap_or(first)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavEntry {
    Chat(String),
    PullRequests,

    PullRequest { url: String, device: Option<String> },
    Settings(SettingsSection),
}

#[derive(Debug)]
pub struct NavHistory {
    entries: Vec<NavEntry>,
    index: usize,
}

impl NavHistory {
    pub fn new(initial: NavEntry) -> Self {
        Self {
            entries: vec![initial],
            index: 0,
        }
    }

    pub fn current(&self) -> &NavEntry {
        &self.entries[self.index]
    }

    pub fn push(&mut self, entry: NavEntry) {
        if *self.current() == entry {
            return;
        }
        self.entries.truncate(self.index + 1);
        self.entries.push(entry);
        self.index += 1;
    }

    pub fn replace(&mut self, entry: NavEntry) {
        self.entries[self.index] = entry;
    }

    pub fn can_back(&self) -> bool {
        self.index > 0
    }

    pub fn previous(&self) -> Option<&NavEntry> {
        self.index.checked_sub(1).map(|index| &self.entries[index])
    }

    pub fn can_forward(&self) -> bool {
        self.index + 1 < self.entries.len()
    }

    pub fn back(&mut self) -> Option<NavEntry> {
        if !self.can_back() {
            return None;
        }
        self.index -= 1;
        Some(self.current().clone())
    }

    pub fn forward(&mut self) -> Option<NavEntry> {
        if !self.can_forward() {
            return None;
        }
        self.index += 1;
        Some(self.current().clone())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

pub const RESORT: MotionSpec = MotionSpec::new(260, motion::EASE_RESORT);

pub fn resort_offsets(
    old: &[(String, f32)],
    new: &[(String, f32)],
    gap: f32,
) -> std::collections::HashMap<String, f32> {
    let mut old_y = std::collections::HashMap::new();
    let mut y = 0.0_f32;
    for (key, height) in old {
        old_y.insert(key.as_str(), y);
        y += height + gap;
    }
    let mut offsets = std::collections::HashMap::new();
    let mut y = 0.0_f32;
    for (key, height) in new {
        if let Some(prev) = old_y.get(key.as_str()) {
            let dy = prev - y;
            if dy.abs() > 0.5 {
                offsets.insert(key.clone(), dy);
            }
        }
        y += height + gap;
    }
    offsets
}

fn sidebar_key_order_changed(old: &[(String, f32)], new: &[(String, f32)]) -> bool {
    old.len() != new.len()
        || old
            .iter()
            .zip(new)
            .any(|((old_key, _), (new_key, _))| old_key != new_key)
}

pub(super) fn chat_row_height(shows_branch: bool, shows_pull_request: bool) -> f32 {
    let mut metadata_height: f32 = 0.0;
    if shows_branch {
        metadata_height = metadata_height.max(14.0);
    }
    if shows_pull_request {
        metadata_height = metadata_height.max(16.0);
    }
    if metadata_height == 0.0 {
        45.0
    } else {
        47.0 + metadata_height
    }
}
fn sidebar_row_height(compact: bool, show_label: bool, branch: bool, pr: bool) -> f32 {
    if compact {
        29.0
    } else {
        chat_row_height(branch, pr) - if show_label { 0.0 } else { 16.0 }
    }
}

const SIDEBAR_LIST_GAP: f32 = 2.0;

#[cfg(test)]
const SIDEBAR_SESSION_SLOT: f32 = 61.0 + SIDEBAR_LIST_GAP;
const SIDEBAR_DRAG_SCROLL_BAND: f32 = 48.0;
const SIDEBAR_DRAG_SCROLL_MAX: f32 = 12.0;
const SIDEBAR_DRAG_SCROLL_FRAME_MS: u64 = 16;
const SIDEBAR_LIST_PAD_TOP: f32 = 4.0;

const SIDEBAR_ACTIVE_HARNESS_ICON_SIZE: f32 = 13.0;

const COMPACT_JUMP_HINT_WIDTH: f32 = 42.0;
const SIDEBAR_ACTIVE_HARNESS_TITLE_GAP: f32 = Theme::SPACE_SM;

const SIDEBAR_FOOTER_BUTTON_SIZE: f32 = 28.0;
const SIDEBAR_FOOTER_AVATAR_SIZE: f32 = 16.0;

pub(crate) fn sidebar_faded_label(
    id: SharedString,
    fill: bool,
    label: impl IntoElement,
) -> impl IntoElement {
    let overflow = gpui::ScrollHandle::new();
    crate::edge_fade::edge_faded(
        20.0,
        false,
        false,
        div()
            .id(id.clone())
            .debug_selector(move || id.to_string())
            .when(fill, |el| el.flex_1())
            .min_w_0()
            .overflow_hidden()
            .track_scroll(&overflow)
            .flex()
            .child(div().flex_none().whitespace_nowrap().child(label)),
    )
    .fade_right(true)
    .fade_label_overflow(&overflow)
}

const SIDEBAR_FOOTER_ACTION_GAP: f32 = 4.0;

pub(crate) fn chat_title_editor(
    id: SharedString,
    input: Entity<ComposerInput>,
    theme: &Theme,
) -> AnyElement {
    div()
        .id(id.clone())
        .debug_selector(move || id.to_string())
        .flex_1()
        .min_w_0()
        .h(px(21.0))
        .my(px(-2.0))
        .px(px(4.0))
        .flex()
        .items_center()
        .rounded(px(4.0))
        .border_1()
        .border_color(theme.accent)
        .bg(theme.input_glass_bg())
        .text_color(theme.text)
        .cursor_text()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(div().flex_1().min_w_0().overflow_hidden().child(input))
        .into_any_element()
}

const SIDEBAR_GLASS_FADE_BAND: f32 = 24.0;

const GITHUB_REPO_URL: &str = "https://github.com/pentomake/space";

const NEW_THREAD_BACKGROUND_VIEWPORT_RATIO: f32 = 0.72;
const NEW_THREAD_BACKGROUND_MAX_HEIGHT: f32 = 760.0;

struct SidebarResize;

struct RightPaneResize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaneResizeKind {
    Sidebar,
    Right,
    Files,
    Terminal,
    PullRequests,
}

fn sidebar_drag_sample(
    pointer_x: f32,
    latched_edge: Option<motion::ResizeEdge>,
    reduced_motion: bool,
) -> motion::ResizeDragSample {
    motion::resize_drag_sample(
        pointer_x,
        SIDEBAR_MIN,
        SIDEBAR_MAX,
        latched_edge,
        reduced_motion,
    )
}

struct RightTabDrag {
    panel_key: String,
    from: usize,
    title: SharedString,
    workspace_path: Option<WorkspacePathDrag>,
}

struct RightTabDragState {
    from: usize,
    over: usize,
    epoch: usize,
    prev_over: usize,
}

#[derive(Clone)]
struct SidebarSessionDrag {
    chat_id: String,
    visible_ids: std::sync::Arc<Vec<String>>,
    filter: Option<String>,
    profile_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SidebarSessionDrop {
    Pinned(usize),
    Regular,
    Section(String),
}

struct SidebarSessionTransfer {
    payload: SidebarSessionDrag,
    origin: std::rc::Rc<std::cell::Cell<Point<Pixels>>>,
    cursor_offset: Point<Pixels>,
    pointer: Point<Pixels>,
    viewport: Option<gpui::Bounds<Pixels>>,

    slide: SidebarSessionSlide,
    slide_x: SidebarSessionSlide,
    preview: Option<SidebarSessionGap>,
    source_group: String,
    source_index: usize,
    row_height: f32,
    source_collapse: SidebarSessionSlide,
    collapsed_height: f32,
    section_gaps: std::collections::HashMap<String, SidebarSessionSlide>,
    siblings: std::collections::HashMap<String, SidebarSessionSlide>,
}

#[derive(Clone)]
struct SidebarSessionGap {
    group: String,
    index: usize,
    pinned: bool,
    top: f32,
}

struct SidebarSessionSlide {
    from: f32,
    to: f32,
    epoch: u64,
    started: std::time::Instant,
}

impl SidebarSessionSlide {
    fn current(&self) -> f32 {
        let progress = TAB_SLIDE
            .progress(self.started.elapsed().as_secs_f32() / TAB_SLIDE.total().as_secs_f32());
        motion::lerp(self.from, self.to, progress)
    }

    fn retarget(&mut self, target: f32) {
        if (target - self.to).abs() < 0.5 {
            return;
        }
        self.from = self.current();
        self.to = target;
        self.epoch = self.epoch.wrapping_add(1);
        self.started = std::time::Instant::now();
    }
}

struct SidebarSessionReturn {
    transfer: SidebarSessionTransfer,
    epoch: u64,
    started: std::time::Instant,
}

struct PinnedSessionDragState {
    chat_id: String,
    visible_ids: std::sync::Arc<Vec<String>>,
    from: usize,
    over: usize,
    prev_over: usize,
    epoch: usize,
    filter: Option<String>,
    profile_key: String,
    pointer_y: Option<f32>,
    viewport_top: f32,
    viewport_bottom: f32,
    generation: u64,
    autoscroll_active: bool,
}

#[derive(Clone)]
struct SidebarSectionDrag {
    section_id: String,
    profile_key: String,

    ids: std::sync::Arc<Vec<String>>,
}

struct SidebarSectionDragState {
    payload: SidebarSectionDrag,
    from: usize,
    over: usize,

    heights: Vec<f32>,

    top: f32,

    left: f32,
    width: f32,

    grab_y: f32,
    pointer: Point<Pixels>,
    siblings: std::collections::HashMap<String, SidebarSessionSlide>,
    generation: u64,
}

type SidebarKeyedRow = (String, f32, AnyElement);

struct SidebarSessionRows {
    custom_count: usize,
    regular_count: usize,
    rows: Vec<SidebarKeyedRow>,
    pinned_count: usize,
    moving_row: Option<(AnyElement, f32)>,
}

struct SurfaceTabGhost {
    title: SharedString,
}

impl Render for SurfaceTabGhost {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx);
        div()
            .h(px(24.0))
            .w(px(112.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .rounded(px(6.0))
            .bg(theme.surface_raised)
            .border_1()
            .border_color(theme.border_strong)
            .text_size(crate::typography::ui_rems(11.5))
            .text_color(theme.text)
            .opacity(0.85)
            .child(div().truncate().child(self.title.clone()))
    }
}

struct TerminalResize;

struct DragGhost;

impl Render for DragGhost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

#[derive(Debug, Clone, Copy)]
struct WidthTween {
    from: f32,
    to: f32,
    started: std::time::Instant,
    duration: Duration,
    curve: motion::CubicBezier,
}

impl WidthTween {
    fn new(from: f32, to: f32) -> Self {
        Self {
            from,
            to,
            started: std::time::Instant::now(),
            duration: RESIZE.total().mul_f32(motion::speed_scale()),
            curve: RESIZE.curve,
        }
    }

    fn panel(from: f32, to: f32) -> Self {
        let scale = ((to - from).abs() / SIDEBAR_DEFAULT)
            .sqrt()
            .clamp(1.0, 4.0 / 3.0);
        Self {
            duration: PANEL_RESIZE.total().mul_f32(motion::speed_scale() * scale),
            curve: PANEL_RESIZE.curve,
            ..Self::new(from, to)
        }
    }
}

fn titlebar_island_vertical_geometry(progress: f32) -> (f32, f32) {
    let height = 28.0 + 4.0 * progress.clamp(0.0, 1.0);
    let center = (Theme::TITLEBAR_HEIGHT + Theme::TITLEBAR_TOP_PAD) * 0.5;
    (center - height * 0.5, height)
}

fn bottom_stack_measurement_matches(
    measured_has_composer: bool,
    expected_has_composer: bool,
) -> bool {
    measured_has_composer == expected_has_composer
}

fn wallpaper_handoff_opacity(
    is_frost: bool,
    show_in_chats: bool,
    chat_override: Option<f32>,
    dissolve: f32,
) -> f32 {
    let initial = settings::new_thread_background_opacity(is_frost);
    let destination = if show_in_chats {
        settings::effective_chat_wallpaper_opacity(chat_override)
    } else {
        0.0
    };
    initial + (destination - initial) * dissolve.clamp(0.0, 1.0)
}

#[derive(Default)]
struct WallpaperReveal {
    started: Option<std::time::Instant>,
    revealed: bool,
}

impl WallpaperReveal {
    fn frame(
        &mut self,
        artwork: &crate::new_thread_background_effects::ArtworkFrame,
        visible: bool,
        reduced: bool,
        now: std::time::Instant,
    ) -> (f32, bool) {
        if artwork.current.is_none() && artwork.previous.is_none() {
            *self = Self::default();
            return (0.0, false);
        }
        if self.revealed {
            return (1.0, false);
        }
        if !visible {
            return (0.0, false);
        }
        if reduced {
            self.revealed = true;
            return (1.0, false);
        }
        let start = *self.started.get_or_insert(now);
        let total = motion::FADE_IN.total().mul_f32(motion::speed_scale());
        let elapsed = now.saturating_duration_since(start);
        if elapsed >= total {
            self.revealed = true;
            (1.0, false)
        } else {
            (
                motion::FADE_IN.progress(elapsed.as_secs_f32() / total.as_secs_f32()),
                true,
            )
        }
    }
}

fn wallpaper_canvas(
    content: impl IntoElement,
    geometry: crate::terminal::dock::SharedGeometry,
) -> impl IntoElement {
    crate::terminal::dock::above_terminal(
        div().absolute().inset_0().overflow_hidden().child(content),
        geometry,
    )
}

pub(crate) fn new_thread_background_height(viewport_height: f32) -> f32 {
    (viewport_height.max(0.0) * NEW_THREAD_BACKGROUND_VIEWPORT_RATIO)
        .min(NEW_THREAD_BACKGROUND_MAX_HEIGHT)
}

pub(crate) fn should_render_wallpaper_background(
    has_selection: bool,
    dock_active: bool,
    show_wallpaper_in_chats: bool,
    has_background: bool,
    artwork_active: bool,
) -> bool {
    !has_selection || dock_active || (show_wallpaper_in_chats && (has_background || artwork_active))
}

pub(crate) fn new_thread_background(
    artwork: Option<std::sync::Arc<gpui::RenderImage>>,
    adjustment: settings::NewThreadBackgroundAdjustment,
    viewport_height: f32,
    hero_width: f32,
    composer_bounds: crate::new_thread_background_mask::SurfaceBounds,
    dissolve: f32,
    opacity: f32,
) -> AnyElement {
    let Some(artwork) = artwork else {
        return Empty.into_any_element();
    };
    if opacity <= 0.0 {
        return Empty.into_any_element();
    }
    let hero_height = new_thread_background_height(viewport_height);
    let dissolve = dissolve.clamp(0.0, 1.0);

    let reveal_opacity = crate::new_thread_background_mask::CUTOUT_REVEAL_OPACITY
        + (1.0 - crate::new_thread_background_mask::CUTOUT_REVEAL_OPACITY) * dissolve;
    let cutout_opacity = 1.0 - dissolve;

    let mut element = div()
        .absolute()
        .top_0()
        .left_0()
        .w(px(hero_width))
        .h(px(hero_height))
        .overflow_hidden()
        .opacity(opacity)
        .child({
            let artwork = artwork.clone();
            div().absolute().inset_0().opacity(reveal_opacity).child(
                gpui::canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _cx| {
                        crate::new_thread_background_mask::paint_ambient(
                            artwork.clone(),
                            bounds,
                            adjustment,
                            window,
                        );
                    },
                )
                .absolute()
                .inset_0(),
            )
        });

    if cutout_opacity > 0.001 {
        element = element.child({
            let artwork = artwork.clone();
            let composer_bounds = composer_bounds.clone();
            div().absolute().inset_0().opacity(cutout_opacity).child(
                gpui::canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _cx| {
                        if let Some(composer) = composer_bounds.get() {
                            crate::new_thread_background_mask::paint(
                                artwork.clone(),
                                bounds,
                                composer,
                                adjustment,
                                true,
                                window,
                            );
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
        });
    }

    element.into_any_element()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SplashPhase {
    Visible,
    FadingOut,
    Gone,
}

fn splash_can_leave(connection: &ConnectionStatus, content_settled: bool) -> bool {
    matches!(connection, ConnectionStatus::Ready) && content_settled
}

fn standalone_ready_page(onboarding_active: bool, route: &Route) -> bool {
    onboarding_active || matches!(route, Route::Settings(_))
}

fn background_settled(
    background: Option<&settings::NewThreadComposerBackground>,
    image_settled: bool,
) -> bool {
    background
        .is_none_or(|background| !std::path::Path::new(&background.path).exists() || image_settled)
}

const CHAT_RENAME_REVEAL_GRACE: std::time::Duration = std::time::Duration::from_millis(150);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChatRenameSurface {
    Sidebar,
    SessionCard,
}

struct ChatRename {
    chat_id: String,
    surface: ChatRenameSurface,
    input: Entity<ComposerInput>,

    focus_pending: bool,

    reveal_until: Option<std::time::Instant>,
    _events: Subscription,

    _blur: Option<Subscription>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ShellEscapeOutcome {
    OtherKey,
    Blocked,
    InterruptChat(String),
    Ignored,
}

fn shell_clock_wake(state: &AppState, now: DateTime<Utc>) -> DateTime<Utc> {
    let working = state
        .selected_chat
        .as_deref()
        .is_some_and(|id| state.indicator_for(id, now) == Indicator::Working);
    if working {
        return now + chrono::TimeDelta::seconds(1);
    }
    DateTime::from_timestamp((now.timestamp().div_euclid(60) + 1) * 60, 0)
        .unwrap_or(now + chrono::TimeDelta::minutes(1))
}

#[derive(Default)]
struct ClockRedraw {
    wake_at: Option<DateTime<Utc>>,
    task: Option<Task<()>>,
}

impl ClockRedraw {
    fn arm<V: 'static>(
        &mut self,
        wake: DateTime<Utc>,
        now: DateTime<Utc>,
        slot: fn(&mut V) -> &mut ClockRedraw,
        cx: &mut Context<V>,
    ) {
        if self.task.is_some() && self.wake_at.is_some_and(|at| at <= wake) {
            return;
        }
        let delay = (wake - now).to_std().unwrap_or_default();
        self.wake_at = Some(wake);
        self.task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |view, cx| {
                let clock = slot(view);
                clock.wake_at = None;
                clock.task = None;
                cx.notify();
            })
            .ok();
        }));
    }
}

fn resolve_shell_escape(
    key: &str,
    blocking_overlay: bool,
    escape_stops_active_agent: bool,
    route: Route,
    selected_chat: Option<&str>,
    indicator: Indicator,
    interrupting: bool,
) -> ShellEscapeOutcome {
    if key != "escape" {
        ShellEscapeOutcome::OtherKey
    } else if blocking_overlay {
        ShellEscapeOutcome::Blocked
    } else if !escape_stops_active_agent || !matches!(route, Route::Chat) || interrupting {
        ShellEscapeOutcome::Ignored
    } else if matches!(indicator, Indicator::Working | Indicator::AwaitingInput) {
        selected_chat
            .map(|chat_id| ShellEscapeOutcome::InterruptChat(chat_id.to_owned()))
            .unwrap_or(ShellEscapeOutcome::Ignored)
    } else {
        ShellEscapeOutcome::Ignored
    }
}

#[derive(Debug, Clone)]
enum DiscardWorkingTreeFlow {
    Confirm(DiscardWorkingTreeRequest),
    Failed(SharedString),
}

struct SubagentTab {
    doc_id: String,
    harness: Option<space_proto::HarnessId>,
    title: SharedString,
    transcript: Entity<Transcript>,

    _events: Subscription,
}

struct SidebarPane {
    shell: gpui::WeakEntity<Shell>,
    _observation: Subscription,
}

impl Render for SidebarPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::transcript::record_view_frame("sidebar");
        let Some(shell) = self.shell.upgrade() else {
            return div().into_any_element();
        };
        let inner = shell.update(cx, |shell, cx| {
            let theme = Theme::of(cx).clone();
            shell.render_chat_sidebar(&theme, cx)
        });
        div().size_full().child(inner).into_any_element()
    }
}

#[derive(Debug, Clone, Copy)]
enum UpdatePromptButton {
    Close(&'static str),
    CheckAgain,
    Download,
    Restart,
    OpenDownloads,
}

#[derive(Debug, Clone)]
enum PendingExit {
    CloseWindow,
    Quit,
    InstallUpdate(PathBuf),
}

pub struct Shell {
    state: Entity<AppState>,
    sidebar_pane: Entity<SidebarPane>,
    transcript: Entity<Transcript>,
    composer: Entity<Composer>,

    voice: Entity<crate::voice::VoiceController>,

    voice_footer_orb: Entity<crate::orb::Orb>,
    voice_stage_orb: Entity<crate::orb::Orb>,

    voice_composer_orb: Entity<crate::orb::Orb>,

    voice_caption: space_veil::CaptionVeil,
    voice_stage_focus: FocusHandle,
    voice_stage_was_open: bool,

    voice_stage_route: Route,
    voice_stage_changed_at: Option<std::time::Instant>,

    voice_stage_selection: Option<String>,
    _voice_observation: gpui::Subscription,
    _voice_catalog: gpui::Subscription,

    bottom_stack: std::rc::Rc<std::cell::Cell<f32>>,

    bottom_stack_has_composer: std::rc::Rc<std::cell::Cell<bool>>,

    composer_dock: crate::composer_dock::SharedDock,
    new_thread_artwork_ready: crate::new_thread_background_effects::Readiness,

    wallpaper_reveal: WallpaperReveal,

    pub(super) pinned_open: bool,
    pub(super) sessions_open: bool,

    pub(super) archived_open: bool,
    pub(super) archived_shown: usize,

    pub(super) sidebar_collapsed_groups: std::collections::HashSet<String>,

    pub(super) sidebar_disclosure_motion:
        std::collections::HashMap<String, SidebarDisclosureMotion>,

    pub(super) sidebar_reveal_motions: std::collections::HashSet<String>,

    pub(super) jump_hints: bool,

    terminal: Option<Entity<TerminalPanel>>,

    terminal_geometry: crate::terminal::dock::SharedGeometry,

    right_terminal: Option<Entity<TerminalPanel>>,

    right_plus: popover::Popup<()>,

    project_actions: crate::project_actions::ProjectActionsController,

    diffs: std::collections::HashMap<u64, Entity<Changes>>,

    files: std::collections::HashMap<String, Entity<FilesSurface>>,
    files_subs: std::collections::HashMap<String, Subscription>,

    file_surfaces: std::collections::HashMap<u64, Entity<FilesSurface>>,
    file_surface_paths: std::collections::HashMap<u64, String>,

    file_surface_keys: std::collections::HashMap<(String, String, String), u64>,
    file_surface_subs: std::collections::HashMap<u64, Subscription>,
    file_surface_seq: u64,
    pending_file_closes: std::collections::HashSet<RightSurface>,
    pending_exit: Option<PendingExit>,

    diff_subs: std::collections::HashMap<u64, Subscription>,
    diff_seq: u64,

    subagent_tabs: std::collections::HashMap<u64, SubagentTab>,
    subagent_seq: u64,
    side_chats: std::collections::HashMap<u64, SideChatTab>,
    side_chat_seq: u64,
    browsers: std::collections::HashMap<u64, Entity<crate::browser::BrowserSurface>>,
    browser_subs: std::collections::HashMap<u64, Subscription>,
    browser_seq: u64,

    chat_pull_requests: std::collections::HashMap<u64, chat_pull_requests::ChatPullRequest>,
    chat_pull_request_seq: u64,
    browser_context: crate::browser::BrowserContext,
    browser_profile: Option<crate::browser::profile::BrowserProfile>,

    right_tabs: std::collections::HashMap<String, Vec<RightSurface>>,

    right_tab_drag: Option<RightTabDragState>,

    right_tab_scroll: gpui::ScrollHandle,

    route: Route,
    settings_focus: FocusHandle,
    settings_end_focus: FocusHandle,
    settings_nav_focus: Vec<FocusHandle>,
    settings_return_focus: Option<FocusHandle>,
    settings_focus_pending: bool,
    settings_restore_pending: bool,
    settings_return_route: Route,

    settings_search: Option<settings_search::SettingsSearch>,

    nav: NavHistory,
    pull_requests_page: Option<Entity<PullRequestsPage>>,

    pull_request_pane: pull_request_pane::PullRequestPane,

    pending_pull_request: Option<(String, Option<String>)>,
    pull_request_cache:
        std::rc::Rc<std::cell::RefCell<crate::pull_request_detail::PullRequestCache>>,
    archived_page: Option<Entity<ArchivedPage>>,
    appearance_page: Option<Entity<AppearancePage>>,
    connect_page: Option<Entity<ConnectPage>>,
    files_settings_page: Option<Entity<FilesSettingsPage>>,
    profile_page: Option<Entity<ProfilePage>>,
    notifications_page: Option<Entity<NotificationsPage>>,
    shortcuts_page: Option<Entity<ShortcutsPage>>,
    accounts_page: Option<Entity<AccountsPage>>,
    harnesses_page: Option<Entity<HarnessesPage>>,
    shortcuts_sub: Option<Subscription>,
    notifications_sub: Option<Subscription>,
    files_settings_sub: Option<Subscription>,
    profile_sub: Option<Subscription>,
    appearance_settings_sub: Option<Subscription>,

    chat_menu: popover::Popup<ChatMenuState>,

    chat_copy_intent: popover::HoverIntent<u8>,
    chat_copy_bounds: Option<gpui::Bounds<Pixels>>,
    chat_copy_left: bool,

    chat_rename: Option<ChatRename>,

    delete_confirm: Option<String>,

    discard_working_tree: Option<DiscardWorkingTreeFlow>,
    discard_working_tree_task: Option<Task<()>>,

    space_menu: popover::Popup<(String, Point<Pixels>)>,
    rename_space_dialog: Option<RenameSpaceDialog>,
    sidebar_section_migration: Option<(String, crate::state::EngineHandle)>,
    section_dialog: Option<sidebar_sections::SectionDialog>,
    section_menu: Option<(String, Point<Pixels>)>,
    section_header_hover: Option<String>,
    section_menu_focus: FocusHandle,
    section_menu_active: Option<usize>,

    delete_space_confirm: Option<String>,

    add_space: Option<AddSpaceFlow>,

    project_crumb_menu: popover::Popup<()>,
    command_palette: Option<command_palette::CommandPalette>,

    search_warm: Option<search_warm::SearchWarm>,

    recent_files: std::collections::HashMap<String, std::collections::VecDeque<String>>,
    pending_workspace_command: Option<crate::composer::WorkspaceCommand>,

    spaces_menu: popover::Popup<spaces::SpacesMenu>,

    spaces_menu_bar: popover::MenuScrollbarState,

    sidebar_view_menu: popover::Popup<spaces::SidebarViewMenu>,

    sidebar_view_trigger_focus: gpui::FocusHandle,

    sidebar_pinned_heights: Vec<f32>,
    project_icons: project_icon::ProjectIcons,

    chat_status_hover: Option<String>,

    chat_hover_resync: bool,

    session_hover_card: session_hover_card::SessionHoverCard,

    session_card_view: Entity<session_hover_card::SessionCardView>,

    sidebar_scroll: gpui::ScrollHandle,

    pinned_session_drag: Option<PinnedSessionDragState>,
    pinned_session_drag_generation: u64,
    sidebar_session_transfer: Option<SidebarSessionTransfer>,
    sidebar_session_return: Option<SidebarSessionReturn>,
    sidebar_section_drag: Option<SidebarSectionDragState>,

    sidebar_section_bounds: std::rc::Rc<std::cell::RefCell<Vec<gpui::Bounds<Pixels>>>>,

    sidebar_pin_write: Option<sidebar_pins::PendingSidebarPins>,
    sidebar_pin_write_generation: u64,
    sidebar_pin_write_notice: Option<SharedString>,

    space_boot_applied: bool,

    sound_prev: std::collections::HashMap<String, crate::sound::SessionNotificationState>,

    attention_sound_gate: crate::sound::AttentionSoundGate,

    harness_update_seen: std::collections::HashSet<String>,

    harness_update_banner_task: Option<Task<()>>,

    harness_update_devices: std::collections::BTreeMap<String, harness_updates::DeviceUpdates>,
    harness_update_expanded: bool,
    harness_update_transition: Option<WidthTween>,
    harness_update_geometry: [Option<WidthTween>; 2],
    harness_update_scroll: settings::widgets::PageScroll,
    user_menu: popover::Popup<()>,

    sidebar_notice: Option<SharedString>,

    _app_update_observation: Option<Subscription>,

    onboarding: Option<Entity<crate::onboarding::Onboarding>>,
    onboarding_pending: Option<crate::onboarding::Step>,
    _onboarding_subscriptions: Vec<Subscription>,
    mutate_task: Option<Task<()>>,

    boot: EngineBootConfig,
    data_dir: PathBuf,
    settings: UiSettings,

    settings_base: UiSettings,

    panels: SessionPanels,
    panel_open_sequence: u64,
    sidebar_opened_at: u64,

    active_chat: String,

    last_appshot_chat: Option<String>,

    sidebar_prev_order: Vec<(String, f32)>,

    sidebar_resort: std::collections::HashMap<String, f32>,

    sidebar_new_keys: std::collections::HashSet<String>,
    resort_epoch: usize,

    debug_dialog: Option<String>,
    debug_gate: Option<GatePhase>,
    debug_upload: Option<String>,
    sidebar_tween: Option<WidthTween>,
    files_tween: Option<WidthTween>,

    session_info_tween: Option<WidthTween>,

    session_info_shown: bool,

    session_info_snap: bool,

    session_info_overlay: bool,

    session_info_pressed_open: Option<bool>,

    session_info_docked: bool,

    session_info_last_reserve: f32,

    session_lanes: session_lanes::LaneState,

    session_diffs: session_info::SessionDiffs,

    session_previews: session_info::SessionPreviews,
    files_content_tween: Option<WidthTween>,

    painted_columns: Option<(String, HorizontalPanelFit, [(f32, f32); 3])>,

    fit_exits: [Option<(WidthTween, f32)>; 3],

    split_viewport: Option<f32>,

    fit_memo: [std::cell::Cell<Option<(FitInputs, HorizontalPanelFit)>>; 2],

    right_images_suspended: bool,
    sidebar_edge_bounce: Option<motion::ResizeEdgeBounce>,

    sidebar_resize_edge: Option<motion::ResizeEdge>,

    pane_resize_active: Option<PaneResizeKind>,
    pane_resize_dragging: Option<PaneResizeKind>,

    viewport_resized: bool,
    right_tween: Option<WidthTween>,
    right_edge_bounce: Option<motion::ResizeEdgeBounce>,
    right_resize_edge: Option<motion::ResizeEdge>,

    right_content_tween: Option<WidthTween>,

    main_takeover_tween: Option<WidthTween>,

    right_pane_expanded: bool,

    viewport_width: f32,
    viewport_height: f32,
    terminal_tween: Option<WidthTween>,

    fullscreen: Option<bool>,

    titlebar_tween: Option<WidthTween>,
    titlebar_island: Option<WidthTween>,

    titlebar_should_move: bool,

    linux_captions: Option<gpui::WindowButtonLayout>,

    button_layout_sub: Option<Subscription>,

    terminal_tween_task: Option<Task<()>>,

    terminal_drag_anchor: Option<(f32, f32)>,

    reduced_motion: bool,

    motion_active: std::cell::Cell<bool>,

    render_time: Option<std::time::Instant>,

    #[cfg(test)]
    test_time: Option<std::time::Instant>,
    splash: SplashPhase,
    splash_task: Option<Task<()>>,

    focus_sub: Option<Subscription>,
    shortcut_focus: FocusHandle,
    navigation_focus: navigation_focus::NavigationFocus,

    unfocused: FocusHandle,

    activation_sub: Option<Subscription>,

    clock: ClockRedraw,
    _state_observation: Subscription,
    _composer_events: Subscription,

    _transcript_events: Subscription,
    _transcript_invalidation: Subscription,
}

impl Shell {
    pub fn new(state: Entity<AppState>, boot: EngineBootConfig, cx: &mut Context<Self>) -> Self {
        let observation = cx.observe(&state, |this: &mut Shell, state, cx| {
            this.on_state_changed(&state, cx);
            cx.notify();
        });

        let splash = match &state.read(cx).connection {
            ConnectionStatus::Connecting => SplashPhase::Visible,
            ConnectionStatus::Ready | ConnectionStatus::Failed(_) => SplashPhase::Gone,
        };
        let transcript = cx.new(|cx| Transcript::new(state.clone(), cx));
        transcript.update(cx, |transcript, _| transcript.retain_for_route_exit());
        let composer = cx.new(|cx| Composer::new(state.clone(), cx));
        let voice = cx.new(|_| crate::voice::VoiceController::default());
        let voice_footer_orb = cx.new(|_| {
            crate::orb::Orb::new()
                .size(crate::orb::OrbSize::Inline)
                .state_transition(Duration::from_millis(300))
                .visible(false)
        });
        let voice_stage_orb = cx.new(|_| {
            crate::orb::Orb::new()
                .size(crate::orb::OrbSize::Hero)
                .state_transition(Duration::from_millis(300))
                .scale(VOICE_STAGE_ORB_SCALE)
                .visible(false)
        });
        let voice_composer_orb = cx.new(|_| {
            crate::orb::Orb::new()
                .size(crate::orb::OrbSize::Avatar)
                .state_transition(Duration::from_millis(300))
                .visible(false)
        });
        let voice_observation = cx.observe(&voice, |_: &mut Shell, _, cx| cx.notify());

        let voice_catalog =
            cx.observe_global::<crate::pickers::HarnessCatalogChanged>(|this: &mut Shell, cx| {
                this.check_voice_codex(true, cx)
            });
        let links = Self::session_links(None, cx);
        transcript.update(cx, |transcript, _| {
            transcript.set_workspace_link_handler(links)
        });

        let composer_events = cx.subscribe(&composer, {
            let transcript = transcript.clone();
            move |this: &mut Shell, _, event: &ComposerEvent, cx| match event {
                ComposerEvent::WorkspaceCommand(command) => {
                    this.pending_workspace_command = Some(*command);
                    cx.notify();
                }
                ComposerEvent::AnnotationsChanged(numbers) => {
                    let key = this.panel_key(cx);
                    for surface in this.right_tabs.get(&key).into_iter().flatten() {
                        if let RightSurface::Browser(id) = surface
                            && let Some(browser) = this.browsers.get(id)
                        {
                            browser.read(cx).keep_markers(numbers);
                        }
                    }
                }
                ComposerEvent::AnnotationHovered(number) => {
                    let key = this.panel_key(cx);
                    for surface in this.right_tabs.get(&key).into_iter().flatten() {
                        if let RightSurface::Browser(id) = surface
                            && let Some(browser) = this.browsers.get(id)
                        {
                            browser.read(cx).focus_marker(*number);
                        }
                    }
                }
                ComposerEvent::NewThreadTransitionStarted => {
                    cx.notify();
                }
                ComposerEvent::Sent {
                    chat_id,
                    message_id,
                } => {
                    transcript.update(cx, |t, cx| {
                        t.on_own_send(chat_id.clone(), message_id.clone(), cx)
                    });
                }
                ComposerEvent::WorktreeSetup {
                    chat_id,
                    setup_action,
                    setup_error,
                } => this.attach_worktree_setup(
                    chat_id.clone(),
                    setup_action.clone(),
                    setup_error.clone(),
                    cx,
                ),
                ComposerEvent::Queued {
                    chat_id,
                    message_id,
                } => {
                    transcript.update(cx, |t, cx| {
                        t.on_own_queued_send(chat_id.clone(), message_id.clone(), cx)
                    });
                }
            }
        });

        let transcript_events = cx.subscribe(&transcript, Self::on_transcript_event);
        let data_dir = boot.data_dir.clone();
        let mut settings = settings::current(cx);
        state.update(cx, |state, cx| {
            state.watch_clock_transitions(cx);
            state.set_change_requests_visible(settings.sidebar_show_pull_request, cx)
        });
        crate::appshots::set_enabled(settings.appshots_enabled);
        crate::appshots::set_capture_sound_enabled(settings.appshot_sound_enabled);

        apply_keymap(cx, &settings.keymap, settings.composer_send_behavior);

        let open_route = std::env::var("SPACE_OPEN_ROUTE").ok();
        let route = match open_route.as_deref() {
            Some("pull-requests") => Route::PullRequests,
            Some(route) if route == "settings" || route.starts_with("settings/") => {
                match settings_open_route(route, settings.settings_section) {
                    Some(section) => {
                        if settings.settings_section != section {
                            settings.settings_section = section;
                            settings::update(settings::SavePolicy::Debounced, cx, |s| {
                                s.settings_section = section;
                            });
                        }
                        Route::Settings(section)
                    }
                    None => Route::Chat,
                }
            }

            Some("new") => {
                state.update(cx, |s, _| s.auto_selected = true);
                Route::Chat
            }
            _ => Route::Chat,
        };

        let debug_dialog = std::env::var("SPACE_OPEN_DIALOG").ok();

        let debug_upload = std::env::var("SPACE_DEMO_UPLOAD").ok();

        let onboarding_pending = std::env::var("SPACE_ONBOARDING")
            .ok()
            .map(|step| crate::onboarding::Step::parse(&step))
            .or_else(|| {
                (!settings.onboarding_completed).then_some(crate::onboarding::Step::Welcome)
            });
        let debug_gate = match std::env::var("SPACE_FORCE_GATE").ok().as_deref() {
            Some("failed") => Some(GatePhase::Failed(
                "Could not reach the space engine on port 27901".into(),
            )),
            _ => None,
        };
        let nav = NavHistory::new(match route {
            Route::Chat => NavEntry::Chat(String::new()),
            Route::PullRequests => NavEntry::PullRequests,
            Route::Settings(section) => NavEntry::Settings(section),
        });

        let transcript_invalidation = cx.observe_self(|shell, cx| {
            shell.transcript.update(cx, |_, cx| cx.notify());
        });
        let shell = cx.entity();
        let sidebar_pane = cx.new(|cx| SidebarPane {
            shell: shell.downgrade(),
            _observation: cx.observe(&shell, |_, _, cx| cx.notify()),
        });
        let this = Self {
            state,
            sidebar_pane,
            transcript,
            composer,
            voice,
            voice_footer_orb,
            voice_stage_orb,
            voice_composer_orb,
            voice_caption: space_veil::CaptionVeil::new(voice_stage::STAGE_CAPTION_CHARS),
            voice_stage_focus: cx.focus_handle(),
            voice_stage_was_open: false,
            voice_stage_route: Route::Chat,
            voice_stage_changed_at: None,
            voice_stage_selection: None,
            _voice_observation: voice_observation,
            _voice_catalog: voice_catalog,

            bottom_stack: std::rc::Rc::new(std::cell::Cell::new(120.0)),
            bottom_stack_has_composer: std::rc::Rc::new(std::cell::Cell::new(false)),
            composer_dock: Default::default(),
            new_thread_artwork_ready: Default::default(),
            wallpaper_reveal: WallpaperReveal::default(),
            archived_open: true,
            pinned_open: true,
            sessions_open: true,
            archived_shown: 0,
            sidebar_collapsed_groups: std::collections::HashSet::new(),
            sidebar_reveal_motions: std::collections::HashSet::new(),
            sidebar_disclosure_motion: std::collections::HashMap::new(),
            jump_hints: false,
            terminal: None,
            right_terminal: None,
            right_plus: popover::Popup::default(),
            project_actions: crate::project_actions::ProjectActionsController::default(),
            diffs: std::collections::HashMap::new(),
            files: std::collections::HashMap::new(),
            files_subs: std::collections::HashMap::new(),
            file_surfaces: std::collections::HashMap::new(),
            file_surface_paths: std::collections::HashMap::new(),
            file_surface_keys: std::collections::HashMap::new(),
            file_surface_subs: std::collections::HashMap::new(),
            file_surface_seq: 0,
            pending_file_closes: std::collections::HashSet::new(),
            pending_exit: None,
            diff_subs: std::collections::HashMap::new(),
            diff_seq: 0,
            subagent_tabs: std::collections::HashMap::new(),
            subagent_seq: 0,
            side_chats: std::collections::HashMap::new(),
            side_chat_seq: 0,
            browsers: std::collections::HashMap::new(),
            browser_subs: std::collections::HashMap::new(),
            browser_seq: 0,
            chat_pull_requests: std::collections::HashMap::new(),
            chat_pull_request_seq: 0,
            browser_context: crate::browser::BrowserContext::default(),
            browser_profile: None,
            right_tabs: std::collections::HashMap::new(),
            right_tab_drag: None,
            right_tab_scroll: gpui::ScrollHandle::new(),
            route,
            settings_focus: cx.focus_handle(),
            settings_end_focus: cx.focus_handle(),
            settings_nav_focus: SettingsSection::ALL
                .iter()
                .map(|_| cx.focus_handle())
                .collect(),
            settings_return_focus: None,
            settings_focus_pending: matches!(route, Route::Settings(_)),
            settings_restore_pending: false,
            settings_return_route: Route::Chat,
            settings_search: None,
            nav,
            pull_requests_page: None,
            pull_request_pane: Default::default(),
            pending_pull_request: None,
            pull_request_cache: Default::default(),
            archived_page: None,
            appearance_page: None,
            connect_page: None,
            files_settings_page: None,
            profile_page: None,
            notifications_page: None,
            shortcuts_page: None,
            accounts_page: None,
            harnesses_page: None,
            shortcuts_sub: None,
            notifications_sub: None,
            files_settings_sub: None,
            profile_sub: None,
            appearance_settings_sub: None,
            chat_menu: popover::Popup::default(),
            chat_copy_intent: Default::default(),
            chat_copy_bounds: None,
            chat_copy_left: false,
            chat_rename: None,
            delete_confirm: None,
            discard_working_tree: None,
            discard_working_tree_task: None,
            space_menu: popover::Popup::default(),
            rename_space_dialog: None,
            sidebar_section_migration: None,
            section_dialog: None,
            section_menu: None,
            section_header_hover: None,
            section_menu_focus: cx.focus_handle(),
            section_menu_active: None,
            delete_space_confirm: None,
            add_space: None,
            project_crumb_menu: popover::Popup::default(),
            command_palette: None,
            search_warm: None,
            recent_files: std::collections::HashMap::new(),
            pending_workspace_command: None,
            spaces_menu: popover::Popup::default(),
            spaces_menu_bar: popover::MenuScrollbarState::default(),
            sidebar_view_menu: popover::Popup::default(),
            sidebar_view_trigger_focus: cx.focus_handle().tab_stop(true),
            sidebar_pinned_heights: Vec::new(),
            project_icons: Default::default(),
            chat_status_hover: None,
            chat_hover_resync: false,
            session_hover_card: Default::default(),
            session_card_view: {
                let shell = cx.weak_entity();
                cx.new(|_| session_hover_card::SessionCardView::new(shell))
            },
            sidebar_scroll: gpui::ScrollHandle::new(),
            pinned_session_drag: None,
            pinned_session_drag_generation: 0,
            sidebar_session_transfer: None,
            sidebar_session_return: None,
            sidebar_section_drag: None,
            sidebar_section_bounds: Default::default(),
            sidebar_pin_write: None,
            sidebar_pin_write_generation: 0,
            sidebar_pin_write_notice: None,
            space_boot_applied: false,
            sound_prev: std::collections::HashMap::new(),
            attention_sound_gate: Default::default(),
            harness_update_seen: std::collections::HashSet::new(),
            harness_update_banner_task: None,
            harness_update_devices: Default::default(),
            harness_update_expanded: false,
            harness_update_transition: None,
            harness_update_geometry: [None; 2],
            harness_update_scroll: settings::widgets::PageScroll::default(),
            user_menu: popover::Popup::default(),
            sidebar_notice: None,
            _app_update_observation: crate::app_update::AppUpdate::global(cx)
                .map(|update| cx.observe(&update, |_, _, cx| cx.notify())),
            onboarding: None,
            onboarding_pending,
            _onboarding_subscriptions: Vec::new(),
            mutate_task: None,
            boot,
            data_dir,
            settings_base: settings::current(cx),
            settings,
            panels: SessionPanels::default(),
            panel_open_sequence: 0,
            sidebar_opened_at: 0,
            active_chat: String::new(),
            last_appshot_chat: None,
            sidebar_prev_order: Vec::new(),
            sidebar_resort: std::collections::HashMap::new(),
            sidebar_new_keys: std::collections::HashSet::new(),
            resort_epoch: 0,
            debug_dialog,
            debug_gate,
            debug_upload,
            sidebar_tween: None,
            files_tween: None,
            session_info_tween: None,
            session_info_shown: false,
            session_info_snap: false,
            session_info_overlay: false,
            session_info_pressed_open: None,
            session_info_docked: false,
            session_info_last_reserve: 0.0,
            session_lanes: session_lanes::LaneState::default(),
            session_diffs: session_info::SessionDiffs::default(),
            session_previews: session_info::SessionPreviews::default(),
            files_content_tween: None,
            painted_columns: None,
            fit_exits: [None; 3],
            split_viewport: None,
            fit_memo: Default::default(),
            right_images_suspended: false,
            sidebar_edge_bounce: None,
            sidebar_resize_edge: None,
            pane_resize_active: None,
            pane_resize_dragging: None,
            viewport_resized: false,
            right_tween: None,
            right_edge_bounce: None,
            right_resize_edge: None,
            right_content_tween: None,
            main_takeover_tween: None,
            right_pane_expanded: false,
            viewport_width: 1280.0,
            viewport_height: 880.0,
            terminal_tween: None,
            terminal_geometry: Default::default(),
            fullscreen: None,
            titlebar_tween: None,
            titlebar_island: None,
            titlebar_should_move: false,
            linux_captions: None,
            button_layout_sub: None,
            terminal_tween_task: None,
            terminal_drag_anchor: None,
            reduced_motion: false,
            motion_active: std::cell::Cell::new(false),
            render_time: None,
            #[cfg(test)]
            test_time: None,
            splash,
            splash_task: None,
            focus_sub: None,
            shortcut_focus: cx.focus_handle(),
            navigation_focus: navigation_focus::NavigationFocus::new(cx),
            unfocused: cx.focus_handle(),
            activation_sub: None,
            clock: ClockRedraw::default(),
            _state_observation: observation,
            _composer_events: composer_events,
            _transcript_events: transcript_events,
            _transcript_invalidation: transcript_invalidation,
        };
        this.push_connect_identity(cx);
        this
    }

    fn push_connect_identity(&self, cx: &mut Context<Self>) {
        #[cfg(test)]
        let _ = cx;
        #[cfg(not(test))]
        {
            let state = self.state.clone();
            let name = crate::profile::display_name(self.settings.profile_name.as_deref());
            let accent = crate::settings::connect::accent_hex(Theme::of(cx).accent);
            cx.spawn(async move |_this, cx| {
                for _ in 0..40 {
                    let engine = cx.update(|cx| state.read(cx).engine().cloned());
                    if let Some(engine) = engine {
                        let _ = engine
                            .client()
                            .call(
                                methods::SET_CONNECT_DISPLAY_NAME,
                                serde_json::json!({ "name": name }),
                            )
                            .await;
                        let _ = engine
                            .client()
                            .call(
                                methods::SET_CONNECT_ACCENT,
                                serde_json::json!({ "accent": accent }),
                            )
                            .await;
                        return;
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(500))
                        .await;
                }
            })
            .detach();
        }
    }

    pub fn receive_appshot(
        &mut self,
        appshot: crate::appshots::CapturedAppshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::appshots::AppshotDestination;

        let selected = self.state.read(cx).selected_chat.clone();
        let target = match self.settings.appshot_destination {
            AppshotDestination::Automatic if selected.is_some() => selected,
            AppshotDestination::LastSession if selected.is_some() => selected,
            AppshotDestination::LastSession => self
                .last_appshot_chat
                .clone()
                .filter(|id| self.state.read(cx).chats.iter().any(|chat| &chat.id == id)),
            AppshotDestination::Automatic | AppshotDestination::NewSession => None,
        };
        if let Some(chat_id) = &target {
            self.open_chat(chat_id.clone(), cx);
        } else if self.settings.appshot_destination == AppshotDestination::NewSession
            || self.state.read(cx).selected_chat.is_some()
        {
            self.open_new_session(None, cx);
        } else {
            self.set_route(Route::Chat, cx);
        }
        let key = target.unwrap_or_default();
        self.composer.update(cx, |composer, cx| {
            composer.stage_appshot_for(key, appshot, cx)
        });
        window.focus(&self.composer.focus_handle(cx), cx);
        cx.notify();
    }

    pub fn show_appshot_error(
        &mut self,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_route(Route::Chat, cx);
        self.composer
            .update(cx, |composer, cx| composer.show_appshot_error(message, cx));
        window.focus(&self.composer.focus_handle(cx), cx);
        cx.notify();
    }

    fn begin_splash_fade(&mut self, cx: &mut Context<Self>) {
        self.splash = SplashPhase::FadingOut;
        self.splash_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(SPLASH_OUT.total() + Duration::from_millis(30))
                .await;
            this.update(cx, |shell, cx| {
                shell.splash = SplashPhase::Gone;
                cx.notify();
            })
            .ok();
        }));
    }

    fn tick_splash(&mut self, window: &mut Window, cx: &mut Context<Self>, content_settled: bool) {
        if self.splash != SplashPhase::Visible
            || !splash_can_leave(&self.state.read(cx).connection, content_settled)
        {
            return;
        }
        cx.on_next_frame(window, |shell, _, cx| {
            if shell.splash == SplashPhase::Visible {
                shell.begin_splash_fade(cx);
                cx.notify();
            }
        });
    }

    fn on_state_changed(&mut self, state: &Entity<AppState>, cx: &mut Context<Self>) {
        if self.voice.read(cx).chat_id.is_some()
            && state
                .read(cx)
                .engine()
                .is_none_or(|engine| !self.voice.read(cx).belongs_to(engine))
        {
            self.voice.update(cx, |voice, cx| voice.cancel(cx));
        }
        self.prune_file_explorers(cx);
        self.refresh_harness_update_watch(cx);
        self.sync_search_warm(cx);
        if state.read(cx).engine().is_none() {
            self.side_chats.clear();
        }
        if let Some(notice) = state.update(cx, |state, _| state.take_deep_link_notice()) {
            self.show_notice(crate::toast::ToastKind::Info, notice, cx);
        }

        if self.debug_dialog.as_deref() == Some("add-space") && state.read(cx).engine().is_some() {
            self.debug_dialog = None;
            self.open_add_space(cx);
        }

        if let Some(which) = self.debug_dialog.clone()
            && let Some(first) = state.read(cx).chats.first().map(|c| c.id.clone())
        {
            self.debug_dialog = None;
            match which.as_str() {
                "rename" => self.open_rename_chat(first, cx),
                "delete" => {
                    self.delete_confirm = Some(first);
                }
                _ => {}
            }
        }

        if let Some(spec) = self.debug_upload.clone()
            && let Some(chat_id) = state.read(cx).selected_chat.clone()
        {
            self.debug_upload = None;
            if let Some((pct, img_path)) = spec.split_once(':')
                && let Ok(pct) = pct.parse::<u64>()
                && let Ok(att) = crate::attachments::stage_file(std::path::Path::new(img_path))
            {
                let pending_path = format!("pending/{}/{}", att.id, att.name);
                let device_ids: Vec<String> = {
                    let s = state.read(cx);
                    s.selected_chat_row()
                        .map(|c| c.device_id.clone())
                        .into_iter()
                        .chain(s.local_device_id.clone())
                        .chain(Some("local".to_string()))
                        .collect()
                };
                for device_id in &device_ids {
                    crate::attachments::seed_staged(device_id, &pending_path, &att);
                }
                let text = crate::attachments::with_attachments(
                    "Here is the screenshot of the bug.",
                    std::slice::from_ref(&pending_path),
                );
                let echo = space_doc::SessionMessageEntry {
                    id: "demo-upload-echo".into(),
                    role: space_doc::MessageRole::User,
                    parts: vec![space_doc::MessagePart::Text {
                        id: "t0".into(),
                        text,
                    }],
                    created_at: chrono::Utc::now().timestamp_millis(),
                    device_id: "local".into(),
                    status: None,
                    continuation_of: None,
                    duration_ms: None,
                };
                state.update(cx, |s, cx| {
                    s.push_echo(&chat_id, echo);
                    s.begin_upload_progress(
                        100,
                        std::sync::Arc::new(std::sync::atomic::AtomicU64::new(pct)),
                    );
                    cx.notify();
                });
            }
        }

        {
            let now = Utc::now();
            type Ping = (
                String,
                crate::sound::SessionNotificationState,
                bool,
                Option<String>,
                bool,
            );
            let (sessions, taskbar_progress) = {
                let state = state.read(cx);
                let sessions: Vec<Ping> = state
                    .sessions
                    .iter()
                    .map(|s| {
                        let status = crate::sound::SessionNotificationState::new(s, now);
                        let send_pending = state.send_pending(&s.chat_id, now);
                        let chat = state.chats.iter().find(|c| c.id == s.chat_id);
                        let title = chat.and_then(|c| c.title.clone());
                        let notify = chat.is_some_and(|c| c.is_top_level());
                        (s.chat_id.clone(), status, send_pending, title, notify)
                    })
                    .collect();

                let progress = crate::taskbar::progress_from_sessions(&state.sessions, now);
                (sessions, progress)
            };

            let app_focused = cx.active_window().is_some();

            let engine_posts = state.read(cx).engine_posts_banners();
            for (chat_id, status, send_pending, title, notify) in sessions {
                let prev = self.sound_prev.insert(chat_id.clone(), status.clone());

                if notify
                    && let Some(prev) = prev
                    && let Some(sound) = status
                        .ping_since(&prev, send_pending)
                        .map(crate::sound::Sound::from)
                {
                    if self.settings.session_sound_enabled(sound) {
                        let should_play = sound != crate::sound::Sound::Attention
                            || self
                                .attention_sound_gate
                                .should_play(std::time::Instant::now());
                        if should_play {
                            crate::sound::play(sound);
                        }
                    }
                    if !engine_posts
                        && self.settings.notifications_enabled
                        && !(self.settings.notifications_background_only && app_focused)
                    {
                        let title = title.unwrap_or_else(|| "New session".into());
                        let body = match sound {
                            crate::sound::Sound::Done => "Run finished",
                            crate::sound::Sound::Request => "Waiting on your input",
                            crate::sound::Sound::Attention => "Run failed",
                        };
                        crate::notify::post(&title, body, Some(&chat_id));
                    }
                }
            }

            cx.defer(move |cx| {
                for handle in cx.windows() {
                    let _ = handle.downcast::<Shell>().map(|window| {
                        window.update(cx, |_, window, _| {
                            crate::taskbar::set(window, taskbar_progress);
                        })
                    });
                }
            });
        }

        let has_unseen_harness_update = {
            let state = state.read(cx);
            let device = state.local_device_id.as_deref().unwrap_or("local");
            for status in &state.harness_updates {
                if matches!(
                    status.phase,
                    space_proto::HarnessUpdatePhase::Current
                        | space_proto::HarnessUpdatePhase::Updated
                ) {
                    self.harness_update_seen.remove(
                        &harness_updates::versionless_notification_key(device, status.harness),
                    );
                }
            }
            state.harness_updates.iter().any(|status| {
                harness_updates::notification_key(device, status)
                    .is_some_and(|key| !self.harness_update_seen.contains(&key))
            })
        };
        if has_unseen_harness_update && self.harness_update_banner_task.is_none() {
            self.harness_update_banner_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                this.update(cx, |this, cx| {
                    this.harness_update_banner_task = None;
                    let new: Vec<String> = {
                        let state = this.state.read(cx);
                        let device = state.local_device_id.as_deref().unwrap_or("local");
                        state
                            .harness_updates
                            .iter()
                            .filter_map(|status| harness_updates::notification_key(device, status))
                            .filter(|key| !this.harness_update_seen.contains(key))
                            .collect()
                    };
                    if new.is_empty() {
                        return;
                    }
                    let count = new.len();
                    for key in &new {
                        this.harness_update_seen.insert(key.clone());
                    }
                    let focused = cx.active_window().is_some();
                    if !this.state.read(cx).engine_posts_banners()
                        && this.settings.notifications_enabled
                        && this.settings.agent_update_notifications
                        && !(this.settings.notifications_background_only && focused)
                    {
                        let body = if count == 1 {
                            "A coding agent update is ready"
                        } else {
                            "Coding agent updates are ready"
                        };
                        crate::notify::post(
                            &format!(
                                "{count} agent update{} available",
                                if count == 1 { "" } else { "s" }
                            ),
                            body,
                            Some(crate::notify::AGENT_UPDATES_TARGET),
                        );
                    }
                })
                .ok();
            }));
        }

        if state.read(cx).no_project
            && state.read(cx).selected_chat.is_none()
            && self.settings.space_filter.take().is_some()
        {
            self.schedule_save(cx);
        }

        if !self.space_boot_applied && !state.read(cx).spaces.is_empty() {
            self.space_boot_applied = true;
            if state.read(cx).selected_chat.is_none() {
                let exists = |id: &String| state.read(cx).space_row(id).is_some();
                let filter = self.settings.space_filter.clone().filter(&exists);
                let target = match filter {
                    Some(filter) => Some(filter),
                    None if !state.read(cx).no_project => {
                        crate::settings::composer::ComposerDefaults::load(&self.data_dir)
                            .project
                            .filter(&exists)
                            .or_else(|| self.settings.last_space_id.clone().filter(&exists))
                    }
                    None => None,
                };
                if target.is_some() {
                    state.update(cx, |s, cx| s.select_space(target, cx));
                }
            }
        }

        {
            let selected_space = state.read(cx).selected_space.clone();
            if selected_space != self.settings.last_space_id && selected_space.is_some() {
                self.settings.last_space_id = selected_space;
                self.schedule_save(cx);
            }
        }

        self.boot_select_chat(cx);

        if let Some(filter) = self.settings.space_filter.clone()
            && state.read(cx).space_row(&filter).is_none()
        {
            self.settings.space_filter = None;
            self.schedule_save(cx);
        }
        self.reconcile_sidebar_pins(cx);
        if !self.pinned_session_drag_is_valid(cx) {
            self.cancel_pinned_session_drag(cx);
        }

        let selected = state.read(cx).selected_chat.clone().unwrap_or_default();
        if !selected.is_empty() {
            self.last_appshot_chat = Some(selected.clone());
        }
        if selected != self.active_chat {
            self.suspend_file_images(cx);
            if !self.active_chat.is_empty() {
                let expanded = self.right_pane_expanded;
                self.panels
                    .update(&self.active_chat, |panels| panels.right_expanded = expanded);
            }

            self.session_info_snap = !self.active_chat.is_empty() && !selected.is_empty();
            self.active_chat = selected;

            if matches!(self.route, Route::Chat) {
                let entry = NavEntry::Chat(self.active_chat.clone());
                if self.nav.len() == 1 && *self.nav.current() == NavEntry::Chat(String::new()) {
                    self.nav.replace(entry);
                } else {
                    self.nav.push(entry);
                }
            }
            self.clear_panel_transitions();
            self.terminal_tween = None;
            self.fit_exits = [None; 3];
            let key = self.panel_key(cx);

            let panels = if self.active_chat.is_empty() {
                self.panels.update(&key, |panels| {
                    panels.terminal_open = false;
                });
                self.panels.get(&key)
            } else {
                self.panels.get(&key)
            };
            self.right_pane_expanded =
                !self.active_chat.is_empty() && panels.changes_open && panels.right_expanded;
            if let Some(panel) = self.terminal.clone() {
                panel.update(cx, |panel, cx| panel.set_open(panels.terminal_open, cx));
            }
            if panels.changes_open
                && let RightSurface::Diff(id) = self.resolved_right_active(cx)
                && let Some(changes) = self.diffs.get(&id).cloned()
            {
                changes.update(cx, |changes, cx| changes.ensure_content(cx));
            }
        }
        match state.read(cx).connection {
            ConnectionStatus::Ready | ConnectionStatus::Connecting => {}

            ConnectionStatus::Failed(_) => self.splash = SplashPhase::Gone,
        }
    }

    fn sidebar_target(&self) -> f32 {
        let fit = self.horizontal_fit();
        if self.settings.sidebar_collapsed || !fit.sidebar {
            0.0
        } else {
            fit.sidebar_limit
        }
    }

    fn space_git_detected(&self, cx: &App) -> bool {
        self.state.read(cx).selected_space_git()
    }

    fn panel_key(&self, cx: &App) -> String {
        if self.active_chat.is_empty() {
            crate::state::canvas_panel_key(self.state.read(cx).selected_space.as_deref())
        } else {
            self.active_chat.clone()
        }
    }

    fn right_pane_open(&self, cx: &App) -> bool {
        !self.active_chat.is_empty() && self.panels.get(&self.panel_key(cx)).changes_open
    }

    fn right_pane_shown(&self, cx: &App) -> bool {
        self.right_pane_open(cx) && self.horizontal_fit().right
    }

    fn terminal_open(&self, cx: &App) -> bool {
        self.panels.get(&self.panel_key(cx)).terminal_open
    }

    fn right_target(&self, cx: &App) -> f32 {
        self.right_target_for_columns(cx, self.sidebar_now(), self.files_reserved_width(cx))
    }

    fn right_settled_target(&self, cx: &App) -> f32 {
        self.right_target_for_columns(cx, self.sidebar_target(), self.files_settled_width(cx))
    }

    fn right_target_for_columns(&self, cx: &App, sidebar: f32, files: f32) -> f32 {
        if !self.right_pane_shown(cx) {
            0.0
        } else {
            if self.right_pane_expanded {
                right_pane_takeover_width(self.viewport_width - files, sidebar)
            } else {
                self.settings.right_pane_width.min(right_pane_max_width(
                    self.viewport_width - files,
                    sidebar,
                    CHAT_PANEL_MIN,
                ))
            }
        }
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        if !self.settings.sidebar_collapsed
            && self.promote_hidden_panel(AuxiliaryPanel::Sidebar, cx)
        {
            return;
        }
        let from = self.sidebar_now();
        let before = self.painted_panels(cx);
        self.session_hover_card.dismiss();
        self.sidebar_edge_bounce = None;
        self.sidebar_resize_edge = None;
        self.pane_resize_active = None;
        self.pane_resize_dragging = None;
        self.settings.sidebar_collapsed = !self.settings.sidebar_collapsed;

        if !self.settings.sidebar_collapsed {
            self.record_panel_open(AuxiliaryPanel::Sidebar, &self.panel_key(cx));
        }
        self.sidebar_tween = Some(self.panel_tween(from, self.sidebar_target()));
        self.schedule_save(cx);
        self.resplit_panels(before, None, cx);
        cx.notify();
    }

    fn toggle_right_pane(&mut self, cx: &mut Context<Self>) {
        if self.right_pane_open(cx) && self.promote_hidden_panel(AuxiliaryPanel::Right, cx) {
            return;
        }
        self.set_surfaces_open(!self.right_pane_open(cx), cx);
    }

    fn collapse_surfaces_if_empty(&mut self, panel_key: &str, cx: &mut Context<Self>) {
        if panel_key == self.panel_key(cx)
            && self.right_tabs.get(panel_key).is_none_or(Vec::is_empty)
        {
            self.set_surfaces_open(false, cx);
        }
    }

    fn set_surfaces_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.active_chat.is_empty() {
            return;
        }
        if self.right_pane_open(cx) == open {
            if open {
                self.promote_hidden_panel(AuxiliaryPanel::Right, cx);
            }
            return;
        }

        let before = self.painted_panels(cx);
        let from = before.right;
        let content_from = before.right_content;
        self.right_edge_bounce = None;
        self.right_resize_edge = None;
        self.finish_pane_resize(PaneResizeKind::Right);
        let sidebar_now = self.sidebar_now();
        let from_main = self.main_content_width(self.main_target_width(from, cx), cx);
        let was_expanded = self.right_pane_expanded || self.tween_active(self.main_takeover_tween);
        let key = self.panel_key(cx);
        if open {
            self.record_panel_open(AuxiliaryPanel::Right, &key);

            self.right_images_suspended = false;
        } else {
            self.right_pane_expanded = false;
        }
        self.panels.update(&key, |p| p.changes_open = open);
        self.resplit_panels(before, Some(AuxiliaryPanel::Right), cx);
        let to = self.right_settled_target(cx);
        let pane = self.panel_tween(from, to);
        self.right_tween = Some(pane);
        let (content_start, content_end) = panel_content_tween(content_from, from, to);
        self.right_content_tween = Some(WidthTween {
            from: content_start,
            to: content_end,
            ..pane
        });

        self.main_takeover_tween = was_expanded.then(|| WidthTween {
            from: from_main,
            to: conversation_width(
                self.viewport_width - self.files_reserved_width(cx),
                sidebar_now,
                to,
            ),
            ..pane
        });
        if open
            && let RightSurface::Diff(id) = self.resolved_right_active(cx)
            && let Some(changes) = self.diffs.get(&id).cloned()
        {
            changes.update(cx, |changes, cx| changes.ensure_content(cx));
        }
        cx.notify();
    }

    fn right_terminal_panel(&mut self, cx: &mut Context<Self>) -> Entity<TerminalPanel> {
        if let Some(terminal) = &self.right_terminal {
            return terminal.clone();
        }
        let terminal = cx.new(|cx| TerminalPanel::new_embedded(self.state.clone(), cx));
        self.right_terminal = Some(terminal.clone());
        terminal
    }

    fn right_surface_rows(
        &self,
        cx: &App,
    ) -> Vec<(RightSurface, SharedString, bool, Option<SharedString>)> {
        let key = self.panel_key(cx);
        let stored: &[RightSurface] = self
            .right_tabs
            .get(&key)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        let terminals: Vec<(u64, SharedString, bool)> = self
            .right_terminal
            .as_ref()
            .map(|t| t.read(cx).tab_summaries(cx))
            .unwrap_or_default();
        stored
            .iter()
            .filter_map(|surface| match surface {
                RightSurface::File(id) => self.file_surfaces.get(id).map(|file| {
                    let path = self.file_surface_paths.get(id);
                    let title = path
                        .map(|path| workspace_file_title(path))
                        .unwrap_or_else(|| SharedString::from("File"));
                    (
                        *surface,
                        title,
                        file.read(cx).has_unsaved_changes(),
                        path.cloned().map(Into::into),
                    )
                }),
                RightSurface::Diff(id) => self
                    .diffs
                    .get(id)
                    .map(|changes| (*surface, changes.read(cx).tab_title(), false, None)),
                RightSurface::Terminal(tab) => terminals
                    .iter()
                    .find(|(k, _, _)| k == tab)
                    .map(|(_, title, _)| (*surface, title.clone(), false, None)),
                RightSurface::SideChat(id) => self.side_chats.get(id).map(|tab| {
                    let title = tab
                        .state
                        .read(cx)
                        .selected_chat_row()
                        .and_then(|c| c.title.clone())
                        .unwrap_or_else(|| "Side chat".into());
                    (*surface, title.into(), false, None)
                }),
                RightSurface::Subagent(id) => self
                    .subagent_tabs
                    .get(id)
                    .map(|tab| (*surface, tab.title.clone(), false, None)),
                RightSurface::Browser(id) => self.browsers.get(id).map(|browser| {
                    let browser = browser.read(cx);
                    (
                        *surface,
                        browser.title(),
                        false,
                        browser.page.url.clone().map(Into::into),
                    )
                }),
                RightSurface::PullRequest(id) => self
                    .chat_pull_request_title(*id, cx)
                    .map(|(title, detail)| (*surface, title, false, Some(detail))),
                RightSurface::Picker => None,
            })
            .collect()
    }

    fn attach_workspace_drag(
        &mut self,
        payload: &WorkspacePathDrag,
        composer: &Entity<Composer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(origin) = &payload.origin else {
            return;
        };
        let current = crate::files::client::FilesRequestContext::for_chat(
            self.state.read(cx),
            &self.panel_key(cx),
        );
        if current.as_ref() != Some(&origin.context) || !matches!(self.route, Route::Chat) {
            return;
        }
        let valid = self
            .files
            .values()
            .chain(self.file_surfaces.values())
            .any(|files| {
                files.entity_id() == origin.surface_id && files.read(cx).accepts_origin(origin, cx)
            });
        if valid {
            composer.update(cx, |composer, cx| {
                for item in payload.items() {
                    composer.add_workspace_path(&item.path, item.is_directory, window, cx)
                }
            });
        }
    }

    fn workspace_path_for_surface(
        &self,
        surface: RightSurface,
        cx: &App,
    ) -> Option<WorkspacePathDrag> {
        let path = match surface {
            RightSurface::File(id) => self.file_surface_paths.get(&id)?.clone(),
            RightSurface::Picker
            | RightSurface::Diff(_)
            | RightSurface::Terminal(_)
            | RightSurface::SideChat(_)
            | RightSurface::Subagent(_)
            | RightSurface::Browser(_)
            | RightSurface::PullRequest(_) => {
                return None;
            }
        };
        let RightSurface::File(id) = surface else {
            return None;
        };
        let origin = self.file_surfaces.get(&id)?.read(cx).interaction_origin(cx);
        Some(WorkspacePathDrag::new(path, false).with_origin(
            origin,
            crate::files::WorkspacePathSource::FileTab,
            None,
        ))
    }

    fn reorder_right_tabs(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        let key = self.panel_key(cx);
        if let Some(tabs) = self.right_tabs.get_mut(&key)
            && from < tabs.len()
            && to < tabs.len()
            && from != to
        {
            let surface = tabs.remove(from);
            tabs.insert(to, surface);
            cx.notify();
        }
    }

    fn update_right_tab_drag_over(&mut self, from: usize, over: usize, cx: &mut Context<Self>) {
        match &mut self.right_tab_drag {
            Some(drag) if drag.over != over => {
                drag.prev_over = drag.over;
                drag.over = over;
                drag.epoch += 1;
                cx.notify();
            }
            Some(_) => {}
            None => {
                self.right_tab_drag = Some(RightTabDragState {
                    from,
                    over,
                    epoch: 0,
                    prev_over: from,
                });
                cx.notify();
            }
        }
    }

    fn resolved_right_active(&self, cx: &App) -> RightSurface {
        let picked = self.panels.get(&self.panel_key(cx)).right_active;
        let rows = self.right_surface_rows(cx);
        let exists = match picked {
            RightSurface::Picker => true,
            surface => rows.iter().any(|(s, _, _, _)| *s == surface),
        };
        if exists {
            picked
        } else {
            self.panels.right_surface_fallback(
                &self.panel_key(cx),
                rows.iter().map(|(surface, _, _, _)| *surface),
            )
        }
    }

    fn suspend_file_images(&mut self, cx: &mut Context<Self>) {
        for files in self.files.values().chain(self.file_surfaces.values()) {
            files.update(cx, |files, cx| files.suspend_images(cx));
        }
    }

    fn suspend_hidden_right_images(&mut self, cx: &mut Context<Self>) {
        let painting = matches!(self.route, Route::Chat)
            && ((self.horizontal_fit().right
                && (self.right_pane_open(cx) || self.tween_active(self.right_tween)))
                || self.fit_exit_width(1).is_some());
        if painting {
            self.right_images_suspended = false;
        } else if !self.right_images_suspended {
            self.suspend_file_images(cx);
            self.right_images_suspended = true;
        }
    }

    fn set_right_active(&mut self, surface: RightSurface, cx: &mut Context<Self>) {
        if let RightSurface::Subagent(id) = surface
            && let Some(tab) = self.subagent_tabs.get(&id)
        {
            let doc_id = tab.doc_id.clone();
            self.state
                .update(cx, |state, cx| state.focus_subagent_sync(&doc_id, cx));
        }
        if self.resolved_right_active(cx) != surface {
            self.suspend_file_images(cx);
        }
        let key = self.panel_key(cx);
        self.panels.update(&key, |p| p.right_active = surface);
        match surface {
            RightSurface::File(id) => {
                if let Some(file) = self.file_surfaces.get(&id).cloned() {
                    file.update(cx, |file, cx| file.ensure_loaded(cx));
                    if let Some(path) = self.file_surface_paths.get(&id).cloned() {
                        let chat_id = file.read(cx).chat_id().to_owned();
                        self.note_recent_file(&chat_id, &path);
                    }
                }
            }
            RightSurface::Terminal(tab) => {
                let panel = self.right_terminal_panel(cx);
                self.composer
                    .update(cx, |composer, _| composer.focus_pending = false);
                panel.update(cx, |panel, cx| {
                    panel.select_tab_by_key(tab, cx);
                    panel.request_focus(cx);
                });
            }
            RightSurface::Diff(id) => {
                if let Some(changes) = self.diffs.get(&id).cloned() {
                    changes.update(cx, |changes, cx| changes.ensure_content(cx));
                }
            }

            RightSurface::SideChat(id) => {
                if let Some(tab) = self.side_chats.get(&id) {
                    tab.composer.update(cx, |composer, cx| {
                        composer.focus_pending = true;
                        cx.notify();
                    });
                }
            }
            RightSurface::Subagent(_) | RightSurface::Browser(_) | RightSurface::PullRequest(_) => {
            }
            RightSurface::Picker => {}
        }
        self.sync_explorer_selection(cx);
        cx.notify();
    }

    fn focus_right_file_editor(
        &mut self,
        surface: RightSurface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let RightSurface::Browser(id) = surface {
            if let Some(browser) = self.browsers.get(&id).cloned() {
                browser.update(cx, |browser, cx| browser.focus_address(window, cx));
            }
            return;
        }
        let files = match surface {
            RightSurface::File(id) => self.file_surfaces.get(&id).cloned(),
            _ => None,
        };
        if let Some(files) = files {
            files.update(cx, |files, cx| {
                files.focus_editor(window, cx);
            });
        }
    }

    fn set_files_word_wrap(
        &mut self,
        word_wrap: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.files_word_wrap = word_wrap;
        if let Some(page) = self.files_settings_page.clone() {
            page.update(cx, |page, cx| page.set_word_wrap(word_wrap, cx));
        }
        let surfaces = self.file_surfaces.values().cloned().collect::<Vec<_>>();
        for surface in surfaces {
            surface.update(cx, |surface, cx| {
                surface.set_word_wrap(word_wrap, window, cx)
            });
        }
        self.schedule_save(cx);
        cx.notify();
    }

    pub(crate) fn set_code_font_size(&mut self, code_font_size: f32, cx: &mut Context<Self>) {
        let surfaces = self
            .files
            .values()
            .chain(self.file_surfaces.values())
            .cloned()
            .collect::<Vec<_>>();
        for surface in surfaces {
            surface.update(cx, |surface, cx| {
                surface.set_editor_font_size(code_font_size, cx)
            });
        }
        cx.notify();
    }

    fn set_files_show_all(&mut self, show_all_files: bool, cx: &mut Context<Self>) {
        self.settings.files_show_all = show_all_files;
        if let Some(page) = self.files_settings_page.clone() {
            page.update(cx, |page, cx| page.set_show_all_files(show_all_files, cx));
        }
        let surfaces = self
            .file_surfaces
            .values()
            .chain(self.files.values())
            .cloned()
            .collect::<Vec<_>>();
        for surface in surfaces {
            surface.update(cx, |surface, cx| {
                surface.set_show_all_files(show_all_files, cx)
            });
        }
        self.schedule_save(cx);
        cx.notify();
    }

    fn session_links(
        source_session: Option<String>,
        cx: &Context<Self>,
    ) -> crate::markdown::render::LinkUi {
        let shell = cx.weak_entity();
        crate::markdown::render::LinkUi {
            source_session,
            source_local: false,
            file_roots: None,
            handler: std::rc::Rc::new(move |activation, window, cx| {
                shell
                    .update(cx, |shell, cx| {
                        shell.activate_session_link(activation, window, cx)
                    })
                    .unwrap_or(crate::markdown::render::LinkOutcome::Rejected)
            }),
        }
    }

    fn side_chat_open_here(&self, chat_id: &str, cx: &App) -> bool {
        self.right_tabs
            .get(&self.panel_key(cx))
            .is_some_and(|tabs| {
                tabs.iter().any(|tab| match tab {
                    RightSurface::SideChat(id) => self.side_chats.get(id).is_some_and(|side| {
                        side.state.read(cx).selected_chat.as_deref() == Some(chat_id)
                    }),
                    _ => false,
                })
            })
    }

    fn activate_session_link(
        &mut self,
        activation: &crate::markdown::render::LinkActivation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> crate::markdown::render::LinkOutcome {
        use crate::markdown::render::{LinkAction, LinkOutcome};
        use crate::settings::PullRequestDestination;
        let Some(source) = activation.source_session.clone() else {
            return LinkOutcome::Rejected;
        };
        let from_main = !self.active_chat.is_empty()
            && source == self.active_chat
            && self.state.read(cx).selected_chat.as_deref() == Some(self.active_chat.as_str());
        if !from_main && !self.side_chat_open_here(&source, cx) {
            return LinkOutcome::Rejected;
        }
        if activation.target.navigation.is_err() {
            return if matches!(
                activation.action,
                LinkAction::Primary | LinkAction::Internal
            ) && self.open_workspace_file_link(
                &source,
                &activation.target.original,
                window,
                cx,
            ) {
                LinkOutcome::Internal
            } else {
                LinkOutcome::Rejected
            };
        }
        let settings = crate::settings::current(cx);
        let pull_request = activation
            .target
            .navigation
            .as_deref()
            .ok()
            .and_then(crate::pull_request_detail::pull_request_link);
        let mut resolved = activation.clone();
        if resolved.action == LinkAction::Primary {
            resolved.action = if settings.open_web_links_in_space
                && !(pull_request.is_some()
                    && settings.pull_request_destination == PullRequestDestination::External)
            {
                LinkAction::Internal
            } else {
                LinkAction::External
            };
        }

        if resolved.action == LinkAction::Internal
            && settings.pull_request_destination == PullRequestDestination::Native
            && self.chat_pull_requests_available()
            && let Some(url) = pull_request
        {
            let target = self.chat_pull_request_device(None, cx);
            self.open_chat_pull_request(url, target, window, cx);
            return LinkOutcome::Internal;
        }
        let outcome =
            resolved.web_outcome(cfg!(any(target_os = "macos", target_os = "linux", windows)));
        if outcome == LinkOutcome::Internal {
            self.set_surfaces_open(true, cx);
            self.add_browser_surface(activation.target.navigation.clone().ok(), window, cx);
        }
        outcome
    }

    fn sync_browser_profile(&mut self, cx: &mut Context<Self>) {
        let browser_profile = {
            let state = self.state.read(cx);
            crate::browser::profile::BrowserProfile::for_workspace(
                &self.data_dir,
                state.workspace_scope,
                state.local_device_id.as_deref(),
            )
        };
        if browser_profile != self.browser_profile {
            for browser in self.browsers.values() {
                browser.update(cx, |browser, cx| browser.close(cx));
            }
            self.browsers.clear();
            self.browser_subs.clear();
            self.browser_context = browser_profile
                .clone()
                .map(crate::browser::BrowserContext::for_profile)
                .unwrap_or_default();
            self.pull_request_cache = Default::default();
            self.pull_requests_page = None;
            self.reset_pull_request_pane();

            self.chat_pull_requests.clear();
            self.browser_profile = browser_profile;
        }
    }

    fn add_browser_surface(
        &mut self,
        url: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_chat.is_empty() {
            return;
        }
        self.sync_browser_profile(cx);
        let key = self.panel_key(cx);
        let remote = {
            let state = self.state.read(cx);
            state.selected_chat_row().is_some_and(|chat| {
                Some(chat.device_id.as_str()) != state.local_device_id.as_deref()
            })
        };
        self.browser_seq += 1;
        let id = self.browser_seq;
        let browser = cx.new(|cx| {
            crate::browser::BrowserSurface::new(self.browser_context.clone(), remote, window, cx)
        });
        if let Some(handle) = self.state.read(cx).engine().cloned() {
            let chat_id = self.active_chat.clone();
            browser.update(cx, |browser, cx| {
                browser.watch_previews(handle, chat_id, cx)
            });
        }
        let owner = key.clone();
        let sub = cx.subscribe_in(
            &browser,
            window,
            move |this, _, event, window, cx| match event {
                crate::browser::BrowserEvent::Changed => cx.notify(),
                crate::browser::BrowserEvent::NewTab(url) => {
                    if this.panel_key(cx) == owner
                        && this.resolved_right_active(cx) == RightSurface::Browser(id)
                    {
                        this.add_browser_surface(url.clone(), window, cx);
                    }
                }
                crate::browser::BrowserEvent::Close => {
                    this.close_right_surface(RightSurface::Browser(id), window, cx)
                }
                crate::browser::BrowserEvent::Annotation {
                    annotation,
                    marker,
                    last,
                } => {
                    if this.panel_key(cx) == owner {
                        let annotation = annotation.clone();
                        let last = *last;
                        if last && let Some(browser) = this.browsers.get(&id) {
                            browser.read(cx).release_keyboard();
                        }
                        let number = this.composer.update(cx, |composer, cx| {
                            composer.add_browser_annotation(annotation, last, window, cx)
                        });
                        if let (Some(number), Some(browser)) = (number, this.browsers.get(&id)) {
                            browser.read(cx).label_marker(*marker, number);
                        }
                    }
                }
            },
        );
        self.browsers.insert(id, browser.clone());
        self.browser_subs.insert(id, sub);
        self.right_tabs
            .entry(key)
            .or_default()
            .push(RightSurface::Browser(id));
        self.set_right_active(RightSurface::Browser(id), cx);
        browser.update(cx, |browser, cx| {
            if let Some(url) = url {
                browser.navigate(&url, window, cx);
            } else {
                browser.focus_address(window, cx);
            }
        });
    }

    fn add_diff_surface(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let changes = cx.new(|cx| Changes::new(self.state.clone(), cx));
        self.register_diff_surface(changes, window, cx);
    }

    fn add_branch_diff_surface(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_chat.is_empty() {
            return;
        }
        self.set_surfaces_open(true, cx);
        let changes = cx.new(|cx| Changes::for_branch(self.state.clone(), cx));
        self.register_diff_surface(changes, window, cx);
    }

    fn add_file_surface(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let owner = (self.active_chat.clone(), self.state.clone());
        self.add_file_surface_at(owner, path, None, window, cx);
    }

    fn link_owner(&self, chat_id: &str, cx: &App) -> Option<(String, Entity<AppState>)> {
        if chat_id == self.active_chat {
            return Some((chat_id.to_owned(), self.state.clone()));
        }
        self.side_chats
            .values()
            .find(|side| side.state.read(cx).selected_chat.as_deref() == Some(chat_id))
            .map(|side| (chat_id.to_owned(), side.state.clone()))
    }

    fn add_file_surface_at(
        &mut self,
        owner: (String, Entity<AppState>),
        path: String,
        location: Option<(u32, Option<FileColumn>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_chat.is_empty() || owner.0.is_empty() {
            return;
        }
        let (owner_chat, owner_state) = owner;
        self.set_surfaces_open(true, cx);
        let panel_key = self.panel_key(cx);
        let lookup = (panel_key.clone(), owner_chat.clone(), path.clone());
        if let Some(id) = self.file_surface_keys.get(&lookup).copied() {
            let surface = RightSurface::File(id);
            self.set_right_active(surface, cx);
            if let Some((line, column)) = location
                && let Some(file) = self.file_surfaces.get(&id).cloned()
            {
                file.update(cx, |file, cx| file.navigate_to_line(line, column, cx));
            }
            self.focus_right_file_editor(surface, window, cx);
            return;
        }

        self.file_surface_seq += 1;
        let id = self.file_surface_seq;
        let file = cx.new(|cx| {
            FilesSurface::new_editor(
                owner_state.clone(),
                owner_chat.clone(),
                path.clone(),
                self.settings.files_autosave_enabled,
                self.settings.files_autosave_delay_ms,
                crate::typography::code_font_size(cx),
                self.settings.files_word_wrap,
                self.settings.files_show_all,
                cx,
            )
        });
        let event_panel_key = panel_key.clone();
        let sub = cx.subscribe_in(
            &file,
            window,
            move |this: &mut Self, source, event, window, cx| {
                if matches!(event, FilesEvent::OpenFile(_) | FilesEvent::RevealFile(_))
                    && !this.accepts_file_navigation(&event_panel_key, &source, cx)
                {
                    return;
                }
                match event {
                    FilesEvent::HoldMutation { origin, paths } => {
                        let surfaces = this
                            .files
                            .values()
                            .chain(this.file_surfaces.values())
                            .filter(|s| s.read(cx).shares_workspace(origin))
                            .cloned()
                            .collect::<Vec<_>>();
                        for surface in surfaces {
                            surface.update(cx, |files, cx| files.hold_mutation(paths.clone(), cx));
                        }
                    }
                    FilesEvent::AddToChat {
                        path,
                        is_directory,
                        origin,
                    } => {
                        let payload = WorkspacePathDrag::new(path.clone(), *is_directory)
                            .with_origin(
                                Some(origin.clone()),
                                crate::files::WorkspacePathSource::Tree,
                                None,
                            );
                        let composer = this.composer.clone();
                        this.attach_workspace_drag(&payload, &composer, window, cx);
                    }
                    FilesEvent::Mutate(intent) => {
                        this.start_file_mutation(source.clone(), intent.clone(), cx)
                    }
                    FilesEvent::MutateMany(intents) => {
                        this.start_file_mutations(source.clone(), intents.clone(), cx)
                    }

                    FilesEvent::OpenFile(path) => {
                        let owner = (source.read(cx).chat_id().to_owned(), owner_state.clone());
                        this.add_file_surface_at(owner, path.clone(), None, window, cx)
                    }
                    FilesEvent::RevealFile(path) => {
                        this.add_files_surface(window, cx);
                        if let Some(files) = this.files.get(&this.panel_key(cx)).cloned() {
                            files.update(cx, |files, cx| {
                                files.reveal_file_explicit(path.clone(), cx)
                            });
                        }
                    }
                    FilesEvent::OpenWebLink(activation) => {
                        if let crate::markdown::render::LinkOutcome::External(url) =
                            this.activate_session_link(activation, window, cx)
                        {
                            cx.open_url(&url);
                        }
                    }
                    FilesEvent::TitleChanged => cx.notify(),
                    FilesEvent::FileRenamed { old_path, new_path } => {
                        this.rename_file_surface(id, &event_panel_key, old_path, new_path, cx)
                    }
                    FilesEvent::WordWrapChanged(word_wrap) => {
                        this.set_files_word_wrap(*word_wrap, window, cx)
                    }
                    FilesEvent::ShowAllFilesChanged(show_all_files) => {
                        this.set_files_show_all(*show_all_files, cx)
                    }
                    FilesEvent::CloseReady => {
                        this.on_file_close_ready(RightSurface::File(id), &event_panel_key, cx)
                    }
                    FilesEvent::CloseCancelled => {
                        this.cancel_file_close(RightSurface::File(id), cx)
                    }
                }
            },
        );
        self.file_surfaces.insert(id, file);
        self.file_surface_paths.insert(id, path);
        self.file_surface_keys.insert(lookup, id);
        self.file_surface_subs.insert(id, sub);
        push_unique_right_surface(
            self.right_tabs.entry(panel_key).or_default(),
            RightSurface::File(id),
        );
        self.set_right_active(RightSurface::File(id), cx);
        if let Some((line, column)) = location
            && let Some(file) = self.file_surfaces.get(&id).cloned()
        {
            file.update(cx, |file, cx| file.navigate_to_line(line, column, cx));
        }
    }

    fn open_workspace_file_link(
        &mut self,
        chat_id: &str,
        target: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let owner_state = self
            .link_owner(chat_id, cx)
            .map(|(_, state)| state)
            .unwrap_or_else(|| self.state.clone());
        let roots = owner_state.read(cx).file_link_roots(chat_id);
        let root_refs: Vec<&str> = roots.iter().map(|root| root.root.as_str()).collect();
        use crate::workspace_links::FileLinkResolution;
        let (owner_chat, link) = match crate::workspace_links::first_root_owning(target, root_refs)
        {
            Some(FileLinkResolution::Owned { root, link }) => match roots[root].chat.as_deref() {
                Some(owner) => (owner.to_owned(), link),

                None if root == 0 => (chat_id.to_owned(), link),

                None => (
                    chat_id.to_owned(),
                    crate::workspace_links::WorkspaceFileLink {
                        path: roots[root].absolute(&link).to_string_lossy().into_owned(),
                        outside: true,
                        ..link
                    },
                ),
            },

            Some(FileLinkResolution::Outside(link)) => (chat_id.to_owned(), link),
            None => return false,
        };
        let Some(owner) = self.link_owner(&owner_chat, cx) else {
            return false;
        };

        self.set_surfaces_open(true, cx);
        self.add_file_surface_at(
            owner,
            link.path,
            link.line
                .map(|line| (line, link.column.map(FileColumn::Character))),
            window,
            cx,
        );
        true
    }

    fn rename_file_surface(
        &mut self,
        id: u64,
        panel_key: &str,
        old_path: &str,
        new_path: &str,
        cx: &mut Context<Self>,
    ) {
        if self.file_surface_paths.get(&id).map(String::as_str) != Some(old_path) {
            return;
        }
        self.file_surface_paths.insert(id, new_path.to_string());
        let Some(owner) = self
            .file_surfaces
            .get(&id)
            .map(|file| file.read(cx).chat_id().to_owned())
        else {
            return;
        };
        self.file_surface_keys.remove(&(
            panel_key.to_string(),
            owner.clone(),
            old_path.to_string(),
        ));
        self.file_surface_keys
            .entry((panel_key.to_string(), owner, new_path.to_string()))
            .or_insert(id);
        cx.notify();
    }

    fn add_history_surface(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let history = cx.new(|cx| Changes::for_history(self.state.clone(), cx));
        self.register_diff_surface(history, window, cx);
    }

    fn add_commit_diff_surface(
        &mut self,
        commit: space_proto::GitHistoryCommit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changes = cx.new(|cx| Changes::for_commit(self.state.clone(), commit, cx));
        self.register_diff_surface(changes, window, cx);
    }

    fn register_diff_surface(
        &mut self,
        changes: Entity<Changes>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.diff_seq += 1;
        let id = self.diff_seq;
        let sub =
            cx.subscribe_in(
                &changes,
                window,
                |this: &mut Self, _, event, window, cx| match event {
                    ChangesEvent::OpenCommit(commit) => {
                        this.add_commit_diff_surface(commit.clone(), window, cx);
                    }
                    ChangesEvent::OpenFile(path) => {
                        this.add_file_surface(path.clone(), window, cx);
                    }
                    ChangesEvent::DiscardWorkingTree(request) => {
                        if this.discard_working_tree_task.is_none() {
                            this.discard_working_tree =
                                Some(DiscardWorkingTreeFlow::Confirm(request.clone()));
                            cx.notify();
                        }
                    }
                },
            );
        self.diffs.insert(id, changes);
        self.diff_subs.insert(id, sub);
        let key = self.panel_key(cx);
        self.right_tabs
            .entry(key)
            .or_default()
            .push(RightSurface::Diff(id));
        self.set_right_active(RightSurface::Diff(id), cx);
    }

    fn add_terminal_surface(&mut self, cx: &mut Context<Self>) {
        let panel = self.right_terminal_panel(cx);
        let opened = panel.update(cx, |panel, cx| {
            panel.set_open(true, cx);
            panel.open_tab_for_selected(cx)
        });
        if let Some(tab) = opened {
            let key = self.panel_key(cx);
            self.right_tabs
                .entry(key)
                .or_default()
                .push(RightSurface::Terminal(tab));
            self.set_right_active(RightSurface::Terminal(tab), cx);
        }
    }

    fn on_transcript_event(
        &mut self,
        _: Entity<Transcript>,
        event: &TranscriptEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            TranscriptEvent::OpenSubagent {
                chat_id,
                doc_id,
                title,
                frozen,
            } => {
                self.add_subagent_surface(
                    chat_id.clone(),
                    doc_id.clone(),
                    title.clone(),
                    *frozen,
                    cx,
                );
            }
            TranscriptEvent::SignIn { chat_id } => self.sign_in_for_chat(chat_id, cx),
            TranscriptEvent::OpenChat { chat_id } => self.open_chat(chat_id.clone(), cx),
        }
    }

    fn sign_in_for_chat(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        let harness = {
            let state = self.state.read(cx);
            let Some(chat) = state.chats.iter().find(|chat| chat.id == chat_id) else {
                return;
            };
            let Some(harness) = chat.config.as_ref().map(|config| config.harness) else {
                return;
            };
            harness
        };
        self.open_settings(SettingsSection::Harnesses, cx);
        let state = self.state.clone();
        let page = self
            .harnesses_page
            .get_or_insert_with(|| cx.new(|cx| HarnessesPage::new(state, cx)))
            .clone();
        page.update(cx, |page, cx| page.sign_in(harness, cx));
    }

    fn add_subagent_surface(
        &mut self,
        chat_id: String,
        doc_id: String,
        title: String,
        frozen: bool,
        cx: &mut Context<Self>,
    ) {
        self.set_surfaces_open(true, cx);
        if let Some((&id, _)) = self
            .subagent_tabs
            .iter()
            .find(|(_, tab)| tab.doc_id == doc_id)
        {
            self.set_right_active(RightSurface::Subagent(id), cx);
            return;
        }
        self.subagent_seq += 1;
        let id = self.subagent_seq;
        let harness = self
            .state
            .read(cx)
            .chats
            .iter()
            .find(|chat| chat.id == chat_id)
            .and_then(|chat| chat.config.as_ref().map(|config| config.harness))
            .or_else(|| {
                self.side_chats.values().find_map(|tab| {
                    tab.state
                        .read(cx)
                        .selected_chat_row()
                        .filter(|chat| chat.id == chat_id)
                        .and_then(|chat| chat.config.as_ref().map(|config| config.harness))
                })
            })
            .or_else(|| {
                self.subagent_tabs
                    .values()
                    .find(|tab| tab.doc_id == chat_id)
                    .and_then(|tab| tab.harness)
            });

        let transcript =
            cx.new(|cx| Transcript::for_doc(self.state.clone(), doc_id.clone(), !frozen, cx));
        let links = Self::session_links(Some(self.active_chat.clone()), cx);
        transcript.update(cx, |transcript, _| {
            transcript.set_workspace_link_handler(links)
        });
        let events = cx.subscribe(&transcript, Self::on_transcript_event);
        self.state
            .update(cx, |s, cx| s.watch_subagent_doc(doc_id.clone(), cx));
        self.subagent_tabs.insert(
            id,
            SubagentTab {
                doc_id,
                harness,
                title: title.into(),
                transcript,
                _events: events,
            },
        );
        let key = self.panel_key(cx);
        self.right_tabs
            .entry(key)
            .or_default()
            .push(RightSurface::Subagent(id));
        self.set_right_active(RightSurface::Subagent(id), cx);
    }

    fn tabs_to_close(
        &self,
        surface: RightSurface,
        action: TabCloseAction,
        cx: &App,
    ) -> Vec<RightSurface> {
        let tabs: Vec<_> = self
            .right_surface_rows(cx)
            .into_iter()
            .map(|(tab, _, _, _)| tab)
            .collect();
        let Some(index) = tabs.iter().position(|tab| *tab == surface) else {
            return Vec::new();
        };
        tabs.into_iter()
            .enumerate()
            .filter_map(|(i, tab)| {
                let close = match action {
                    TabCloseAction::This => i == index,
                    TabCloseAction::Others => i != index,
                    TabCloseAction::Left => i < index,
                    TabCloseAction::Right => i > index,
                };
                close.then_some(tab)
            })
            .collect()
    }

    fn close_right_surface(
        &mut self,
        surface: RightSurface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_active = self.resolved_right_active(cx) == surface;
        let restore_focus = was_active && self.navigation_focus.in_right(window, cx);
        self.navigation_focus
            .remember(&self.shortcut_focus, window, cx);
        let key = self.panel_key(cx);
        let files = match surface {
            RightSurface::File(id) => self.file_surfaces.get(&id).cloned(),
            _ => None,
        };
        if let Some(files) = files {
            match files.update(cx, |files, cx| files.prepare_close(cx)) {
                FilesCloseDisposition::Allow => {
                    self.complete_file_close(surface, &key, cx);
                    if restore_focus {
                        self.restore_right_focus_after_close(window, cx);
                    }
                }
                FilesCloseDisposition::Pending | FilesCloseDisposition::Blocked => {
                    self.pending_file_closes.insert(surface);
                    self.set_right_active(surface, cx);
                }
            }
            return;
        }
        if let Some(tabs) = self.right_tabs.get_mut(&key) {
            tabs.retain(|s| *s != surface);
        }
        match surface {
            RightSurface::File(_) => {}
            RightSurface::Browser(id) => {
                if let Some(browser) = self.browsers.remove(&id) {
                    browser.update(cx, |browser, cx| browser.close(cx));
                }
                self.browser_subs.remove(&id);
            }
            RightSurface::Diff(id) => {
                self.diffs.remove(&id);
                self.diff_subs.remove(&id);
            }
            RightSurface::PullRequest(id) => {
                self.chat_pull_requests.remove(&id);
            }
            RightSurface::Terminal(tab) => {
                let panel = self.right_terminal_panel(cx);
                panel.update(cx, |panel, cx| panel.close_tab_by_key(tab, window, cx));
            }
            RightSurface::SideChat(id) => {
                if self.side_chats.get(&id).is_none_or(|side| {
                    side.state.read(cx).side_chat_unsaved() || !side.composer.read(cx).has_draft(cx)
                }) {
                    self.side_chats.remove(&id);
                }
            }
            RightSurface::Subagent(id) => {
                if let Some(tab) = self.subagent_tabs.remove(&id) {
                    self.state
                        .update(cx, |s, _| s.unwatch_subagent_doc(&tab.doc_id));
                }
            }
            RightSurface::Picker => {}
        }
        self.close_empty_right_pane(&key, cx);
        self.panels.forget_right_surface(&key, surface);
        let fallback = self.panels.right_surface_fallback(
            &key,
            self.right_tabs.get(&key).into_iter().flatten().copied(),
        );
        self.panels.update(&key, |p| {
            if p.right_active == surface {
                p.right_active = fallback;
            }
        });
        self.collapse_surfaces_if_empty(&key, cx);
        if restore_focus {
            self.restore_right_focus_after_close(window, cx);
        }
        cx.notify();
    }

    fn on_file_close_ready(
        &mut self,
        surface: RightSurface,
        panel_key: &str,
        cx: &mut Context<Self>,
    ) {
        if self.pending_file_closes.contains(&surface) {
            self.complete_file_close(surface, panel_key, cx);
        } else {
            if self.pending_exit.is_some() {
                self.reveal_unsaved_file(cx);
            }
            cx.notify();
        }
    }

    fn cancel_file_close(&mut self, surface: RightSurface, cx: &mut Context<Self>) {
        self.pending_file_closes.remove(&surface);
        self.pending_exit = None;
        cx.notify();
    }

    pub fn prepare_window_close(&mut self, cx: &mut Context<Self>) -> bool {
        self.prepare_exit(PendingExit::CloseWindow, cx)
    }

    pub fn close_active_surface(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if matches!(self.route, Route::PullRequests) {
            return self.close_active_pull_request_tab(cx);
        }
        let Some(surface) = self.closable_right_surface(cx) else {
            return false;
        };
        self.close_right_surface(surface, window, cx);
        true
    }

    fn closable_right_surface(&self, cx: &App) -> Option<RightSurface> {
        if !self.right_pane_shown(cx) {
            return None;
        }
        match self.resolved_right_active(cx) {
            RightSurface::Picker => None,
            surface => Some(surface),
        }
    }

    pub fn prepare_quit(&mut self, cx: &mut Context<Self>) -> bool {
        self.prepare_exit(PendingExit::Quit, cx)
    }

    fn prepare_exit(&mut self, action: PendingExit, cx: &mut Context<Self>) -> bool {
        let surfaces = self.file_surfaces.values().cloned().collect::<Vec<_>>();
        if surfaces
            .iter()
            .all(|surface| !surface.read(cx).has_unsaved_changes())
        {
            self.pending_exit = None;
            return true;
        }
        self.pending_exit = Some(action);
        let mut all_ready = true;
        for surface in surfaces {
            let disposition = surface.update(cx, |surface, cx| surface.prepare_close(cx));
            all_ready &= disposition == FilesCloseDisposition::Allow;
        }
        if all_ready {
            self.pending_exit = None;
        } else {
            self.reveal_unsaved_file(cx);
        }
        cx.notify();
        all_ready
    }

    fn reveal_unsaved_file(&mut self, cx: &mut Context<Self>) {
        let editors = self
            .file_surface_keys
            .iter()
            .filter_map(|((key, _, _), id)| {
                self.file_surfaces
                    .get(id)
                    .filter(|files| files.read(cx).has_unsaved_changes())
                    .map(|_| (key.clone(), RightSurface::File(*id)))
            });
        let current = self.panel_key(cx);
        let mut dirty = editors.collect::<Vec<_>>();
        dirty.sort_by_key(|(key, _)| (key != &current, key.clone()));
        if let Some((key, surface)) = dirty.into_iter().next() {
            self.panels
                .update(&key, |panel| panel.right_active = surface);
            if key == current {
                self.apply_nav(NavEntry::Chat(key), cx);
                self.set_surfaces_open(true, cx);
            } else {
                self.panels.update(&key, |panel| panel.changes_open = true);
                self.record_panel_open(AuxiliaryPanel::Right, &key);
                self.apply_nav(NavEntry::Chat(key), cx);
            }
        }
    }

    fn all_file_edits_flushed(&self, cx: &App) -> bool {
        self.file_surfaces
            .values()
            .all(|surface| !surface.read(cx).has_unsaved_changes())
    }

    fn complete_file_close(
        &mut self,
        surface: RightSurface,
        panel_key: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(tabs) = self.right_tabs.get_mut(panel_key) {
            tabs.retain(|candidate| *candidate != surface);
        }
        match surface {
            RightSurface::File(id) => {
                self.file_surfaces.remove(&id);
                self.file_surface_paths.remove(&id);
                self.file_surface_subs.remove(&id);
                self.file_surface_keys.retain(|_, value| *value != id);
            }
            _ => return,
        }
        self.pending_file_closes.remove(&surface);
        self.close_empty_right_pane(panel_key, cx);
        self.panels.forget_right_surface(panel_key, surface);
        let fallback = self.panels.right_surface_fallback(
            panel_key,
            self.right_tabs
                .get(panel_key)
                .into_iter()
                .flatten()
                .copied(),
        );
        self.panels.update(panel_key, |panel| {
            if panel.right_active == surface {
                panel.right_active = fallback;
            }
        });
        self.collapse_surfaces_if_empty(panel_key, cx);
        cx.notify();
    }

    fn terminal_panel(&mut self, cx: &mut Context<Self>) -> Entity<TerminalPanel> {
        if let Some(terminal) = &self.terminal {
            return terminal.clone();
        }
        let terminal = cx.new(|cx| TerminalPanel::new(self.state.clone(), cx));
        self.terminal = Some(terminal.clone());
        terminal
    }

    fn terminal_target(&self, cx: &App) -> f32 {
        if self.terminal_open(cx) {
            self.settings.terminal_height
        } else {
            0.0
        }
    }

    fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let from = self.terminal_geometry.get().height;
        let key = self.panel_key(cx);
        let open = self.panels.toggle_terminal(&key);
        self.terminal_tween = Some(WidthTween::new(from, self.terminal_target(cx)));
        let panel = self.terminal_panel(cx);
        panel.update(cx, |panel, cx| panel.set_open(open, cx));
        if open {
            self.composer
                .update(cx, |composer, _| composer.focus_pending = false);
            panel.update(cx, |panel, cx| panel.request_focus(cx));

            window.focus(&panel.read(cx).focus_handle(), cx);
        } else {
            window.focus(&self.composer.focus_handle(cx), cx);
        }
        self.terminal_tween_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(RESIZE.total().mul_f32(motion::speed_scale()) + Duration::from_millis(30))
                .await;
            this.update(cx, |shell, cx| {
                shell.terminal_tween = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn on_terminal_drag(
        &mut self,
        event: &gpui::DragMoveEvent<TerminalResize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((anchor_y, anchor_h)) = self.terminal_drag_anchor else {
            return;
        };
        let dy = anchor_y - f32::from(event.event.position.y);
        let viewport_h = f32::from(window.viewport_size().height);
        let requested = anchor_h + dy;
        let max = self
            .terminal_geometry
            .get()
            .limit
            .min(viewport_h * TERMINAL_MAX_VH);
        let min = TERMINAL_MIN_HEIGHT.min(max);
        self.settings.terminal_height = clamp_terminal_height(requested.min(max), viewport_h);
        self.pane_resize_dragging = Some(PaneResizeKind::Terminal);
        self.pane_resize_active =
            (requested > min && requested < max).then_some(PaneResizeKind::Terminal);
        self.terminal_tween = None;
        self.schedule_save(cx);
        cx.notify();
    }

    fn on_sidebar_drag(
        &mut self,
        event: &gpui::DragMoveEvent<SidebarResize>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let x = f32::from(event.event.position.x);
        let sample = sidebar_drag_sample(x, self.sidebar_resize_edge, self.reduced_motion);
        let was_collapsed = self.settings.sidebar_collapsed;
        self.settings.sidebar_width = sample.width;
        self.settings.sidebar_collapsed = false;
        self.pane_resize_dragging = Some(PaneResizeKind::Sidebar);
        self.sidebar_tween = None;
        if sample.starts_bounce {
            self.sidebar_edge_bounce = sample.edge.map(motion::ResizeEdgeBounce::new);
        } else if sample.edge.is_none() {
            self.sidebar_edge_bounce = None;
        }
        self.pane_resize_active = sample.edge.is_none().then_some(PaneResizeKind::Sidebar);
        self.sidebar_resize_edge = sample.edge;
        self.schedule_save(cx);
        if was_collapsed {
            self.record_panel_open(AuxiliaryPanel::Sidebar, &self.panel_key(cx));
        }
        cx.notify();
    }

    fn contain_pinned_session_drag(
        &mut self,
        event: &gpui::DragMoveEvent<SidebarSessionDrag>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(transfer) = self.sidebar_session_transfer.as_mut() {
            transfer.pointer = event.event.position;
            cx.notify();
        }
        let inside_window = event.bounds.contains(&event.event.position);
        let pointer_x = f32::from(event.event.position.x);
        let sidebar_left = f32::from(event.bounds.left());
        let inside_sidebar =
            pointer_x >= sidebar_left && pointer_x <= sidebar_left + self.sidebar_now();
        if !inside_window || !inside_sidebar {
            if let Some(transfer) = self.sidebar_session_transfer.as_mut() {
                transfer.preview = None;
            }
            self.cancel_pinned_session_drag(cx);
        }
    }

    fn finish_pane_resize(&mut self, kind: PaneResizeKind) {
        if self.pane_resize_active == Some(kind) {
            self.pane_resize_active = None;
        }
        if self.pane_resize_dragging == Some(kind) {
            self.pane_resize_dragging = None;
        }
        match kind {
            PaneResizeKind::Sidebar => self.sidebar_resize_edge = None,
            PaneResizeKind::Terminal => self.terminal_drag_anchor = None,
            PaneResizeKind::Right => self.right_resize_edge = None,
            PaneResizeKind::PullRequests => self.pull_request_pane.resize_edge = None,
            PaneResizeKind::Files => {}
        }
    }

    fn on_right_pane_drag(
        &mut self,
        event: &gpui::DragMoveEvent<RightPaneResize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let viewport = f32::from(window.viewport_size().width);
        let width = viewport - self.files_reserved_width(cx) - f32::from(event.event.position.x);

        let max = self.surface_max_width(cx);
        let sample = if max >= RIGHT_PANE_MIN {
            motion::resize_drag_sample(
                width,
                RIGHT_PANE_MIN,
                max,
                self.right_resize_edge,
                self.reduced_motion,
            )
        } else {
            motion::ResizeDragSample {
                width: max,
                edge: None,
                starts_bounce: false,
            }
        };
        self.settings.right_pane_width = sample.width;
        self.pane_resize_dragging = Some(PaneResizeKind::Right);
        if sample.starts_bounce {
            self.right_edge_bounce = sample.edge.map(motion::ResizeEdgeBounce::new);
        } else if sample.edge.is_none() {
            self.right_edge_bounce = None;
        }
        self.pane_resize_active = sample.edge.is_none().then_some(PaneResizeKind::Right);
        self.right_resize_edge = sample.edge;
        self.right_tween = None;
        self.right_content_tween = None;
        self.main_takeover_tween = None;
        self.schedule_save(cx);
        cx.notify();
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.settings.appearance = crate::appearance::mode(cx);
        self.settings.git_history_columns = crate::history::configured_columns(cx);
        self.settings.git_history_column_widths = crate::history::configured_column_widths(cx);
        self.settings.git_history_column_order = crate::history::configured_column_order(cx);
        self.settings.git_history_author_display = crate::history::configured_author_display(cx);
        self.settings.theme_selection = crate::appearance::themes(cx);
        self.settings.accent = crate::appearance::accent(cx);
        self.settings.surface = crate::appearance::surface(cx);
        self.pull_settings(cx);
        settings::replace(self.settings.clone(), SavePolicy::Debounced, cx);
        self.settings_base = settings::current(cx);
    }

    fn pull_settings(&mut self, cx: &App) {
        let current = settings::current(cx);
        self.settings =
            UiSettings::merge_changes(&self.settings_base, &self.settings, current.clone());
        self.settings_base = current;
    }

    fn retry_engine(&mut self, cx: &mut Context<Self>) {
        AppState::bootstrap(self.state.clone(), self.boot.clone(), cx);
    }

    fn set_route(&mut self, route: Route, cx: &mut Context<Self>) {
        self.command_palette = None;

        if route != self.route {
            settings::search::clear_reveal();
        }
        if matches!(self.route, Route::Settings(_)) && !matches!(route, Route::Settings(_)) {
            self.reset_settings_search(cx);
        }
        let was_pull_requests = matches!(self.route, Route::PullRequests);
        let will_show_pull_requests = matches!(route, Route::PullRequests);
        if was_pull_requests && !will_show_pull_requests {
            if let Some(page) = self.pull_requests_page.as_ref().cloned() {
                page.update(cx, |page, _| page.on_hidden());
            }
        }
        self.route = route;
        if !was_pull_requests && will_show_pull_requests {
            if let Some(page) = self.pull_requests_page.as_ref().cloned() {
                page.update(cx, |page, cx| page.on_visible(cx));
            }
        }
    }

    fn close_user_menu(&mut self, cx: &mut Context<Self>) {
        if self.user_menu.begin_close() {
            popover::reap_popup(cx, |shell: &mut Self| &mut shell.user_menu);
            cx.notify();
        }
    }

    fn close_chat_menu(&mut self, cx: &mut Context<Self>) {
        self.chat_copy_intent.reset();
        if self.chat_menu.begin_close() {
            popover::reap_popup(cx, |shell: &mut Self| &mut shell.chat_menu);
            cx.notify();
        }
    }

    pub(super) fn show_notice(
        &mut self,
        kind: crate::toast::ToastKind,
        message: impl Into<SharedString>,
        cx: &mut App,
    ) {
        let message = message.into();
        self.sidebar_notice = Some(message.clone());
        crate::toast::show(cx, kind, message);
    }

    fn set_chat_copy_open(&mut self, open: bool, cx: &mut Context<Self>) {
        let page = if open {
            ChatMenuPage::Copy
        } else {
            ChatMenuPage::Root
        };
        if let Some(menu) = self.chat_menu.open_mut()
            && menu.page != page
        {
            menu.page = page;
            if !open {
                self.chat_copy_bounds = None;
            }
            cx.notify();
        }
    }

    fn hover_chat_menu_row(
        &mut self,
        key: u8,
        pointer: Point<Pixels>,
        moved: bool,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .chat_menu
            .as_open()
            .filter(|menu| menu.page == ChatMenuPage::Copy)
            .map(|_| CHAT_MENU_ROW_COPY);
        let (bounds, left) = (self.chat_copy_bounds, self.chat_copy_left);
        let action = if moved {
            self.chat_copy_intent
                .moved(current.as_ref(), &key, pointer, bounds, left)
        } else {
            self.chat_copy_intent
                .enter(current.as_ref(), &key, pointer, bounds, left)
        };
        match action {
            popover::HoverAction::None => {}
            popover::HoverAction::Open => {
                self.set_chat_copy_open(key == CHAT_MENU_ROW_COPY, cx);
                self.chat_copy_intent.record_origin(pointer);
            }
            popover::HoverAction::Defer => {
                self.chat_copy_intent.defer(cx, move |this, cx| {
                    if this.chat_menu.is_open() && this.chat_copy_intent.pending() == Some(&key) {
                        this.chat_copy_intent.cancel();
                        this.set_chat_copy_open(key == CHAT_MENU_ROW_COPY, cx);
                        this.chat_copy_intent.record_origin(pointer);
                    }
                });
            }
        }
    }

    fn chat_menu_hover_row(
        &self,
        key: u8,
        row: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(("chat-menu-hover", key as usize))
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                if *hovered {
                    this.hover_chat_menu_row(key, window.mouse_position(), false, cx);
                } else {
                    this.chat_copy_intent.leave(&key);
                }
            }))
            .on_mouse_move(
                cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    this.hover_chat_menu_row(key, event.position, true, cx);
                }),
            )
            .child(row)
            .into_any_element()
    }

    fn render_chat_copy_trigger(
        &mut self,
        chat_id: &str,
        open: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity().downgrade();
        let exit_entity = entity.clone();
        let mut row =
            popover::menu_row_nav(theme, open, false, format!("chat-menu-copy-{chat_id}"))
                .id("chat-menu-copy")
                .relative()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.chat_copy_intent.reset();
                    this.set_chat_copy_open(true, cx);
                    cx.stop_propagation();
                }))
                .child(
                    icon(icons::COPY)
                        .size(px(16.0))
                        .text_color(theme.text_muted),
                )
                .child(div().flex_1().child(SharedString::from("Copy")))
                .child(
                    icon(icons::ALT_ARROW_RIGHT)
                        .size(px(14.0))
                        .text_color(theme.text_muted),
                )
                .child(
                    gpui::canvas(
                        move |bounds, window, cx| {
                            let left = bounds.right() + px(244.0) > window.viewport_size().width;
                            let _ = entity.update(cx, |this, cx| {
                                if this.chat_copy_left != left {
                                    this.chat_copy_left = left;
                                    cx.notify();
                                }
                            });
                        },
                        move |trigger, _, window, _| {
                            if !open {
                                return;
                            }

                            window.on_mouse_event(
                                move |event: &gpui::MouseMoveEvent, phase, _, cx| {
                                    if phase != gpui::DispatchPhase::Bubble {
                                        return;
                                    }
                                    let _ = exit_entity.update(cx, |this, cx| {
                                        let (bounds, left) =
                                            (this.chat_copy_bounds, this.chat_copy_left);
                                        if this.chat_copy_intent.contains_pointer(
                                            trigger,
                                            bounds,
                                            event.position,
                                            left,
                                        ) {
                                            return;
                                        }
                                        this.chat_copy_intent.reset();
                                        this.set_chat_copy_open(false, cx);
                                    });
                                },
                            );
                        },
                    )
                    .absolute()
                    .inset_0(),
                );
        if open {
            let submenu = self.render_chat_copy_submenu(chat_id, theme, cx);
            row = row.child(popover::nested_menu(
                format!("chat-copy-submenu-{chat_id}"),
                submenu,
                self.chat_copy_left,
            ));
        }
        row.into_any_element()
    }

    fn render_chat_copy_submenu(
        &mut self,
        chat_id: &str,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let chat = self
            .state
            .read(cx)
            .chats
            .iter()
            .find(|chat| chat.id == chat_id)
            .cloned();
        let harness_link = chat
            .as_ref()
            .and_then(crate::links::harness_conversation_link);
        let session_id = chat
            .as_ref()
            .and_then(|chat| chat.harness_session_id.as_deref())
            .is_some_and(|id| !id.trim().is_empty());
        let has_path = chat.as_ref().and_then(chat_copy_path).is_some();
        let space_id = chat_id.to_owned();
        let harness_id = chat_id.to_owned();
        let session_chat_id = chat_id.to_owned();
        let path_chat_id = chat_id.to_owned();
        let item = |id: &'static str, label: SharedString| {
            popover::menu_row(theme, false, format!("{id}-{chat_id}"))
                .id(id)
                .debug_selector(move || id.to_owned())
                .child(
                    icon(icons::COPY)
                        .size(px(16.0))
                        .text_color(theme.text_muted),
                )
                .child(label)
        };
        let entity = cx.entity().downgrade();
        popover::popover_card(theme)
            .w(px(232.0))
            .relative()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .when(has_path, |menu| {
                menu.child(item("chat-copy-path", "Path".into()).on_click(
                    cx.listener(move |this, _, _, cx| this.copy_chat_path(&path_chat_id, cx)),
                ))
            })
            .child(
                item("chat-copy-space", "Space conversation link".into()).on_click(cx.listener(
                    move |this, _, _, cx| this.copy_space_conversation_link(&space_id, cx),
                )),
            )
            .when_some(harness_link, |menu, link| {
                menu.child(
                    item("chat-copy-harness", link.label.into()).on_click(cx.listener(
                        move |this, _, _, cx| this.copy_harness_conversation_link(&harness_id, cx),
                    )),
                )
            })
            .when(session_id, |menu| {
                menu.child(
                    item("chat-copy-session", "Harness session ID".into()).on_click(cx.listener(
                        move |this, _, _, cx| this.copy_harness_session_id(&session_chat_id, cx),
                    )),
                )
            })
            .child(
                gpui::canvas(
                    move |bounds, _, cx| {
                        let _ = entity.update(cx, |this, _| this.chat_copy_bounds = Some(bounds));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }

    fn copy_space_conversation_link(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        let link = {
            let state = self.state.read(cx);
            crate::links::workspace_locator(state.workspace_scope, state.local_device_id.as_deref())
                .map(|workspace| crate::links::space_conversation_link(chat_id, &workspace))
        };
        if let Some(link) = link {
            cx.write_to_clipboard(ClipboardItem::new_string(link));
            self.show_notice(
                crate::toast::ToastKind::Success,
                "Space conversation link copied",
                cx,
            );
        } else {
            self.show_notice(
                crate::toast::ToastKind::Error,
                "Conversation link is not ready yet",
                cx,
            );
        }
        self.close_chat_menu(cx);
        cx.notify();
    }

    fn copy_harness_conversation_link(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        let link = self
            .state
            .read(cx)
            .chats
            .iter()
            .find(|chat| chat.id == chat_id)
            .and_then(crate::links::harness_conversation_link);
        if let Some(link) = link {
            cx.write_to_clipboard(ClipboardItem::new_string(link.url));
            self.show_notice(
                crate::toast::ToastKind::Success,
                format!("{} copied", link.label),
                cx,
            );
        }
        self.close_chat_menu(cx);
        cx.notify();
    }

    fn copy_harness_session_id(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        let id = self
            .state
            .read(cx)
            .chats
            .iter()
            .find(|chat| chat.id == chat_id)
            .and_then(|chat| chat.harness_session_id.clone());
        if let Some(id) = id.filter(|id| !id.trim().is_empty()) {
            cx.write_to_clipboard(ClipboardItem::new_string(id));
            self.show_notice(
                crate::toast::ToastKind::Success,
                "Harness session ID copied",
                cx,
            );
        }
        self.close_chat_menu(cx);
        cx.notify();
    }

    fn copy_chat_path(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        let path = self
            .state
            .read(cx)
            .chats
            .iter()
            .find(|chat| chat.id == chat_id)
            .and_then(chat_copy_path)
            .map(str::to_owned);
        if let Some(path) = path {
            cx.write_to_clipboard(ClipboardItem::new_string(path));
            self.show_notice(crate::toast::ToastKind::Success, "Path copied", cx);
        }
        self.close_chat_menu(cx);
        cx.notify();
    }

    fn ensure_appearance_page(&mut self, cx: &mut Context<Self>) {
        if self.appearance_page.is_none() {
            let page = cx.new(AppearancePage::new);
            self.appearance_settings_sub = Some(cx.subscribe(
                &page,
                |this: &mut Shell, _, event: &AppearanceSettingsEvent, cx| match *event {
                    AppearanceSettingsEvent::CodeFontSizeChanged(size) => {
                        this.set_code_font_size(size, cx);
                    }
                },
            ));
            self.appearance_page = Some(page);
        }
    }

    fn random_wallpaper(&mut self, cx: &mut Context<Self>) {
        self.ensure_appearance_page(cx);
        if settings::current(cx).wallpaper_folder.is_none() {
            self.open_settings(SettingsSection::Appearance, cx);
            if let Some(page) = &self.appearance_page {
                page.update(cx, |page, cx| page.choose_wallpaper_folder(cx));
            }
            return;
        }
        let task = settings::wallpaper::randomize(cx);
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                let _ = this.update(cx, |this, cx| {
                    this.open_settings(SettingsSection::Appearance, cx);
                    if let Some(page) = &this.appearance_page {
                        page.update(cx, |page, cx| page.show_wallpaper_error(error, cx));
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn open_settings(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        let section = section.canonical();
        self.command_palette = None;

        if section == SettingsSection::Harnesses {
            self.harnesses_page = None;
        }
        if !matches!(self.route, Route::Settings(_)) {
            self.settings_focus_pending = true;
            self.settings_return_route = self.route;
        }
        self.set_route(Route::Settings(section), cx);
        self.remember_settings_section(section, cx);
        self.close_user_menu(cx);
        self.close_chat_menu(cx);
        cx.notify();
    }

    fn open_last_settings(&mut self, cx: &mut Context<Self>) {
        self.open_settings(self.settings.settings_section.reopenable(), cx);
    }

    fn remember_settings_section(&mut self, section: SettingsSection, cx: &mut Context<Self>) {
        let section = section.canonical();
        if self.settings.settings_section != section {
            self.settings.settings_section = section;
            self.schedule_save(cx);
        }
    }

    fn settings_escape_surface_open(&self, cx: &App) -> bool {
        if self.user_menu.is_open() {
            return true;
        }
        let Route::Settings(section) = self.route else {
            return false;
        };
        match section.canonical() {
            SettingsSection::Harnesses => self
                .harnesses_page
                .as_ref()
                .is_some_and(|page| page.read(cx).has_escape_surface(cx)),
            SettingsSection::Appearance => self
                .appearance_page
                .as_ref()
                .is_some_and(|page| page.read(cx).has_escape_surface()),
            SettingsSection::Profile => self
                .profile_page
                .as_ref()
                .is_some_and(|page| page.read(cx).has_escape_surface()),
            SettingsSection::Archived => self
                .archived_page
                .as_ref()
                .is_some_and(|page| page.read(cx).has_escape_surface()),
            _ => false,
        }
    }

    fn dismiss_settings_escape_surface(&mut self, cx: &mut Context<Self>) -> bool {
        if self.user_menu.is_open() {
            self.close_user_menu(cx);
            return true;
        }
        if self.user_menu.get().is_some() {
            return true;
        }
        let Route::Settings(section) = self.route else {
            return false;
        };
        match section.canonical() {
            SettingsSection::Harnesses => self
                .harnesses_page
                .as_ref()
                .is_some_and(|page| page.update(cx, |page, cx| page.dismiss_on_escape(cx))),
            SettingsSection::Appearance => self
                .appearance_page
                .as_ref()
                .is_some_and(|page| page.update(cx, |page, cx| page.dismiss_on_escape(cx))),
            SettingsSection::Profile => self
                .profile_page
                .as_ref()
                .is_some_and(|page| page.update(cx, |page, cx| page.dismiss_on_escape(cx))),
            SettingsSection::Archived => self
                .archived_page
                .as_ref()
                .is_some_and(|page| page.update(cx, |page, cx| page.dismiss_on_escape(cx))),
            _ => false,
        }
    }

    fn open_pull_requests(&mut self, cx: &mut Context<Self>) {
        let entry = if matches!(self.route, Route::PullRequests) {
            self.dismiss_pull_request_detail(cx);
            NavEntry::PullRequests
        } else {
            self.pull_request_pane_entry()
        };
        self.enter_pull_requests_route(cx);
        if self.nav.current() != &entry {
            self.nav.push(entry);
        }
        cx.notify();
    }

    fn enter_pull_requests_route(&mut self, cx: &mut Context<Self>) {
        if matches!(self.route, Route::PullRequests) {
            return;
        }
        self.set_route(Route::PullRequests, cx);
        self.close_user_menu(cx);
        self.close_chat_menu(cx);

        self.close_add_space(cx);
        self.close_right_plus(cx);
        if self.spaces_menu.begin_close() {
            popover::reap_popup(cx, |shell: &mut Self| &mut shell.spaces_menu);
        }
        if self.space_menu.begin_close() {
            popover::reap_popup(cx, |shell: &mut Self| &mut shell.space_menu);
        }
        cx.notify();
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_focus_pending = false;
        self.settings_restore_pending = true;
        let route = self.settings_return_route;
        self.set_route(route, cx);
        cx.notify();
    }

    fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        if matches!(self.route, Route::Settings(_)) {
            self.close_settings(cx);
        } else {
            self.open_last_settings(cx);
        }
    }

    fn navigate_back(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.nav.back() {
            self.apply_nav(entry, cx);
        }
    }

    fn navigate_forward(&mut self, cx: &mut Context<Self>) {
        if let Some(entry) = self.nav.forward() {
            self.apply_nav(entry, cx);
        }
    }

    fn apply_nav(&mut self, entry: NavEntry, cx: &mut Context<Self>) {
        self.suspend_file_images(cx);
        match entry {
            NavEntry::Chat(chat_id) => {
                self.set_route(Route::Chat, cx);
                self.focus_composer(cx);
                let target = (!chat_id.is_empty()).then_some(chat_id);
                if self.state.read(cx).selected_chat != target {
                    self.state.update(cx, |s, cx| s.select_chat(target, cx));
                }
            }
            NavEntry::PullRequests => {
                self.enter_pull_requests_route(cx);
                self.dismiss_pull_request_detail(cx);
            }
            NavEntry::PullRequest { url, device } => {
                self.enter_pull_requests_route(cx);

                self.pending_pull_request = Some((url, device));
            }
            NavEntry::Settings(section) => {
                if !matches!(self.route, Route::Settings(_)) {
                    self.settings_return_route = self.route;
                }
                self.set_route(Route::Settings(section.canonical()), cx);
                self.remember_settings_section(section, cx);
            }
        }
        self.close_user_menu(cx);
        self.close_chat_menu(cx);
        cx.notify();
    }

    fn settings_outlet(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match section {
            SettingsSection::Profile => {
                if self.profile_page.is_none() {
                    let state = self.state.clone();
                    let name = crate::profile::display_name(self.settings.profile_name.as_deref());
                    let avatar = self.settings.profile_avatar.clone();
                    let data_dir = self.data_dir.clone();
                    let page = cx.new(|cx| ProfilePage::new(state, name, avatar, data_dir, cx));
                    self.profile_sub = Some(cx.subscribe(
                        &page,
                        |this: &mut Shell, _, event: &ProfileEvent, cx| {
                            let ProfileEvent::Saved { name, avatar } = event;
                            this.settings.profile_name = name.clone();
                            this.settings.profile_avatar = avatar.clone();
                            this.schedule_save(cx);
                            cx.notify();
                        },
                    ));
                    self.profile_page = Some(page);
                }
                match &self.profile_page {
                    Some(page) => page.clone().into_any_element(),
                    None => Empty.into_any_element(),
                }
            }
            SettingsSection::Harnesses => {
                if self.harnesses_page.is_none() {
                    let state = self.state.clone();
                    self.harnesses_page = Some(cx.new(|cx| HarnessesPage::new(state, cx)));
                }
                match &self.harnesses_page {
                    Some(page) => page.clone().into_any_element(),
                    None => Empty.into_any_element(),
                }
            }
            SettingsSection::Agents => {
                if self.accounts_page.is_none() {
                    let state = self.state.clone();
                    self.accounts_page = Some(cx.new(|cx| AccountsPage::new(state, cx)));
                }
                match &self.accounts_page {
                    Some(page) => page.clone().into_any_element(),
                    None => Empty.into_any_element(),
                }
            }
            SettingsSection::Appearance => {
                self.ensure_appearance_page(cx);
                match &self.appearance_page {
                    Some(page) => page.clone().into_any_element(),
                    None => Empty.into_any_element(),
                }
            }
            SettingsSection::Connect => {
                if self.connect_page.is_none() {
                    let state = self.state.clone();
                    let name = crate::profile::display_name(self.settings.profile_name.as_deref());
                    self.connect_page = Some(cx.new(|cx| ConnectPage::new(state, name, cx)));
                }
                match &self.connect_page {
                    Some(page) => page.clone().into_any_element(),
                    None => Empty.into_any_element(),
                }
            }
            SettingsSection::Files => {
                if self.files_settings_page.is_none() {
                    let page = cx.new(|cx| {
                        FilesSettingsPage::new(
                            self.settings.files_autosave_enabled,
                            self.settings.files_autosave_delay_ms,
                            self.settings.files_word_wrap,
                            self.settings.files_show_all,
                            cx,
                        )
                    });
                    self.files_settings_sub = Some(cx.subscribe_in(
                        &page,
                        window,
                        |this: &mut Shell, _, event: &FilesSettingsEvent, window, cx| match *event {
                            FilesSettingsEvent::AutosaveChanged(autosave_enabled) => {
                                this.settings.files_autosave_enabled = autosave_enabled;
                                for surface in
                                    this.files.values().chain(this.file_surfaces.values())
                                {
                                    surface.update(cx, |surface, cx| {
                                        surface.set_autosave_enabled(autosave_enabled, cx)
                                    });
                                }
                                this.schedule_save(cx);
                                cx.notify();
                            }
                            FilesSettingsEvent::AutosaveDelayChanged(autosave_delay_ms) => {
                                this.settings.files_autosave_delay_ms = autosave_delay_ms;
                                for surface in
                                    this.files.values().chain(this.file_surfaces.values())
                                {
                                    surface.update(cx, |surface, cx| {
                                        surface.set_autosave_delay_ms(autosave_delay_ms, cx)
                                    });
                                }
                                this.schedule_save(cx);
                                cx.notify();
                            }
                            FilesSettingsEvent::WordWrapChanged(word_wrap) => {
                                this.set_files_word_wrap(word_wrap, window, cx);
                            }
                            FilesSettingsEvent::ShowAllFilesChanged(show_all_files) => {
                                this.set_files_show_all(show_all_files, cx);
                            }
                        },
                    ));
                    self.files_settings_page = Some(page);
                }
                match &self.files_settings_page {
                    Some(page) => page.clone().into_any_element(),
                    None => Empty.into_any_element(),
                }
            }
            SettingsSection::Notifications => {
                if self.notifications_page.is_none() {
                    let page = cx.new(|cx| {
                        NotificationsPage::new(
                            self.settings.sound_enabled,
                            self.settings.sound_completion_enabled,
                            self.settings.sound_input_enabled,
                            self.settings.sound_attention_enabled,
                            self.settings.notifications_enabled,
                            self.settings.notifications_background_only,
                            self.settings.agent_update_notifications,
                            cx,
                        )
                    });

                    self.notifications_sub = Some(cx.subscribe(
                        &page,
                        |this: &mut Shell, _, event: &NotificationsEvent, cx| {
                            let NotificationsEvent::Changed {
                                sound,
                                completion_sound,
                                input_sound,
                                attention_sound,
                                desktop,
                                background_only,
                                agent_updates,
                            } = *event;
                            this.settings.sound_enabled = sound;
                            this.settings.sound_completion_enabled = completion_sound;
                            this.settings.sound_input_enabled = input_sound;
                            this.settings.sound_attention_enabled = attention_sound;
                            this.settings.notifications_enabled = desktop;
                            this.settings.notifications_background_only = background_only;
                            this.settings.agent_update_notifications = agent_updates;
                            this.schedule_save(cx);
                            cx.notify();
                        },
                    ));
                    self.notifications_page = Some(page);
                }
                match &self.notifications_page {
                    Some(page) => page.clone().into_any_element(),
                    None => Empty.into_any_element(),
                }
            }
            SettingsSection::Voice => {
                let card = crate::dictation::card(cx);
                if let Some(snapshot) = &self.voice.read(cx).snapshot {
                    let voices = snapshot.voices.clone();
                    card.update(cx, |card, cx| card.set_voices(&voices, cx));
                }
                card.into_any_element()
            }
            SettingsSection::Shortcuts | SettingsSection::General | SettingsSection::Appshots => {
                if self.shortcuts_page.is_none() {
                    let state = self.state.clone();
                    let keymap = self.settings.keymap.clone();
                    let escape_stops_active_agent = self.settings.escape_stops_active_agent;
                    let composer_send_behavior = self.settings.composer_send_behavior;
                    let appshots_enabled = self.settings.appshots_enabled;
                    let appshot_sound_enabled = self.settings.appshot_sound_enabled;
                    let appshot_destination = self.settings.appshot_destination;
                    let page = cx.new(|cx| {
                        ShortcutsPage::new(
                            state,
                            keymap,
                            escape_stops_active_agent,
                            composer_send_behavior,
                            appshots_enabled,
                            appshot_sound_enabled,
                            appshot_destination,
                            cx,
                        )
                    });

                    self.shortcuts_sub = Some(cx.subscribe(
                        &page,
                        |this: &mut Shell, _, event: &ShortcutsEvent, cx| {
                            match event {
                                ShortcutsEvent::KeymapChanged(keymap) => {
                                    this.settings.keymap = keymap.clone();
                                }
                                ShortcutsEvent::EscapeStopsActiveAgentChanged(enabled) => {
                                    this.settings.escape_stops_active_agent = *enabled;
                                }
                                ShortcutsEvent::ComposerSendBehaviorChanged(behavior) => {
                                    this.settings.composer_send_behavior = *behavior;
                                }
                                ShortcutsEvent::AppshotsChanged {
                                    enabled,
                                    sound_enabled,
                                    destination,
                                } => {
                                    this.settings.appshots_enabled = *enabled;
                                    this.settings.appshot_sound_enabled = *sound_enabled;
                                    crate::appshots::set_capture_sound_enabled(*sound_enabled);
                                    this.settings.appshot_destination = *destination;
                                    crate::appshots::set_enabled(*enabled);
                                }
                            }
                            apply_keymap(
                                cx,
                                &this.settings.keymap,
                                this.settings.composer_send_behavior,
                            );
                            this.schedule_save(cx);
                            cx.notify();
                        },
                    ));
                    self.shortcuts_page = Some(page);
                }
                let keep_focus = self.settings_search_focused(window, cx);
                match &self.shortcuts_page {
                    Some(page) => {
                        page.update(cx, |page, _| {
                            page.show_section(
                                section == SettingsSection::Appshots,
                                section == SettingsSection::General,
                            );
                            if keep_focus {
                                page.keep_focus();
                            }
                        });
                        page.clone().into_any_element()
                    }
                    None => Empty.into_any_element(),
                }
            }
            SettingsSection::Archived => {
                if self.archived_page.is_none() {
                    let state = self.state.clone();
                    self.archived_page = Some(cx.new(|cx| ArchivedPage::new(state, cx)));
                }
                match &self.archived_page {
                    Some(page) => page.clone().into_any_element(),
                    None => Empty.into_any_element(),
                }
            }
        }
    }

    fn mutate(&mut self, params: serde_json::Value, cx: &mut Context<Self>) {
        let Some(engine) = self.state.read(cx).engine().cloned() else {
            self.show_notice(crate::toast::ToastKind::Error, "Engine not connected", cx);
            cx.notify();
            return;
        };
        self.mutate_task = Some(cx.spawn(async move |this, cx| {
            if let Err(err) = engine.client().call(methods::MUTATE, params).await {
                this.update(cx, |shell, cx| {
                    shell.show_notice(crate::toast::ToastKind::Error, format!("{err}"), cx);
                    cx.notify();
                })
                .ok();
            }
        }));
    }

    fn open_rename_chat(&mut self, chat_id: String, cx: &mut Context<Self>) {
        self.close_chat_menu(cx);
        if self.chat_rename.is_some() {
            self.finish_rename_chat(true, cx);
        }
        let Some((current, parent, archived)) = self
            .state
            .read(cx)
            .chats
            .iter()
            .find(|c| c.id == chat_id)
            .map(|c| {
                (
                    c.title.clone().unwrap_or_default(),
                    c.parent_chat_id.clone(),
                    c.archived,
                )
            })
        else {
            return;
        };

        let surface = if parent.is_some() {
            ChatRenameSurface::SessionCard
        } else {
            ChatRenameSurface::Sidebar
        };
        let revealed = match surface {
            ChatRenameSurface::Sidebar => self.reveal_sidebar_chat(&chat_id, cx),

            ChatRenameSurface::SessionCard => {
                !archived
                    && parent.as_deref() == Some(self.active_chat.as_str())
                    && self.reveal_session_lane_chat(&chat_id, cx)
            }
        };
        if !revealed {
            if surface == ChatRenameSurface::SessionCard {
                self.show_notice(
                    crate::toast::ToastKind::Error,
                    "Open this side chat's parent to rename it",
                    cx,
                );
            }
            cx.notify();
            return;
        }
        let input = cx.new(|cx| {
            ComposerInput::new("Session title", cx)
                .with_single_line()
                .with_text_metrics(13.0, 17.0)
                .with_accessibility_role(gpui::Role::TextInput)
        });
        input.update(cx, |input, cx| {
            input.set_text(current, cx);
            input.select_all_text(cx);
        });
        let events = cx.subscribe(&input, |this: &mut Shell, _, event, cx| {
            if matches!(event, ComposerInputEvent::Submitted) {
                this.finish_rename_chat(true, cx);
            }
        });

        for composer in
            std::iter::once(&self.composer).chain(self.side_chats.values().map(|tab| &tab.composer))
        {
            composer.update(cx, |composer, _| composer.focus_pending = false);
        }
        self.chat_rename = Some(ChatRename {
            chat_id,
            surface,
            input,
            focus_pending: true,
            reveal_until: Some(
                std::time::Instant::now() + motion::COLLAPSE.total() + CHAT_RENAME_REVEAL_GRACE,
            ),
            _events: events,
            _blur: None,
        });
        cx.notify();
    }

    fn focus_rename_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rename) = self.chat_rename.as_mut() else {
            return;
        };
        if !std::mem::take(&mut rename.focus_pending) {
            return;
        }
        let focus = rename.input.focus_handle(cx);
        window.focus(&focus, cx);
        rename._blur = Some(cx.on_blur(&focus, window, |this, _, cx| {
            this.finish_rename_chat(true, cx);
        }));
    }

    fn finish_rename_chat(&mut self, commit: bool, cx: &mut Context<Self>) {
        let Some(rename) = self.chat_rename.take() else {
            return;
        };
        let title = rename.input.read(cx).text().trim().to_string();
        let unchanged = self
            .state
            .read(cx)
            .chats
            .iter()
            .find(|c| c.id == rename.chat_id)
            .is_none_or(|c| c.title.as_deref() == Some(title.as_str()));
        if commit && !title.is_empty() && !unchanged {
            self.mutate(
                serde_json::json!({ "op": "renameChat", "chatId": rename.chat_id, "title": title }),
                cx,
            );
        }
        cx.notify();
    }

    fn keep_rename_row_in_view(&mut self, row: gpui::Bounds<Pixels>, cx: &mut Context<Self>) {
        if !self.chat_rename_revealing() {
            return;
        }
        let viewport = self.sidebar_scroll.bounds();
        let band = px(SIDEBAR_GLASS_FADE_BAND);
        let delta = if row.top() < viewport.top() + band {
            row.top() - (viewport.top() + band)
        } else if row.bottom() > viewport.bottom() - band {
            row.bottom() - (viewport.bottom() - band)
        } else {
            return;
        };
        let offset = self.sidebar_scroll.offset();
        let max = self.sidebar_scroll.max_offset().y;
        let y = (offset.y - delta).clamp(-max, px(0.0));
        if y != offset.y {
            self.sidebar_scroll.set_offset(gpui::point(offset.x, y));
            cx.notify();
        }
    }

    fn chat_rename_revealing(&self) -> bool {
        self.chat_rename
            .as_ref()
            .and_then(|rename| rename.reveal_until)
            .is_some_and(|until| std::time::Instant::now() < until)
    }

    fn rename_input_for(
        &self,
        chat_id: &str,
        surface: ChatRenameSurface,
    ) -> Option<Entity<ComposerInput>> {
        self.chat_rename
            .as_ref()
            .filter(|rename| rename.chat_id == chat_id && rename.surface == surface)
            .map(|rename| rename.input.clone())
    }

    fn archive_chat(&mut self, chat_id: String, cx: &mut Context<Self>) {
        self.set_chat_archived(chat_id, true, cx);
    }

    fn sync_chat_row_hover(&mut self, row_id: String, hovered: bool, cx: &mut Context<Self>) {
        let current = self.chat_status_hover.as_deref() == Some(row_id.as_str());
        if !self.chat_hover_resync || current == hovered {
            return;
        }
        if hovered {
            if let Some(previous) = self.chat_status_hover.replace(row_id.clone()) {
                motion::set_hover(&format!("{previous}-hover"), false, self.reduced_motion);
            }
        } else {
            self.chat_status_hover = None;
        }
        motion::set_hover(&format!("{row_id}-hover"), hovered, self.reduced_motion);
        cx.notify();
    }

    fn reconcile_sidebar_pins(&mut self, cx: &mut Context<Self>) {
        self.discard_stale_sidebar_pin_writes(cx);
        self.migrate_sidebar_sections(cx);
        let Some(profile_key) = self.active_sidebar_pin_profile_key(cx) else {
            return;
        };
        let state = self.state.read(cx);
        if state.workspace_scope == Some(WorkspaceScope::Local) {
            let known = state.chats.iter().map(|chat| chat.id.clone()).collect();
            let changed = self
                .settings
                .sidebar_pinned_session_ids_by_profile
                .get_mut(&profile_key)
                .is_some_and(|pins| spaces::retain_known_pins(pins, &known));
            if changed {
                self.schedule_save(cx);
            }
            return;
        }
    }

    fn active_sidebar_pin_profile_key(&self, cx: &App) -> Option<String> {
        let state = self.state.read(cx);
        sidebar_pin_profile_key(state.workspace_scope)
    }

    fn active_sidebar_pins(&self, cx: &App) -> Vec<String> {
        let mut pins = self.raw_sidebar_pins(cx);
        let sections = self.active_sidebar_sections(cx);
        pins.retain(|id| {
            !sections
                .iter()
                .any(|section| section.session_ids.contains(id))
        });
        pins
    }

    fn raw_sidebar_pins(&self, cx: &App) -> Vec<String> {
        if let Some(pins) = self.optimistic_sidebar_pins(cx) {
            return pins;
        }
        let state = self.state.read(cx);
        match state.workspace_scope {
            Some(WorkspaceScope::Local) => self
                .active_sidebar_pin_profile_key(cx)
                .map(|key| self.settings.sidebar_pins(&key).to_vec())
                .unwrap_or_default(),
            None => Vec::new(),
        }
    }

    fn sidebar_pins_for_profile(&self, profile_key: &str, cx: &App) -> Vec<String> {
        if self.active_sidebar_pin_profile_key(cx).as_deref() != Some(profile_key) {
            return Vec::new();
        }
        self.active_sidebar_pins(cx)
    }

    fn validate_sidebar_pin_change(
        &mut self,
        profile_key: &str,
        pins: &[String],
        cx: &mut Context<Self>,
    ) -> bool {
        if self.active_sidebar_pin_profile_key(cx).as_deref() != Some(profile_key) {
            return false;
        }
        let state = self.state.read(cx);
        let result = {
            let current = self.active_sidebar_pins(cx);
            space_proto::validate_sidebar_pin_update(&current, pins)
        };
        if let Err(message) = result {
            self.show_notice(crate::toast::ToastKind::Error, message, cx);
            cx.notify();
            return false;
        }
        true
    }

    fn apply_sidebar_pin_change(
        &mut self,
        profile_key: String,
        change: space_proto::SidebarPinChange,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut pinned_session_ids = self.raw_sidebar_pins(cx);
        change.project(&mut pinned_session_ids);
        if !self.validate_sidebar_pin_change(&profile_key, &pinned_session_ids, cx)
            || self.raw_sidebar_pins(cx) == pinned_session_ids
        {
            return false;
        }
        match self.state.read(cx).workspace_scope {
            Some(WorkspaceScope::Local) => {
                if pinned_session_ids.is_empty() {
                    self.settings
                        .sidebar_pinned_session_ids_by_profile
                        .remove(&profile_key);
                } else {
                    self.settings
                        .sidebar_pinned_session_ids_by_profile
                        .insert(profile_key, pinned_session_ids);
                }
                self.schedule_save(cx);
            }
            None => return false,
        }
        true
    }

    fn set_chat_pinned(&mut self, chat_id: String, pinned: bool, cx: &mut Context<Self>) {
        self.close_chat_menu(cx);
        self.cancel_pinned_session_drag(cx);
        let Some(profile_key) = self.active_sidebar_pin_profile_key(cx) else {
            return;
        };
        if !self
            .state
            .read(cx)
            .chats
            .iter()
            .any(|chat| chat.id == chat_id)
        {
            return;
        }
        let pins = self.active_sidebar_pins(cx);
        if pins.contains(&chat_id) == pinned {
            return;
        }
        if pinned && self.raw_sidebar_pins(cx).contains(&chat_id) {
            self.assign_sidebar_section(&chat_id, None, cx);
            cx.notify();
            return;
        }
        let change = if pinned {
            space_proto::SidebarPinChange::Pin {
                session_id: chat_id.clone(),
                after: pins.last().cloned(),
                before: None,
            }
        } else {
            space_proto::SidebarPinChange::Unpin {
                session_id: chat_id.clone(),
            }
        };
        if self.apply_sidebar_pin_change(profile_key, change, cx)
            && pinned
            && self.state.read(cx).workspace_scope == Some(WorkspaceScope::Local)
        {
            self.assign_sidebar_section(&chat_id, None, cx);
        }
        cx.notify();
    }

    fn archive_selected_chat(&mut self, cx: &mut Context<Self>) {
        let Some(chat_id) = self
            .state
            .read(cx)
            .archivable_selected_chat()
            .map(str::to_string)
        else {
            return;
        };
        self.archive_chat(chat_id, cx);
    }

    pub(super) fn set_chat_archived(
        &mut self,
        chat_id: String,
        archived: bool,
        cx: &mut Context<Self>,
    ) {
        self.close_chat_menu(cx);
        self.mutate(
            serde_json::json!({ "op": "setChatArchived", "chatId": chat_id, "archived": archived }),
            cx,
        );
        cx.notify();
    }

    fn jump_to_session(&mut self, slot: usize, cx: &mut Context<Self>) {
        let Some(chat_id) = self.sidebar_visible_order(cx).into_iter().nth(slot) else {
            return;
        };

        self.open_chat(chat_id, cx);
    }

    pub(super) fn overlay_owns_keyboard(&self, cx: &App) -> bool {
        self.command_palette.is_some()
            || self.voice.read(cx).stage_open
            || self.section_dialog.is_some()
            || self.section_menu.is_some()
            || self.add_space.is_some()
            || self.composer.read(cx).pickers().read(cx).is_open()
            || self.open_side_chat_pickers(cx).is_some()
    }

    fn open_side_chat_pickers(&self, cx: &App) -> Option<Entity<crate::pickers::Pickers>> {
        self.side_chats
            .values()
            .map(|side| side.composer.read(cx).pickers().clone())
            .find(|pickers| pickers.read(cx).is_open())
    }

    fn on_modifiers_changed(&mut self, event: &ModifiersChangedEvent, cx: &mut Context<Self>) {
        self.update_jump_hints(&event.modifiers, cx);
    }

    fn update_jump_hints(&mut self, mods: &gpui::Modifiers, cx: &mut Context<Self>) {
        let primary = if cfg!(target_os = "macos") {
            mods.platform
        } else {
            mods.control
        };

        let visible = matches!(self.route, Route::Chat)
            && !self.overlay_owns_keyboard(cx)
            && jump_hints_visible(&self.settings.keymap, primary, mods.alt, mods.shift);
        self.set_jump_hints(visible, cx);
        let queue_shortcut_revealed = matches!(self.route, Route::Chat)
            && !self.overlay_owns_keyboard(cx)
            && modifier_send_hint_visible(primary, mods.alt, mods.shift);
        self.composer.update(cx, |composer, cx| {
            composer.set_queue_shortcut_revealed(queue_shortcut_revealed, cx)
        });
    }

    pub(super) fn set_jump_hints(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.jump_hints != visible {
            self.jump_hints = visible;
            cx.notify();
        }
    }

    fn delete_chat(&mut self, chat_id: String, cx: &mut Context<Self>) {
        self.delete_confirm = None;
        if let Some(tabs) = self.right_tabs.get(&chat_id) {
            for surface in tabs {
                if let RightSurface::Browser(id) = surface {
                    if let Some(browser) = self.browsers.remove(id) {
                        browser.update(cx, |browser, cx| browser.close(cx));
                    }
                    self.browser_subs.remove(id);
                }
                if let RightSurface::PullRequest(id) = surface {
                    self.chat_pull_requests.remove(id);
                }
            }
        }
        if self.state.read(cx).selected_chat.as_deref() == Some(chat_id.as_str()) {
            self.state.update(cx, |s, cx| s.select_chat(None, cx));
        }
        self.composer
            .update(cx, |composer, cx| composer.purge_chat(&chat_id, cx));
        self.mutate(
            serde_json::json!({ "op": "deleteChat", "chatId": chat_id }),
            cx,
        );
        cx.notify();
    }

    fn confirm_discard_working_tree(&mut self, cx: &mut Context<Self>) {
        if self.discard_working_tree_task.is_some() {
            return;
        }
        let Some(DiscardWorkingTreeFlow::Confirm(request)) = self.discard_working_tree.clone()
        else {
            return;
        };
        let Some(engine) = self.state.read(cx).engine().cloned() else {
            self.discard_working_tree = Some(DiscardWorkingTreeFlow::Failed(
                "Engine is not connected.".into(),
            ));
            cx.notify();
            return;
        };

        let mut params = serde_json::Map::new();
        params.insert("chatId".into(), serde_json::Value::String(request.chat_id));
        params.insert(
            "checkoutId".into(),
            serde_json::Value::String(request.checkout_id),
        );
        params.insert(
            "expectedChecksum".into(),
            serde_json::Value::String(request.expected_checksum),
        );

        self.discard_working_tree = None;
        self.discard_working_tree_task = Some(cx.spawn(async move |this, cx| {
            let result = engine
                .client()
                .call(
                    methods::DISCARD_WORKING_TREE,
                    serde_json::Value::Object(params),
                )
                .await;
            this.update(cx, |shell, cx| {
                shell.discard_working_tree_task = None;
                shell.discard_working_tree = match result {
                    Ok(_) => None,
                    Err(error) => Some(DiscardWorkingTreeFlow::Failed(format!("{error}").into())),
                };
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn render_gate_card(
        &mut self,
        error: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = Theme::of(cx).for_settings_surface();
        let body = div()
            .flex()
            .flex_col()
            .items_center()
            .text_center()
            .gap(px(Theme::SPACE_MD))
            .child(
                div()
                    .text_size(crate::typography::ui_rems(14.0))
                    .text_color(theme.text_muted)
                    .child(SharedString::from(error.to_string())),
            )
            .child(
                crate::onboarding::ghost(&theme, "retry-engine", "Retry")
                    .on_click(cx.listener(|this, _, _, cx| this.retry_engine(cx))),
            )
            .into_any_element();
        crate::onboarding::render_page(
            crate::onboarding::PageParts {
                key: "gate-failed".into(),
                header: None,
                body,
                footer: None,
                fixed: false,
                backdrop: None,
                measure: None,
            },
            window,
        )
    }

    fn ensure_onboarding(&mut self, cx: &mut Context<Self>) {
        if self.onboarding.is_some() {
            return;
        }
        let Some(step) = self.onboarding_pending.take() else {
            return;
        };
        let state = self.state.clone();
        let onboarding = cx.new(|cx| crate::onboarding::Onboarding::new(state, step, cx));
        use crate::onboarding::OnboardingEvent;
        self._onboarding_subscriptions = vec![
            cx.subscribe(&onboarding, |this, _, event, cx| match *event {
                OnboardingEvent::Finish { add_project } => this.finish_onboarding(add_project, cx),
            }),
            cx.observe(&onboarding, |_, _, cx| cx.notify()),
        ];
        self.onboarding = Some(onboarding);
    }

    fn render_setup_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.ensure_onboarding(cx);
        let onboarding = self.onboarding.clone()?;
        let parts = onboarding.update(cx, |onboarding, cx| onboarding.page_parts(window, cx));
        Some(crate::onboarding::render_page(parts, window))
    }

    fn finish_onboarding(&mut self, add_project: bool, cx: &mut Context<Self>) {
        self.onboarding = None;
        self._onboarding_subscriptions.clear();
        settings::update(settings::SavePolicy::Immediate, cx, |s| {
            s.onboarding_completed = true;
        });
        if add_project {
            self.open_add_space(cx);
        }
        cx.notify();
    }

    fn motion_time(&self) -> std::time::Instant {
        #[cfg(test)]
        if let Some(now) = self.test_time {
            return now;
        }
        std::time::Instant::now()
    }

    fn panel_tween(&self, from: f32, to: f32) -> WidthTween {
        WidthTween {
            started: self.render_time.unwrap_or_else(|| self.motion_time()),
            ..WidthTween::panel(from, to)
        }
    }

    fn tween_elapsed(&self, started: std::time::Instant) -> Duration {
        self.render_time
            .unwrap_or_else(|| self.motion_time())
            .saturating_duration_since(started)
    }

    fn eval_tween(&self, tween: Option<WidthTween>, target: f32) -> f32 {
        let Some(WidthTween {
            from,
            to,
            started,
            duration,
            curve,
        }) = tween
        else {
            return target;
        };
        if self.reduced_motion {
            return target;
        }
        let raw = self.tween_elapsed(started).as_secs_f32() / duration.as_secs_f32();
        if raw >= 1.0 {
            return target;
        }
        self.motion_active.set(true);
        motion::lerp(from, to, curve.eval(raw))
    }

    fn ease_toward(&self, tween: Option<WidthTween>, target: f32) -> f32 {
        self.eval_tween(
            tween.map(|tween| WidthTween {
                to: target,
                ..tween
            }),
            target,
        )
    }

    fn eval_resize_edge_bounce(
        &self,
        bounce: Option<motion::ResizeEdgeBounce>,
        enabled: bool,
    ) -> f32 {
        let Some(bounce) = bounce else {
            return 0.0;
        };
        if self.reduced_motion || !enabled {
            return 0.0;
        }
        let total =
            Duration::from_millis(motion::RESIZE_EDGE_BOUNCE_MS).mul_f32(motion::speed_scale());
        let raw = self.tween_elapsed(bounce.started).as_secs_f32() / total.as_secs_f32();
        if raw >= 1.0 {
            return 0.0;
        }
        self.motion_active.set(true);
        motion::resize_bounce_offset(bounce.edge, raw)
    }

    pub(super) fn sidebar_now(&self) -> f32 {
        let fit = self.horizontal_fit();
        if !fit.sidebar {
            return self.fit_exit_width(0).unwrap_or(0.0);
        }
        let limit = self.sidebar_tween_limit(fit.sidebar_limit);

        (self
            .ease_toward(self.sidebar_tween, self.sidebar_target())
            .min(limit)
            + self.eval_resize_edge_bounce(
                self.sidebar_edge_bounce,
                !self.settings.sidebar_collapsed,
            ))
        .max(0.0)
    }

    fn right_now(&self, max: f32, cx: &App) -> f32 {
        self.ease_toward(self.right_tween, self.right_target(cx))
            .min(max)
            + self.eval_resize_edge_bounce(
                self.right_edge_bounce,
                self.right_pane_open(cx) && !self.right_pane_expanded,
            )
    }

    fn tween_active(&self, tween: Option<WidthTween>) -> bool {
        tween.is_some_and(|tween| {
            !self.reduced_motion && self.tween_elapsed(tween.started) < tween.duration
        })
    }

    fn active_tween_endpoints(&self, tween: Option<WidthTween>) -> Option<(f32, f32)> {
        tween
            .filter(|transition| {
                !self.reduced_motion && self.tween_elapsed(transition.started) < transition.duration
            })
            .map(|transition| (transition.from, transition.to))
    }

    fn right_pane_container(
        &self,
        target: f32,
        visible: f32,
        edge_offset: f32,
        inner: AnyElement,
    ) -> AnyElement {
        let content_width = self.right_content_width(target) + edge_offset;
        div()
            .id("right-panel")
            .debug_selector(|| "right-panel".into())
            .h_full()
            .flex_none()
            .relative()
            .overflow_hidden()
            .w(px(visible))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .h_full()
                    .w(px(content_width))
                    .child(inner),
            )
            .into_any_element()
    }

    fn titlebar_spacer(&self, container_pad: f32) -> Option<AnyElement> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let fullscreen = self.fullscreen.unwrap_or(false);

        let start = self.eval_tween(self.titlebar_tween, titlebar_cluster_start(fullscreen));
        let width = (start - container_pad).max(0.0);
        Some(div().flex_none().h_full().w(px(width)).into_any_element())
    }

    pub(super) fn title_bar_content_start(&self) -> f32 {
        let fullscreen = self.fullscreen.unwrap_or(false);
        let is_macos = cfg!(target_os = "macos");
        let cluster = self.eval_tween(
            self.titlebar_tween,
            cluster_buttons_start(is_macos, fullscreen, self.linux_left_caption_count()),
        );
        cluster + CLUSTER_BUTTONS_WIDTH + TITLEBAR_IDENTITY_GAP
    }

    fn render_title_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if !matches!(self.route, Route::PullRequests) {
            return self.render_session_title_bar(cx);
        }
        self.render_pull_request_title_bar(cx)
    }

    fn titlebar_drag_region(
        &self,
        id: &'static str,
        el: gpui::Div,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        el.id(id)
            .debug_selector(move || id.into())
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down_out(cx.listener(|this, _, _, _| this.titlebar_should_move = false))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.titlebar_should_move = false),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.titlebar_should_move = true),
            )
            .on_mouse_move(
                cx.listener(|this, event: &gpui::MouseMoveEvent, window, _| {
                    if this.titlebar_should_move && event.pressed_button == Some(MouseButton::Left)
                    {
                        this.titlebar_should_move = false;
                        window.start_window_move();
                    }
                }),
            )
            .on_click(|event, window, _| {
                if event.click_count() == 2 {
                    if cfg!(target_os = "macos") {
                        window.titlebar_double_click();
                    } else {
                        window.zoom_window();
                    }
                }
            })
    }

    fn render_titlebar_cluster(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).clone();
        let can_back = self.nav.can_back();
        let can_forward = self.nav.can_forward();

        let plus_alpha = self.titlebar_plus_alpha(cx);
        let show_plus = plus_alpha > 0.01;
        let over_artwork = settings::current(cx)
            .new_thread_composer_background
            .as_ref()
            .is_some_and(|background| std::path::Path::new(&background.path).is_file());
        let island_target = if matches!(self.route, Route::Chat)
            && (self.state.read(cx).selected_chat.is_none() || self.voice.read(cx).stage_open)
            && self.settings.sidebar_collapsed
            && over_artwork
        {
            1.0
        } else {
            0.0
        };

        match self.titlebar_island {
            None => self.titlebar_island = Some(WidthTween::new(island_target, island_target)),
            Some(previous) if previous.to != island_target => {
                let from = self.eval_tween(Some(previous), previous.to);
                self.titlebar_island = Some(WidthTween::new(from, island_target));
            }
            _ => {}
        }
        let island = self.eval_tween(self.titlebar_island, island_target);
        let (island_top, island_height) = titlebar_island_vertical_geometry(island);
        div()
            .absolute()
            .top_0()
            .left_0()
            .h(px(Theme::TITLEBAR_HEIGHT))
            .flex()
            .flex_row()
            .items_center()
            .pt(px(Theme::TITLEBAR_TOP_PAD))
            .px(px(TITLEBAR_CLUSTER_PAD))
            .child(
                div()
                    .absolute()
                    .left(px(6.0))
                    .right_0()
                    .top(px(island_top))
                    .h(px(island_height))
                    .opacity(island)
                    .children((island > 0.001).then(|| {
                        crate::frost::frosted(
                            12.0,
                            20.0,
                            div()
                                .size_full()
                                .rounded(px(12.0))
                                .bg(theme.glass_overlay())
                                .shadow_sm(),
                        )
                    })),
            )
            .children(self.titlebar_spacer(TITLEBAR_CLUSTER_PAD))
            .children((self.linux_left_caption_count() > 0).then(|| {
                div()
                    .flex_none()
                    .h_full()
                    .w(px(caption_buttons_width(self.linux_left_caption_count())))
            }))
            .child(window_control_button_with(
                "toggle-sidebar",
                icons::sidebar_glyph(
                    motion::state_t(
                        "toggle-sidebar",
                        !self.settings.sidebar_collapsed,
                        motion::GLYPH_STATE,
                        self.reduced_motion,
                    ),
                    false,
                    16.0,
                    theme.text_muted,
                ),
                ShortcutId::ToggleSidebar.label(),
                &theme,
                cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)),
            ))
            .child(
                div()
                    .ml(px(TITLEBAR_GROUP_GAP))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(TITLEBAR_CONTROL_GAP))
                    .child(nav_history_button(
                        "nav-back",
                        icons::ARROW_LEFT,
                        "Back",
                        can_back,
                        &theme,
                        cx.listener(|this, _, _, cx| this.navigate_back(cx)),
                    ))
                    .child(nav_history_button(
                        "nav-forward",
                        icons::ARROW_RIGHT,
                        "Forward",
                        can_forward,
                        &theme,
                        cx.listener(|this, _, _, cx| this.navigate_forward(cx)),
                    )),
            )
            .children(show_plus.then(|| {
                div()
                    .flex_none()
                    .ml(px(TITLEBAR_GROUP_GAP))
                    .opacity(plus_alpha)
                    .child(window_control_button(
                        "titlebar-new-session",
                        icons::PLUS,
                        ShortcutId::NewSession.label(),
                        &theme,
                        cx.listener(|this, _, _, cx| this.open_new_session(None, cx)),
                    ))
            }))
            .into_any_element()
    }

    fn render_sidebar_options_titlebar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let sidebar = self.sidebar_now();
        let reveal = (sidebar / self.sidebar_content_width().max(1.0)).clamp(0.0, 1.0);
        if reveal <= 0.01 {
            return None;
        }
        let cluster_end = self.eval_tween(
            self.titlebar_tween,
            cluster_buttons_start(
                cfg!(target_os = "macos"),
                self.fullscreen.unwrap_or(false),
                self.linux_left_caption_count(),
            ),
        ) + CLUSTER_BUTTONS_WIDTH
            + TITLEBAR_ACTION_SLOT_WIDTH * self.titlebar_plus_alpha(cx);
        let left = (sidebar - Theme::SPACE_SM - 24.0).max(cluster_end + TITLEBAR_GROUP_GAP);
        let theme = Theme::of(cx).clone();
        let trigger = self.render_sidebar_view_trigger(&theme, cx);
        Some(
            div()
                .absolute()
                .top_0()
                .left(px(left))
                .h(px(Theme::TITLEBAR_HEIGHT))
                .pt(px(Theme::TITLEBAR_TOP_PAD))
                .flex()
                .items_center()
                .opacity(reveal)
                .child(trigger)
                .into_any_element(),
        )
    }

    pub(super) fn titlebar_plus_alpha(&self, cx: &App) -> f32 {
        titlebar_new_session_alpha(&self.route, self.state.read(cx).selected_chat.is_some())
    }

    fn render_windows_caption_controls(&self, window: &Window, cx: &App) -> Option<AnyElement> {
        if !cfg!(target_os = "windows") {
            return None;
        }

        let theme = Theme::of(cx);
        let (maximize_id, maximize_glyph) = if window.is_maximized() {
            ("window-restore", "\u{e923}")
        } else {
            ("window-maximize", "\u{e922}")
        };
        Some(
            div()
                .id("windows-window-controls")
                .absolute()
                .top_0()
                .right_0()
                .h(px(Theme::TITLEBAR_HEIGHT))
                .flex()
                .flex_row()
                .font_family("Segoe Fluent Icons")
                .child(windows_caption_button(
                    "window-minimize",
                    "\u{e921}",
                    WindowControlArea::Min,
                    theme,
                    false,
                ))
                .child(windows_caption_button(
                    maximize_id,
                    maximize_glyph,
                    WindowControlArea::Max,
                    theme,
                    false,
                ))
                .child(windows_caption_button(
                    "window-close",
                    "\u{e8bb}",
                    WindowControlArea::Close,
                    theme,
                    true,
                ))
                .into_any_element(),
        )
    }

    #[cfg(target_os = "linux")]
    fn resolve_linux_captions(window: &Window, cx: &App) -> Option<gpui::WindowButtonLayout> {
        use gpui::{MAX_BUTTONS_PER_SIDE, WindowButton, WindowButtonLayout};
        if !matches!(
            window.window_decorations(),
            gpui::Decorations::Client { .. }
        ) {
            return None;
        }
        let layout = cx
            .button_layout()
            .unwrap_or_else(WindowButtonLayout::linux_default);
        let supported = window.window_controls();
        let filter_side = |side: [Option<WindowButton>; MAX_BUTTONS_PER_SIDE]| {
            let mut out = [None; MAX_BUTTONS_PER_SIDE];
            let mut i = 0;
            for button in side.into_iter().flatten() {
                let keep = match button {
                    WindowButton::Minimize => supported.minimize,
                    WindowButton::Maximize => supported.maximize,
                    WindowButton::Close => true,
                };
                if keep {
                    out[i] = Some(button);
                    i += 1;
                }
            }
            out
        };
        let layout = WindowButtonLayout {
            left: filter_side(layout.left),
            right: filter_side(layout.right),
        };
        (layout.left[0].is_some() || layout.right[0].is_some()).then_some(layout)
    }

    #[cfg(not(target_os = "linux"))]
    fn resolve_linux_captions(_window: &Window, _cx: &App) -> Option<gpui::WindowButtonLayout> {
        None
    }

    pub(super) fn linux_left_caption_count(&self) -> usize {
        self.linux_captions
            .map_or(0, |l| l.left.iter().flatten().count())
    }

    pub(super) fn linux_right_caption_count(&self) -> usize {
        self.linux_captions
            .map_or(0, |l| l.right.iter().flatten().count())
    }

    pub(super) fn titlebar_right_pad(&self, base: f32) -> f32 {
        titlebar_right_padding(
            cfg!(target_os = "windows"),
            self.linux_right_caption_count(),
            base,
        )
    }

    fn render_linux_caption_controls(&self, window: &Window, cx: &App) -> Vec<AnyElement> {
        let Some(layout) = self.linux_captions else {
            return Vec::new();
        };
        let theme = Theme::of(cx);
        let is_maximized = window.is_maximized();

        let strip = |buttons: &[Option<gpui::WindowButton>]| {
            div()
                .absolute()
                .top_0()
                .h(px(Theme::TITLEBAR_HEIGHT))
                .flex()
                .flex_row()
                .items_center()
                .pt(px(Theme::TITLEBAR_TOP_PAD))
                .gap(px(2.0))
                .px(px(10.0))
                .children(buttons.iter().flatten().map(|button| {
                    match button {
                        gpui::WindowButton::Minimize => linux_caption_button(
                            "window-minimize",
                            "Minimize",
                            icons::WINDOW_MINIMIZE,
                            false,
                            theme,
                            |_, window, _| window.minimize_window(),
                        )
                        .into_any_element(),
                        gpui::WindowButton::Maximize => {
                            let (id, label, icon_path) = if is_maximized {
                                ("window-restore", "Restore", icons::WINDOW_RESTORE)
                            } else {
                                ("window-maximize", "Maximize", icons::WINDOW_MAXIMIZE)
                            };
                            linux_caption_button(
                                id,
                                label,
                                icon_path,
                                false,
                                theme,
                                |_, window, _| window.zoom_window(),
                            )
                            .into_any_element()
                        }
                        gpui::WindowButton::Close => linux_caption_button(
                            "window-close",
                            "Close",
                            icons::CLOSE,
                            true,
                            theme,
                            |_, window, _| window.remove_window(),
                        )
                        .into_any_element(),
                    }
                }))
        };
        let mut out = Vec::new();
        if layout.left[0].is_some() {
            out.push(strip(&layout.left).left_0().into_any_element());
        }
        if layout.right[0].is_some() {
            out.push(strip(&layout.right).right_0().into_any_element());
        }
        out
    }

    #[cfg(target_os = "linux")]
    fn linux_csd_edges(window: &Window) -> (bool, bool, bool, bool) {
        match window.window_decorations() {
            gpui::Decorations::Client { tiling } => {
                (!tiling.top, !tiling.bottom, !tiling.left, !tiling.right)
            }
            gpui::Decorations::Server => (false, false, false, false),
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn linux_csd_edges(_window: &Window) -> (bool, bool, bool, bool) {
        (false, false, false, false)
    }

    fn linux_window_floating(window: &Window) -> bool {
        let (top, bottom, left, right) = Self::linux_csd_edges(window);
        top && bottom && left && right && cfg!(target_os = "linux")
    }

    pub(crate) fn window_corner_radius(window: &Window) -> f32 {
        if Self::linux_window_floating(window) {
            LINUX_WINDOW_CORNER_RADIUS
        } else {
            0.0
        }
    }

    fn render_linux_resize_borders(window: &Window) -> Vec<AnyElement> {
        let (top, bottom, left, right) = Self::linux_csd_edges(window);
        const EDGE: f32 = 6.0;
        const CORNER: f32 = 14.0;
        let mut out = Vec::new();
        macro_rules! strip {
            ($position:expr, $cursor:ident, $edge:expr) => {
                out.push(
                    $position
                        .$cursor()
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            cx.stop_propagation();
                            window.start_window_resize($edge);
                        })
                        .into_any_element(),
                );
            };
        }

        if top {
            strip!(
                div()
                    .absolute()
                    .top_0()
                    .left(px(CORNER))
                    .right(px(CORNER))
                    .h(px(EDGE)),
                cursor_ns_resize,
                gpui::ResizeEdge::Top
            );
        }
        if bottom {
            strip!(
                div()
                    .absolute()
                    .bottom_0()
                    .left(px(CORNER))
                    .right(px(CORNER))
                    .h(px(EDGE)),
                cursor_ns_resize,
                gpui::ResizeEdge::Bottom
            );
        }
        if left {
            strip!(
                div()
                    .absolute()
                    .left_0()
                    .top(px(CORNER))
                    .bottom(px(CORNER))
                    .w(px(EDGE)),
                cursor_ew_resize,
                gpui::ResizeEdge::Left
            );
        }
        if right {
            strip!(
                div()
                    .absolute()
                    .right_0()
                    .top(px(CORNER))
                    .bottom(px(CORNER))
                    .w(px(EDGE)),
                cursor_ew_resize,
                gpui::ResizeEdge::Right
            );
        }

        if top && left {
            strip!(
                div().absolute().top_0().left_0().size(px(CORNER)),
                cursor_nwse_resize,
                gpui::ResizeEdge::TopLeft
            );
        }
        if top && right {
            strip!(
                div().absolute().top_0().right_0().size(px(CORNER)),
                cursor_nesw_resize,
                gpui::ResizeEdge::TopRight
            );
        }
        if bottom && left {
            strip!(
                div().absolute().bottom_0().left_0().size(px(CORNER)),
                cursor_nesw_resize,
                gpui::ResizeEdge::BottomLeft
            );
        }
        if bottom && right {
            strip!(
                div().absolute().bottom_0().right_0().size(px(CORNER)),
                cursor_nwse_resize,
                gpui::ResizeEdge::BottomRight
            );
        }
        out
    }

    fn render_sidebar(&mut self, _cx: &mut Context<Self>) -> AnyElement {
        let inner = self.sidebar_pane.clone().cached(
            gpui::StyleRefinement::default()
                .w(px(self.sidebar_content_width()))
                .h_full()
                .flex_none(),
        );

        div()
            .id("sidebar-column")
            .debug_selector(|| "sidebar-column".into())
            .h_full()
            .flex_none()
            .overflow_hidden()
            .w(px(self.sidebar_now()))
            .child(div().h_full().pt(px(Theme::TITLEBAR_HEIGHT)).child(inner))
            .into_any_element()
    }

    fn sidebar_tone(width: f32, border_color: gpui::Hsla, window: &Window) -> Option<gpui::Div> {
        let window_corner = Self::window_corner_radius(window);
        (width > 0.5).then(|| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(px(width))
                .when(window_corner > 0.0, |el| {
                    if width >= 2.0 * window_corner {
                        el.rounded_tl(px(window_corner))
                            .rounded_bl(px(window_corner))
                    } else {
                        el.top(px(window_corner)).bottom(px(window_corner))
                    }
                })
                .bg(crate::theme::wash(0.05))
                .border_r_1()
                .border_color(border_color)
        })
    }

    fn render_settings_page(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let section = section.canonical();
        let theme = Theme::of(cx).for_settings_surface();
        if self.settings_focus_pending {
            self.settings_focus_pending = false;
            self.settings_return_focus = window.focused(cx);

            window.focus(&self.settings_focus, cx);
        }
        let sidebar_width = self.settings.sidebar_width;

        settings::widgets::set_sidebar_width(sidebar_width, cx);
        let search_field = self.render_settings_search_field(&theme, window, cx);
        let nav = if self.settings_searching(cx) {
            self.render_settings_search_results(&theme, cx)
        } else {
            self.render_settings_nav(section, &theme, window, cx)
        };

        let footer_theme = Theme::of(cx).clone();
        let footer = self.render_sidebar_footer_row(&footer_theme, cx);
        let outlet = self.settings_outlet(section, window, cx);
        let back = settings::widgets::section_tab(
            &theme,
            false,
            0.0,
            "settings-back",
            "settings-back-hover",
        )
        .role(gpui::Role::Button)
        .aria_label("Back")
        .tab_index(0)
        .focus_visible(|s| s.border_2().border_color(theme.accent))
        .cursor_pointer()
        .on_click(cx.listener(|this, _, _, cx| this.close_settings(cx)))
        .child(
            icon(icons::ARROW_LEFT)
                .size(px(16.0))
                .text_color(motion::hover_blend(
                    "settings-back-hover",
                    theme.text_muted,
                    theme.text,
                )),
        )
        .child("Back")
        .w_full()
        .debug_selector(|| "settings-back".into())
        .occlude();
        let titlebar = self.titlebar_drag_region(
            "settings-titlebar",
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(Theme::TITLEBAR_HEIGHT)),
            cx,
        );
        let column_top = Some(
            div()
                .flex_none()
                .pt(px(Theme::SPACE_SM))
                .px(px(Theme::SPACE_SM))
                .child(back)
                .into_any_element(),
        );
        let settings_root = div()
            .id("settings-page")
            .role(gpui::Role::Group)
            .aria_label("Settings")
            .track_focus(&self.settings_focus)
            .tab_group()
            .tab_stop(false)
            .size_full()
            .flex()
            .flex_row()
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let key = &event.keystroke.key;
                let modifiers = event.keystroke.modifiers;
                if key == "escape" {
                    if !this.dismiss_settings_escape_surface(cx) {
                        this.close_settings(cx);
                    }
                    cx.stop_propagation();
                } else if key == "f"
                    && modifiers.secondary()
                    && modifiers.number_of_modifiers() == 1
                {
                    if !this.settings_escape_surface_open(cx) {
                        this.focus_settings_search(window, cx);
                    }
                    cx.stop_propagation();
                } else if key == "tab" {
                    move_settings_focus(
                        &this.settings_focus,
                        &this.settings_end_focus,
                        event.keystroke.modifiers.shift,
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .w(px(sidebar_width))
                    .h_full()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .when(cfg!(target_os = "macos"), |column| {
                        column.pt(px(Theme::TITLEBAR_HEIGHT))
                    })
                    .children(column_top)
                    .child(
                        div()
                            .flex_none()
                            .px(px(Theme::SPACE_SM))
                            .pt(px(Theme::SPACE_SM))
                            .child(search_field),
                    )
                    .child(div().flex_1().min_h_0().child(nav))
                    .child(div().p(px(Theme::SPACE_SM)).flex_none().child(footer)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .opacity(self.voice_stage_underlay_opacity(cx))
                    .child(div().flex_1().min_h_0().child(outlet)),
            )
            .child(
                div()
                    .id("settings-focus-end")
                    .track_focus(&self.settings_end_focus)
                    .tab_index(0)
                    .tab_stop(false),
            )
            .into_any_element();
        div()
            .size_full()
            .relative()
            .child(titlebar)
            .child(settings_root)
            .into_any_element()
    }

    fn render_settings_nav(
        &mut self,
        section: SettingsSection,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        settings::widgets::scroll_faded(
            "settings-nav-scroll",
            div()
                .id("settings-sections")
                .role(gpui::Role::TabList)
                .aria_label("Settings sections")
                .w_full()
                .overflow_y_scroll()
                .h_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_none()
                        .px(px(Theme::SPACE_SM))
                        .pt(px(Theme::SPACE_SM))
                        .pb(px(Theme::SPACE_SM))
                        .flex()
                        .flex_col()
                        .gap(px(SIDEBAR_LIST_GAP))
                        .children(
                            SettingsSection::ALL
                                .into_iter()
                                .filter(|item| item.shown_in_nav())
                                .map(|item| {
                                    let index = SettingsSection::ALL
                                        .iter()
                                        .position(|s| *s == item)
                                        .unwrap();
                                    let selected = item == section;
                                    let key = format!("settings-nav-{}", item.label());
                                    let hover_key = format!("{key}-hover");
                                    let selection_t = settings::widgets::tab_selection_t(
                                        window,
                                        format!("{key}-selection"),
                                        selected,
                                        motion::reduced_motion(cx),
                                    );
                                    let tab_text = motion::hover_blend(
                                        &hover_key,
                                        motion::mix(theme.text_muted, theme.text, selection_t),
                                        theme.text,
                                    );
                                    settings::widgets::section_tab(
                                        theme,
                                        selected,
                                        selection_t,
                                        key.clone(),
                                        hover_key,
                                    )
                                    .role(gpui::Role::Tab)
                                    .aria_label(item.label())
                                    .aria_selected(selected)
                                    .track_focus(
                                        &self.settings_nav_focus[index].clone().tab_stop(selected),
                                    )
                                    .tab_index(0)
                                    .tab_stop(selected)
                                    .on_key_down(cx.listener(
                                        move |this, event: &gpui::KeyDownEvent, window, cx| {
                                            let items: Vec<_> = SettingsSection::ALL
                                                .into_iter()
                                                .filter(|s| s.shown_in_nav())
                                                .collect();
                                            let current =
                                                items.iter().position(|s| *s == item).unwrap_or(0);
                                            let next = match event.keystroke.key.as_str() {
                                                "up" | "left" => {
                                                    (current + items.len() - 1) % items.len()
                                                }
                                                "down" | "right" => (current + 1) % items.len(),
                                                "home" => 0,
                                                "end" => items.len() - 1,
                                                _ => return,
                                            };
                                            let target = items[next];
                                            this.open_settings(target, cx);
                                            let index = SettingsSection::ALL
                                                .iter()
                                                .position(|s| *s == target)
                                                .unwrap();
                                            window.focus(&this.settings_nav_focus[index], cx);
                                            cx.stop_propagation();
                                        },
                                    ))
                                    .focus_visible(|s| s.border_2().border_color(theme.accent))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_settings(item, cx)
                                    }))
                                    .child(icon(item.icon()).size(px(16.0)).text_color(tab_text))
                                    .child(SharedString::from(item.label()))
                                }),
                        ),
                ),
        )
        .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_chat_row(
        &self,
        id: String,
        title: SharedString,
        time_ago: SharedString,
        space_name: SharedString,
        branch: Option<SharedString>,
        change_request: Option<space_proto::ChangeRequestSummary>,
        harness: Option<space_proto::HarnessId>,
        status: space_proto::ChatIndicator,
        selected: bool,
        archived: bool,
        preview: bool,
        drag: Option<SidebarSessionDrag>,

        jump_label: Option<SharedString>,

        project_icon: bool,
        search_query: Option<&str>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row_id = if search_query.is_some() {
            format!("palette-chat-{id}")
        } else {
            format!("chat-{id}")
        };
        let pr_device = self
            .state
            .read(cx)
            .chats
            .iter()
            .find(|chat| chat.id == id)
            .map(|chat| chat.device_id.clone());
        let compact = search_query.is_none() && self.settings.sidebar_compact;
        let pr_surface = if search_query.is_some() {
            crate::change_requests::ChangeRequestBadgeSurface::Sidebar
        } else {
            crate::change_requests::ChangeRequestBadgeSurface::SessionRow
        };
        let show_label = search_query.is_some() || self.settings.sidebar_show_project_label;
        let host = self
            .state
            .read(cx)
            .chats
            .iter()
            .find(|chat| chat.id == id)
            .map(|chat| chat.device_id.clone());
        let remote = host
            .as_deref()
            .is_some_and(|host| self.state.read(cx).local_device_id.as_deref() != Some(host));

        let remote_glyph = icons::REMOTE_SERVER;
        let project_icon = (project_icon && search_query.is_none())
            .then(|| self.render_project_icon(&id, SIDEBAR_ACTIVE_HARNESS_ICON_SIZE, selected, cx));
        let corner_hovered = !preview && self.chat_status_hover.as_deref() == Some(row_id.as_str());
        let archived_muted = archived && search_query.is_none() && !selected && !corner_hovered;
        let project_icon = project_icon.map(|icon| {
            div()
                .flex_none()
                .opacity(if archived_muted { 0.4 } else { 1.0 })
                .child(icon)
                .into_any_element()
        });
        let content_id = id.clone();

        let (queued, undelivered) = {
            let now = Utc::now();
            let state = self.state.read(cx);
            (
                state.send_queued(&id, now),
                state.send_undelivered(&id, now),
            )
        };
        let status_color = if undelivered {
            theme.danger
        } else if queued {
            theme.warning
        } else {
            spaces::status_dot_color(status, theme)
        };
        let status_label: Option<&'static str> = if undelivered {
            Some("Failed")
        } else if queued {
            Some("Queued")
        } else {
            match status {
                space_proto::ChatIndicator::Working => Some("Working"),
                space_proto::ChatIndicator::AwaitingInput => Some("Input"),
                space_proto::ChatIndicator::Errored => Some("Failed"),
                space_proto::ChatIndicator::Completed => Some("Done"),
                space_proto::ChatIndicator::Idle => None,
            }
        };
        let shows_metadata = branch.is_some() || change_request.is_some();
        let queued = queued && !undelivered;
        let working = status == space_proto::ChatIndicator::Working && !queued && !undelivered;

        let running_subagents = self.state.read(cx).running_subagents_for(&id, Utc::now());
        let subagent_pill = |suffix: &str| {
            (running_subagents > 0).then(|| {
                crate::running_pill::running_pill(
                    format!("{row_id}-subagents-{suffix}"),
                    running_subagents,
                    theme,
                )
            })
        };
        let compact_status = compact.then(|| {
            let glyph = if working {
                loaders::mini_glyph_spinner(
                    format!("{row_id}-working"),
                    2.0,
                    theme.glyph,
                    self.sidebar_pane.entity_id(),
                    cx,
                )
                .into_any_element()
            } else if status == space_proto::ChatIndicator::Completed && !queued && !undelivered {
                icon(icons::CHECK)
                    .size(px(11.0))
                    .text_color(status_color)
                    .into_any_element()
            } else {
                div()
                    .size(px(6.0))
                    .rounded_full()
                    .bg(status_color)
                    .into_any_element()
            };
            div()
                .id(SharedString::from(format!("{row_id}-status")))
                .debug_selector({
                    let id = id.clone();
                    move || format!("chat-status-{id}")
                })
                .size(px(13.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .aria_label(status_label.unwrap_or("Idle"))
                .child(glyph)
                .into_any_element()
        });
        let compact_jump_label = compact.then(|| jump_label.clone()).flatten();
        let corner_body: AnyElement = if let Some(label) = jump_label.filter(|_| !compact) {
            div()
                .flex_none()
                .whitespace_nowrap()
                .font_family(crate::popover::KEY_GLYPH_FONT)
                .text_size(crate::typography::ui_rems(11.0))
                .text_color(theme.text_muted.opacity(0.5))
                .child(label)
                .into_any_element()
        } else if corner_hovered {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .h(px(18.0))
                .when(!compact, |el| {
                    el.px(px(4.0))
                        .mr(px(-4.0))
                        .rounded(px(5.0))
                        .bg(crate::theme::wash(0.10))
                        .hover(|s| s.bg(crate::theme::wash(0.18)))
                })
                .child(
                    icon(if archived {
                        icons::ARCHIVE_UP_MINIMALISTIC
                    } else {
                        icons::ARCHIVE_MINIMALISTIC
                    })
                    .size(px(if compact {
                        SIDEBAR_ACTIVE_HARNESS_ICON_SIZE
                    } else {
                        11.0
                    }))
                    .flex_none()
                    .text_color(theme.text_muted),
                )
                .when(!compact, |el| {
                    el.child(
                        div()
                            .text_size(crate::typography::ui_rems(10.0))
                            .text_color(theme.text_muted)
                            .child(SharedString::from(if archived {
                                "Unarchive"
                            } else {
                                "Archive"
                            })),
                    )
                })
                .into_any_element()
        } else if compact {
            if remote {
                icon(remote_glyph)
                    .size(px(SIDEBAR_ACTIVE_HARNESS_ICON_SIZE))
                    .text_color(theme.text_muted.opacity(0.5))
                    .into_any_element()
            } else {
                div().into_any_element()
            }
        } else {
            match status_label {
                Some(label) => {
                    let glyph: AnyElement = if status == space_proto::ChatIndicator::Completed {
                        icon(icons::CHECK)
                            .size(px(11.0))
                            .flex_none()
                            .text_color(status_color)
                            .into_any_element()
                    } else if working {
                        loaders::mini_glyph_spinner(
                            format!("{row_id}-working"),
                            2.0,
                            theme.glyph,
                            self.sidebar_pane.entity_id(),
                            cx,
                        )
                        .into_any_element()
                    } else {
                        div()
                            .size(px(6.0))
                            .flex_none()
                            .rounded_full()
                            .bg(status_color)
                            .into_any_element()
                    };
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .children(subagent_pill("label"))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.0))
                                .child(glyph)
                                .child(
                                    div()
                                        .text_size(crate::typography::ui_rems(10.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(status_color)
                                        .child(SharedString::from(label)),
                                ),
                        )
                        .into_any_element()
                }
                None => div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(crate::typography::ui_rems(10.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .children(subagent_pill("idle"))
                    .child(time_ago.clone())
                    .into_any_element(),
            }
        };

        let corner: AnyElement = {
            let archive_id = id.clone();
            div()
                .id(SharedString::from(format!("{row_id}-corner")))
                .debug_selector({
                    let row_id = row_id.clone();
                    move || format!("{row_id}-corner")
                })
                .aria_label(if corner_hovered {
                    if archived { "Unarchive" } else { "Archive" }
                } else {
                    if compact {
                        if remote {
                            "Remote session"
                        } else {
                            "Session actions"
                        }
                    } else {
                        status_label.unwrap_or("Idle")
                    }
                })
                .when(compact, |el| el.w(px(18.0)).justify_center())
                .flex_none()
                .h(px(14.0))
                .flex()
                .items_center()
                .when(!preview, |el| el.cursor_pointer())
                .when(corner_hovered, |el| {
                    el.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.dismiss_session_card(cx);
                            cx.stop_propagation();
                        }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.chat_hover_resync = true;
                        this.set_chat_archived(archive_id.clone(), !archived, cx);
                    }))
                    .tooltip(crate::settings::widgets::text_tooltip_above(if archived {
                        "Unarchive session"
                    } else {
                        ShortcutId::ArchiveSession.label()
                    }))
                })
                .child(corner_body)
                .into_any_element()
        };
        let mut corner = Some(corner);
        let (hover, text) = (theme.glass_hover(), theme.text);
        let selected_wash = crate::theme::glass_selected_bg();
        let subline = if search_query.is_some() {
            theme.text_muted
        } else {
            theme.text_muted.opacity(0.5)
        };
        let select_id = id.clone();
        let menu_id = id.clone();
        let search_query_none = search_query.is_none();
        let rename_input = (search_query_none && !preview)
            .then(|| self.rename_input_for(&id, ChatRenameSurface::Sidebar))
            .flatten();

        let hover_card = (search_query_none
            && !preview
            && rename_input.is_none()
            && self.session_hover_card.shown() == Some(id.as_str()))
        .then(|| self.render_session_hover_card(&id, time_ago.clone(), cx));
        let card_id = id.clone();

        let fade_key = format!("{row_id}-hover");
        let rest_bg = if selected {
            selected_wash
        } else {
            crate::theme::wash(0.0)
        };

        let hover_bg = if selected { selected_wash } else { hover };
        let rest_text = if selected || search_query.is_some() {
            text
        } else if archived {
            text.opacity(0.55)
        } else {
            text.opacity(0.8)
        };
        div()
            .id(SharedString::from(row_id.clone()))
            .group("sidebar-session-row")
            .debug_selector({
                let row_id = row_id.clone();
                move || row_id.clone()
            })
            .h(px(sidebar_row_height(
                compact,
                show_label,
                branch.is_some(),
                change_request.is_some(),
            )))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .rounded(px(if search_query.is_some() {
                popover::PALETTE_ITEM_RADIUS
            } else {
                8.0
            }))
            .px(px(Theme::SPACE_SM))
            .py(px(6.0))
            .text_color(motion::hover_blend(&fade_key, rest_text, text))
            .bg(motion::hover_blend(&fade_key, rest_bg, hover_bg))
            .when(!preview, |el| {
                el.on_hover({
                    let fade_hover = motion::hover_listener(fade_key.clone());
                    let hover_id = row_id.clone();
                    cx.listener(move |this, hovered: &bool, window, cx| {
                        fade_hover(hovered, window, cx);
                        this.chat_hover_resync = false;
                        if search_query_none {
                            this.hover_session_card(&card_id, *hovered, cx);
                        }
                        if *hovered {
                            if this.chat_status_hover.as_deref() != Some(hover_id.as_str()) {
                                this.chat_status_hover = Some(hover_id.clone());
                                cx.notify();
                            }
                        } else if this.chat_status_hover.as_deref() == Some(hover_id.as_str()) {
                            this.chat_status_hover = None;
                            cx.notify();
                        }
                    })
                })
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.dismiss_session_card(cx)),
                )
                .on_scroll_wheel(cx.listener(|this, _, _, cx| this.dismiss_session_card(cx)))
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                    if event.click_count() >= 2 && search_query_none {
                        this.open_rename_chat(select_id.clone(), cx);
                    } else {
                        this.open_chat(select_id.clone(), cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        this.dismiss_session_card(cx);
                        this.chat_menu.open(ChatMenuState {
                            tab: None,
                            chat_id: menu_id.clone(),
                            position: event.position,
                            page: ChatMenuPage::Root,
                        });
                        cx.notify();
                    }),
                )
            })
            .when_some(drag, |el, payload| {
                let shell = cx.entity();
                el.on_drag(payload, move |payload, point, window, cx| {
                    shell.update(cx, |shell, cx| {
                        shell.begin_sidebar_session_transfer(payload, point, window, cx);
                    });
                    cx.stop_propagation();
                    cx.new(|_| DragGhost)
                })
            })
            .when(
                rename_input.is_some() && self.chat_rename_revealing(),
                |el| {
                    let shell = cx.weak_entity();
                    el.child(
                        gpui::canvas(
                            |_, _, _| {},
                            move |bounds, _, window, cx| {
                                window.defer(cx, move |_, cx| {
                                    shell
                                        .update(cx, |this, cx| {
                                            this.keep_rename_row_in_view(bounds, cx)
                                        })
                                        .ok();
                                });
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                },
            )
            .when(self.chat_hover_resync && !preview, |el| {
                let shell = cx.weak_entity();
                let row_id = row_id.clone();
                el.child(
                    gpui::canvas(
                        |bounds, window, _| {
                            window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal)
                        },
                        move |_, hitbox, window, cx| {
                            let hovered = hitbox.is_hovered(window) && !cx.has_active_drag();
                            if hovered == corner_hovered {
                                return;
                            }
                            window.defer(cx, move |_, cx| {
                                shell
                                    .update(cx, |this, cx| {
                                        this.sync_chat_row_hover(row_id, hovered, cx)
                                    })
                                    .ok();
                            });
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
            })
            .when(
                !preview
                    && search_query_none
                    && rename_input.is_none()
                    && self.session_hover_card.target() == Some(id.as_str()),
                |el| {
                    let shell = cx.weak_entity();
                    let chat_id = id.clone();
                    el.child(
                        gpui::canvas(
                            |bounds, window, _| {
                                window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal)
                            },
                            move |_, hitbox, window, cx| {
                                if hitbox.is_hovered(window) {
                                    return;
                                }
                                window.defer(cx, move |_, cx| {
                                    shell
                                        .update(cx, |this, cx| {
                                            this.hover_session_card(&chat_id, false, cx)
                                        })
                                        .ok();
                                });
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                },
            )
            .children(hover_card)
            .when(!compact && show_label, |el| {
                el.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(Theme::SPACE_SM))
                        .child(sidebar_faded_label(
                            format!("chat-device-{content_id}").into(),
                            true,
                            div()
                                .text_size(crate::typography::ui_rems(11.0))
                                .line_height(px(14.0))
                                .text_color(subline)
                                .child(popover::search_highlight(space_name, search_query, theme)),
                        ))
                        .child(div().text_color(subline).children(corner.take())),
                )
            })
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(if compact {
                        4.0
                    } else {
                        SIDEBAR_ACTIVE_HARNESS_TITLE_GAP
                    }))
                    .children(compact_status)
                    .when_some(
                        harness.map(crate::pickers::harness_brand_icon),
                        |el, (path, tint)| {
                            el.child(
                                icon(path)
                                    .size(px(SIDEBAR_ACTIVE_HARNESS_ICON_SIZE))
                                    .flex_none()
                                    .text_color(
                                        tint.unwrap_or(subline).opacity(if archived_muted {
                                            0.4
                                        } else {
                                            0.8
                                        }),
                                    ),
                            )
                        },
                    )
                    .children(project_icon)
                    .child(match rename_input {
                        Some(input) => chat_title_editor(
                            format!("chat-title-editor-{content_id}").into(),
                            input,
                            theme,
                        ),
                        None => sidebar_faded_label(
                            format!("chat-title-{content_id}").into(),
                            true,
                            div()
                                .text_size(crate::typography::ui_rems(13.0))
                                .line_height(px(17.0))
                                .child(popover::search_highlight(title, search_query, theme)),
                        )
                        .into_any_element(),
                    })
                    .when(!compact && !show_label && remote, |el| {
                        el.child(
                            icon(remote_glyph)
                                .size(px(SIDEBAR_ACTIVE_HARNESS_ICON_SIZE))
                                .flex_none()
                                .text_color(subline),
                        )
                    })
                    .when(!compact && !show_label, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .text_color(subline)
                                .children(corner.take()),
                        )
                    })
                    .when(compact, |el| {
                        let show_legend = compact_jump_label.is_some();
                        let show_archive = corner_hovered && !show_legend && !preview;

                        let text_hint = compact_jump_label
                            .as_ref()
                            .is_some_and(|label| label.chars().count() > 3);

                        let pill = (!show_legend && !show_archive)
                            .then(|| subagent_pill("compact"))
                            .flatten();
                        let archive_id = id.clone();
                        el.children(change_request.clone().map(|summary| {
                            if preview {
                                crate::change_requests::pull_request_badge_preview(
                                    format!("{row_id}-compact-pr").into(),
                                    summary,
                                    pr_surface,
                                    theme,
                                )
                            } else {
                                crate::change_requests::pull_request_badge(
                                    format!("{row_id}-compact-pr").into(),
                                    summary,
                                    pr_surface,
                                    pr_device.clone(),
                                    theme,
                                )
                            }
                        }))
                        .child(
                            div()
                                .id(SharedString::from(format!("{row_id}-corner")))
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("chat-time-{id}")
                                })
                                .when(text_hint, |el| {
                                    el.min_w(crate::typography::ui_rems(COMPACT_JUMP_HINT_WIDTH))
                                })
                                .when(!text_hint, |el| el.min_w(px(30.0)))
                                .h(px(14.0))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_end()
                                .aria_label(if show_archive {
                                    if archived { "Unarchive" } else { "Archive" }
                                } else {
                                    "Session time"
                                })
                                .when(show_archive, |el| {
                                    el.cursor_pointer()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                this.dismiss_session_card(cx);
                                                cx.stop_propagation();
                                            }),
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.chat_hover_resync = true;
                                            this.set_chat_archived(
                                                archive_id.clone(),
                                                !archived,
                                                cx,
                                            );
                                        }))
                                        .tooltip(crate::settings::widgets::text_tooltip_above(
                                            if archived {
                                                "Unarchive session"
                                            } else {
                                                ShortcutId::ArchiveSession.label()
                                            },
                                        ))
                                })
                                .child(if show_archive {
                                    icon(if archived {
                                        icons::ARCHIVE_UP_MINIMALISTIC
                                    } else {
                                        icons::ARCHIVE_MINIMALISTIC
                                    })
                                    .size(px(SIDEBAR_ACTIVE_HARNESS_ICON_SIZE))
                                    .flex_none()
                                    .text_color(theme.text_muted)
                                    .into_any_element()
                                } else if let Some(pill) = pill {
                                    pill
                                } else {
                                    div()
                                        .whitespace_nowrap()
                                        .text_right()
                                        .text_size(crate::typography::ui_rems(11.0))
                                        .text_color(subline)
                                        .child(compact_jump_label.unwrap_or(time_ago))
                                        .into_any_element()
                                }),
                        )
                    }),
            )
            .when(!compact && shows_metadata, |row| {
                row.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .when_some(branch, |el, branch| {
                            el.child(
                                icon(icons::GIT_BRANCH)
                                    .size(px(11.0))
                                    .flex_none()
                                    .text_color(subline),
                            )
                            .child(sidebar_faded_label(
                                format!("chat-branch-{content_id}").into(),
                                false,
                                div()
                                    .text_size(crate::typography::ui_rems(11.0))
                                    .line_height(px(14.0))
                                    .text_color(subline)
                                    .child(popover::search_highlight(branch, search_query, theme)),
                            ))
                        })
                        .child(div().flex_1().min_w_0())
                        .when_some(change_request, |el, summary| {
                            el.child(if preview {
                                crate::change_requests::pull_request_badge_preview(
                                    format!("{row_id}-pr").into(),
                                    summary,
                                    pr_surface,
                                    theme,
                                )
                            } else {
                                crate::change_requests::pull_request_badge_with_query(
                                    format!("{row_id}-pr").into(),
                                    summary,
                                    pr_surface,
                                    search_query,
                                    pr_device.clone(),
                                    theme,
                                )
                            })
                        }),
                )
            })
            .into_any_element()
    }

    fn render_pinned_session_group(
        items: Vec<AnyElement>,
        extra_gap: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = items.len();
        let row_centers = std::rc::Rc::new(std::cell::RefCell::new(Vec::<Pixels>::new()));
        div()
            .on_children_prepainted({
                let row_centers = row_centers.clone();
                move |bounds, _, _| {
                    *row_centers.borrow_mut() = bounds.iter().map(|row| row.center().y).collect();
                }
            })
            .id("sidebar-pinned-sessions")
            .flex()
            .flex_col()
            .gap(px(SIDEBAR_LIST_GAP))
            .on_drag_move::<SidebarSessionDrag>(cx.listener(
                move |this, event: &gpui::DragMoveEvent<SidebarSessionDrag>, _, cx| {
                    let payload = event.drag(cx).clone();
                    if !event.bounds.contains(&event.event.position)
                        || !this.sidebar_scroll.bounds().contains(&event.event.position)
                        || payload.visible_ids.len() != count
                    {
                        return;
                    }
                    let rel_y = f32::from(event.event.position.y) - f32::from(event.bounds.top());
                    if !payload.visible_ids.contains(&payload.chat_id) {
                        let top =
                            f32::from(event.bounds.bottom() - this.sidebar_scroll.bounds().top())
                                - extra_gap
                                + SIDEBAR_LIST_GAP
                                - f32::from(this.sidebar_scroll.offset().y);
                        if let Some(drag) = this.sidebar_session_transfer.as_mut() {
                            drag.preview = Some(SidebarSessionGap {
                                group: "pinned".into(),
                                index: count,
                                pinned: true,
                                top,
                            });
                        }
                    }
                    if payload.visible_ids.contains(&payload.chat_id)
                        && let Some(over) =
                            spaces::row_drop_index(rel_y, &this.sidebar_pinned_heights, false)
                    {
                        this.update_pinned_session_drag(&payload, over, cx);
                    }
                },
            ))
            .on_drop::<SidebarSessionDrag>(cx.listener(
                move |this, payload: &SidebarSessionDrag, window, cx| {
                    if payload.visible_ids.len() == count {
                        let index = this
                            .sidebar_session_transfer
                            .as_ref()
                            .filter(|_| !payload.visible_ids.contains(&payload.chat_id))
                            .and_then(|drag| drag.preview.as_ref())
                            .filter(|gap| gap.pinned)
                            .map(|gap| gap.index)
                            .or_else(|| this.pinned_session_drag.as_ref().map(|drag| drag.over))
                            .unwrap_or_else(|| {
                                row_centers
                                    .borrow()
                                    .iter()
                                    .position(|center| window.mouse_position().y < *center)
                                    .unwrap_or(count)
                            });
                        this.finish_sidebar_session_transfer(
                            payload,
                            SidebarSessionDrop::Pinned(index),
                            cx,
                        );
                    } else {
                        this.cancel_sidebar_session_transfer(cx);
                    }
                },
            ))
            .children(items)
            .when(extra_gap > 0.0, |el| {
                let height = extra_gap - if count > 0 { SIDEBAR_LIST_GAP } else { 0.0 };
                el.child(
                    div()
                        .flex_none()
                        .h(px(height.max(0.0)))
                        .mb(px(height.min(0.0))),
                )
            })
            .into_any_element()
    }

    fn render_connection_pill(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (caption, warning) = connection_pill_caption(&self.state.read(cx).connectivity)?;
        let label: SharedString = caption.into();
        let glyph = if warning {
            div()
                .size(px(5.0))
                .rounded_full()
                .bg(theme.warning)
                .into_any_element()
        } else {
            loaders::mini_mono_spinner(
                "connection-spinner",
                2.0,
                theme.text_muted,
                self.sidebar_pane.entity_id(),
                cx,
            )
            .into_any_element()
        };
        Some(
            crate::motion::fade_in(
                "connection-pill",
                div()
                    .id("connection-pill")
                    .mx(px(Theme::SPACE_SM + 4.0))
                    .mb(px(Theme::SPACE_SM))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(glyph)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(crate::typography::ui_rems(11.0))
                            .text_color(theme.text_faint)
                            .child(label),
                    ),
            )
            .into_any_element(),
        )
    }

    fn render_chat_sidebar(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        self.reconcile_session_hover_card(cx);
        if self.sidebar_session_transfer.as_ref().is_some_and(|drag| {
            !cx.has_active_drag() || !self.sidebar_session_transfer_is_valid(&drag.payload, cx)
        }) {
            self.cancel_sidebar_session_transfer(cx);
        }

        if self.pinned_session_drag.is_some()
            && (!cx.has_active_drag() || !self.pinned_session_drag_is_valid(cx))
        {
            self.cancel_pinned_session_drag(cx);
        }
        if self.sidebar_section_drag.is_some()
            && (!cx.has_active_drag() || !self.sidebar_section_drag_is_valid(cx))
        {
            self.cancel_sidebar_section_drag(cx);
        }

        let session_rows = self.render_active_rows(theme, cx);
        let moving_row = session_rows
            .moving_row
            .map(|(row, height)| self.render_moving_sidebar_session(row, height, theme));
        let pinned_count = session_rows.pinned_count;
        let custom_count = session_rows.custom_count;
        let regular_start = pinned_count + custom_count;
        let mut keyed = session_rows.rows;
        let regular_count = session_rows.regular_count;
        let ungrouped = self.settings.sidebar_organization == SidebarOrganization::InOneList;
        let regular_body_height = spaces::SIDEBAR_DISCLOSURE_BODY_INSET
            + keyed
                .iter()
                .skip(regular_start)
                .map(|(_, height, _)| height)
                .sum::<f32>()
            + SIDEBAR_LIST_GAP * keyed.len().saturating_sub(regular_start + 1) as f32;
        let regular_body_height =
            if keyed.len() == regular_start && self.sidebar_session_transfer.is_some() {
                spaces::SIDEBAR_DISCLOSURE_BODY_INSET
                    + 48.0
                    + self.sidebar_transfer_extra_gap("regular")
            } else {
                regular_body_height
            };
        let pinned_body_height = spaces::SIDEBAR_DISCLOSURE_BODY_INSET
            + self.sidebar_transfer_extra_gap("pinned")
            + keyed
                .iter()
                .take(pinned_count)
                .map(|(_, height, _)| height)
                .sum::<f32>()
            + SIDEBAR_LIST_GAP * pinned_count.saturating_sub(1) as f32;

        let mut order: Vec<(String, f32)> = Vec::with_capacity(keyed.len() + 2);
        let show_pinned_section = pinned_count > 0 || self.sidebar_session_transfer.is_some();
        if show_pinned_section {
            order.push((
                "sidebar-pinned-header".to_string(),
                spaces::SIDEBAR_DISCLOSURE_HEADER_HEIGHT
                    + if self.pinned_open {
                        spaces::SIDEBAR_DISCLOSURE_BODY_INSET - SIDEBAR_LIST_GAP
                    } else {
                        0.0
                    },
            ));
        }
        for (ix, (key, height, _)) in keyed.iter().enumerate() {
            if ungrouped && ix == regular_start {
                order.push((
                    "sidebar-sessions-header".into(),
                    spaces::SIDEBAR_DISCLOSURE_HEADER_HEIGHT
                        + if show_pinned_section || custom_count > 0 {
                            12.0
                        } else {
                            0.0
                        }
                        + if self.sessions_open {
                            spaces::SIDEBAR_DISCLOSURE_BODY_INSET - SIDEBAR_LIST_GAP
                        } else {
                            0.0
                        },
                ));
            }
            if ungrouped && ix >= regular_start && !self.sessions_open {
                continue;
            }
            if ix < pinned_count && !self.pinned_open {
                continue;
            }
            order.push((key.clone(), *height));
        }
        if self.pinned_session_drag.is_none()
            && self.sidebar_session_transfer.is_none()
            && self.sidebar_section_drag.is_none()
            && self.sidebar_prev_order != order
        {
            let key_order_changed = sidebar_key_order_changed(&self.sidebar_prev_order, &order);
            if !self.sidebar_prev_order.is_empty() {
                let offsets = if key_order_changed {
                    resort_offsets(&self.sidebar_prev_order, &order, SIDEBAR_LIST_GAP)
                } else {
                    std::collections::HashMap::new()
                };
                let prev_keys: std::collections::HashSet<&str> = self
                    .sidebar_prev_order
                    .iter()
                    .map(|(k, _)| k.as_str())
                    .collect();
                let new_keys: std::collections::HashSet<String> = order
                    .iter()
                    .filter(|(k, _)| !prev_keys.contains(k.as_str()))
                    .map(|(k, _)| k.clone())
                    .collect();
                if key_order_changed && (!offsets.is_empty() || !new_keys.is_empty()) {
                    self.resort_epoch += 1;
                    self.sidebar_resort = offsets;
                    self.sidebar_new_keys = new_keys;
                }
            }
            self.sidebar_prev_order = order;
        }
        let epoch = self.resort_epoch;
        let pinned_drag = self
            .pinned_session_drag
            .as_ref()
            .filter(|_| {
                self.sidebar_session_transfer
                    .as_ref()
                    .is_none_or(|drag| drag.preview.as_ref().is_none_or(|gap| gap.pinned))
            })
            .map(|drag| (drag.from, drag.over, drag.prev_over, drag.epoch));

        let section_offsets = self
            .sidebar_section_drag_offsets()
            .filter(|(_, offsets)| offsets.len() == custom_count);
        let lifted_section = section_offsets.as_ref().and_then(|(from, _)| {
            let height = self.sidebar_section_drag.as_ref()?.heights[*from];
            let (_, _, slot) = keyed.get_mut(pinned_count + from)?;
            let placeholder = div().flex_none().h(px(height)).into_any_element();
            let section = std::mem::replace(slot, placeholder);
            self.render_lifted_sidebar_section(section, theme)
        });
        let list_items: Vec<AnyElement> = keyed
            .into_iter()
            .enumerate()
            .map(|(ix, (key, _, element))| {
                if let Some((_, offsets)) = &section_offsets
                    && let Some(offset) =
                        ix.checked_sub(pinned_count).and_then(|ix| offsets.get(ix))
                {
                    return div()
                        .relative()
                        .top(px(*offset))
                        .child(element)
                        .into_any_element();
                }
                if ix < pinned_count
                    && let Some((from, over, prev_over, drag_epoch)) = pinned_drag
                {
                    if ix == from {
                        return element;
                    }
                    let start = crate::terminal::panel::slide_offset(ix, from, prev_over)
                        * (self
                            .sidebar_pinned_heights
                            .get(from)
                            .copied()
                            .unwrap_or(61.0)
                            + SIDEBAR_LIST_GAP);
                    let target = crate::terminal::panel::slide_offset(ix, from, over)
                        * (self
                            .sidebar_pinned_heights
                            .get(from)
                            .copied()
                            .unwrap_or(61.0)
                            + SIDEBAR_LIST_GAP);
                    if self.reduced_motion {
                        return div()
                            .relative()
                            .top(px(target))
                            .child(element)
                            .into_any_element();
                    }
                    return div()
                        .child(element)
                        .with_animation(
                            (
                                "pinned-session-slide",
                                (ix as u64) | ((drag_epoch as u64) << 32),
                            ),
                            TAB_SLIDE.animation(),
                            move |el, t| el.relative().top(px(motion::lerp(start, target, t))),
                        )
                        .into_any_element();
                }
                if self.sidebar_session_transfer.is_some() {
                    return element;
                }
                if let Some(dy) = self.sidebar_resort.get(&key).copied() {
                    let id = SharedString::from(format!("resort-{epoch}-{key}"));
                    div()
                        .child(element)
                        .with_animation(id, RESORT.animation(), move |el, t| {
                            el.relative().top(px(dy * (1.0 - t)))
                        })
                        .into_any_element()
                } else if self.sidebar_new_keys.contains(&key) {
                    let id = SharedString::from(format!("row-in-{epoch}-{key}"));
                    motion::fade_quick(id, div().child(element)).into_any_element()
                } else {
                    element
                }
            })
            .collect();

        let archived_section = self.render_archived_section(theme, cx);

        let filter_row = self.render_spaces_filter(theme, cx);
        let active_list = if !list_items.is_empty() {
            let mut pinned_items = list_items;
            let mut custom_items = pinned_items.split_off(pinned_count);
            let regular_items = custom_items.split_off(custom_count);
            let regular_empty = regular_items.is_empty();
            let pinned_group = show_pinned_section
                .then(|| self.render_pinned_section(pinned_items, pinned_body_height, theme, cx));
            let section_bounds = self.sidebar_section_bounds.clone();
            div()
                .id("sidebar-active-sessions")
                .flex()
                .flex_col()
                .gap(px(SIDEBAR_LIST_GAP))
                .pb(px(Theme::SPACE_SM))
                .when_some(pinned_group, |el, group| el.child(group))
                .when(!custom_items.is_empty(), |el| {
                    el.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(SIDEBAR_LIST_GAP))
                            .on_children_prepainted(move |bounds, _, _| {
                                *section_bounds.borrow_mut() = bounds;
                            })
                            .children(custom_items),
                    )
                })
                .when(
                    !regular_items.is_empty() || self.sidebar_session_transfer.is_some(),
                    |el| {
                        el.child(
                            self.render_sessions_section(
                                div()
                                    .id("sidebar-regular-sessions")
                                    .debug_selector(|| "sidebar-regular-sessions".into())
                                    .on_drag_move::<SidebarSessionDrag>(cx.listener(
                                        move |this,
                                              event: &gpui::DragMoveEvent<SidebarSessionDrag>,
                                              _,
                                              _| {
                                            if regular_empty
                                                && event.bounds.contains(&event.event.position)
                                            {
                                                let top = f32::from(
                                                    event.bounds.top()
                                                        - this.sidebar_scroll.bounds().top()
                                                        - this.sidebar_scroll.offset().y,
                                                );
                                                if let Some(drag) =
                                                    this.sidebar_session_transfer.as_mut()
                                                {
                                                    drag.preview = Some(SidebarSessionGap {
                                                        group: "regular".into(),
                                                        index: 0,
                                                        pinned: false,
                                                        top,
                                                    });
                                                }
                                                return;
                                            }
                                            if event.bounds.contains(&event.event.position)
                                                && let Some(drag) =
                                                    this.sidebar_session_transfer.as_mut()
                                                && drag
                                                    .preview
                                                    .as_ref()
                                                    .is_some_and(|gap| gap.pinned)
                                            {
                                                drag.preview = None;
                                            }
                                        },
                                    ))
                                    .on_drop::<SidebarSessionDrag>(cx.listener(
                                        |this, payload, _, cx| {
                                            this.finish_sidebar_session_transfer(
                                                payload,
                                                SidebarSessionDrop::Regular,
                                                cx,
                                            );
                                        },
                                    ))
                                    .flex()
                                    .flex_col()
                                    .gap(px(SIDEBAR_LIST_GAP))
                                    .when(regular_items.is_empty(), |el| {
                                        el.h(px(48.0 + self.sidebar_transfer_extra_gap("regular")))
                                            .justify_center()
                                            .px(px(10.0))
                                            .text_color(theme.text_muted)
                                            .text_size(crate::typography::ui_rems(12.0))
                                            .child("Drop here to unpin")
                                    })
                                    .children(regular_items)
                                    .into_any_element(),
                                regular_body_height,
                                regular_count,
                                show_pinned_section || custom_count > 0,
                                theme,
                                cx,
                            ),
                        )
                    },
                )
                .into_any_element()
        } else {
            div()
                .px(px(Theme::SPACE_SM))
                .pb(px(Theme::SPACE_SM))
                .text_size(crate::typography::ui_rems(12.0))
                .text_color(theme.text_faint)
                .child(SharedString::from("No sessions yet"))
                .into_any_element()
        };

        let sidebar_lists = crate::edge_fade::edge_faded(
            SIDEBAR_GLASS_FADE_BAND,
            true,
            true,
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(crate::overscroll::overscroll(
                    "sidebar-overscroll",
                    crate::overscroll::OverscrollSource::Handle(self.sidebar_scroll.clone()),
                    div()
                        .id("sidebar-lists")
                        .relative()
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.sidebar_scroll)
                        .on_drag_move::<SidebarSessionDrag>(cx.listener(
                            move |this, event: &gpui::DragMoveEvent<SidebarSessionDrag>, _, cx| {
                                if let Some(transfer) = this.sidebar_session_transfer.as_mut() {
                                    transfer.viewport = Some(event.bounds);
                                }
                                if !event.bounds.contains(&event.event.position) {
                                    if let Some(transfer) = this.sidebar_session_transfer.as_mut() {
                                        transfer.preview = None;
                                    }
                                    return;
                                }
                                let payload = event.drag(cx).clone();
                                this.track_pinned_session_drag_pointer(
                                    payload,
                                    f32::from(event.event.position.y),
                                    f32::from(event.bounds.top()),
                                    f32::from(event.bounds.bottom()),
                                    cx,
                                );
                            },
                        ))
                        .on_drop::<SidebarSessionDrag>(cx.listener(
                            |this, _: &SidebarSessionDrag, _, cx| {
                                this.cancel_sidebar_session_transfer(cx);
                            },
                        ))
                        .on_drag_move::<SidebarSectionDrag>(cx.listener(
                            |this, event: &gpui::DragMoveEvent<SidebarSectionDrag>, _, cx| {
                                this.track_sidebar_section_drag(event.event.position, cx);
                            },
                        ))
                        .on_drop::<SidebarSectionDrag>(cx.listener(
                            |this, payload: &SidebarSectionDrag, _, cx| {
                                this.finish_sidebar_section_drag(payload, cx);
                            },
                        ))
                        .px(px(Theme::SPACE_SM))
                        .flex()
                        .flex_col()
                        .pt(px(SIDEBAR_LIST_PAD_TOP))
                        .child(active_list)
                        .children(archived_section)
                        .children(moving_row)
                        .children(lifted_section),
                )),
        )
        .fade_overflow_y(&self.sidebar_scroll);

        let update_strip = self.render_update_strip(theme, cx);

        let github_star_banner = self.render_github_star_banner(update_strip.is_some(), theme, cx);

        div()
            .w(px(self.sidebar_content_width()))
            .h_full()
            .flex()
            .flex_col()
            .child(filter_row)
            .child(sidebar_lists)
            .when_some(self.render_connection_pill(theme, cx), |el, pill| {
                el.child(pill)
            })
            .when_some(github_star_banner, |el, banner| el.child(banner))
            .when_some(update_strip, |el, strip| el.child(strip))
            .child(
                div()
                    .p(px(Theme::SPACE_SM))
                    .flex_none()
                    .flex()
                    .items_center()
                    .child(self.render_sidebar_footer_row(theme, cx)),
            )
            .into_any_element()
    }

    fn render_github_star_banner(
        &self,
        above_update_strip: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.settings.github_star_banner_dismissed {
            return None;
        }
        let tone = theme.accent;
        let chip_bg_hover = theme.accent.opacity(0.16);
        let close_bg_hover = theme.accent.opacity(0.22);
        Some(
            div()
                .id("github-star-banner")
                .mx(px(Theme::SPACE_SM))
                .when(above_update_strip, |el| el.mb(px(Theme::SPACE_XS)))
                .pl(px(Theme::SPACE_SM))
                .pr(px(Theme::SPACE_XS))
                .py(px(4.0))
                .rounded(px(Theme::CONTROL_RADIUS))
                .bg(theme.accent_wash)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .text_size(crate::typography::ui_rems(11.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(tone)
                .cursor_pointer()
                .hover(move |s| s.bg(chip_bg_hover))
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.open_url(GITHUB_REPO_URL);
                    this.dismiss_github_star_banner(cx);
                }))
                .child(
                    icon(icons::STAR_BOLD)
                        .flex_none()
                        .relative()
                        .top(px(0.5))
                        .size(px(12.0))
                        .text_color(tone),
                )
                .child(div().flex_1().min_w_0().truncate().child("Star on GitHub"))
                .child(
                    div()
                        .id("github-star-banner-dismiss")
                        .flex_none()
                        .size(px(18.0))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(close_bg_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.dismiss_github_star_banner(cx);
                        }))
                        .tooltip(crate::settings::widgets::text_tooltip("Dismiss"))
                        .child(icon(icons::CLOSE).size(px(10.0)).text_color(tone)),
                )
                .into_any_element(),
        )
    }

    fn dismiss_github_star_banner(&mut self, cx: &mut Context<Self>) {
        self.settings.github_star_banner_dismissed = true;
        self.schedule_save(cx);
        cx.notify();
    }

    fn render_update_strip(&mut self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let update = crate::app_update::AppUpdate::global(cx)?;
        let (label, action) = update.read(cx).strip()?;
        let failed = matches!(
            update.read(cx).flow(),
            crate::app_update::Flow::Failed { .. }
        );
        let tone = if failed { theme.danger } else { theme.accent };

        let (chip_bg, chip_bg_hover) = if failed {
            (theme.danger.opacity(0.14), theme.danger.opacity(0.22))
        } else {
            (theme.accent_wash, theme.accent.opacity(0.16))
        };

        let mut strip = div()
            .id("update-strip")
            .mx(px(Theme::SPACE_SM))
            .px(px(Theme::SPACE_SM))
            .py(px(6.0))
            .rounded(px(Theme::CONTROL_RADIUS))
            .bg(chip_bg)
            .flex()
            .flex_row()
            .items_center()
            .text_size(crate::typography::ui_rems(11.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(tone)
            .child(div().flex_1().min_w_0().child(label));
        if action != crate::app_update::StripAction::None {
            strip = strip
                .cursor_pointer()
                .hover(move |s| s.bg(chip_bg_hover))
                .on_click(
                    cx.listener(move |this, _, _, cx| this.on_update_strip_click(action, cx)),
                );
        }
        Some(strip.into_any_element())
    }

    fn on_update_strip_click(
        &mut self,
        action: crate::app_update::StripAction,
        cx: &mut Context<Self>,
    ) {
        use crate::app_update::{AppUpdate, StripAction};
        let Some(update) = AppUpdate::global(cx) else {
            return;
        };
        match action {
            StripAction::None => {}
            StripAction::Download => update.update(cx, |update, cx| update.start_download(cx)),
            StripAction::Restart => {
                if let Some(staged) = update.read(cx).staged() {
                    self.apply_staged_update(staged, cx);
                }
            }
            StripAction::Explain => update.update(cx, |update, cx| update.show_result(cx)),
            StripAction::Advise { open_releases } => {
                if open_releases {
                    cx.open_url(space_update::RELEASES_PAGE);
                }
                update.update(cx, |update, cx| update.dismiss_advisory(cx));
            }
        }
    }

    fn apply_staged_update(&mut self, staged: PathBuf, cx: &mut Context<Self>) {
        if !self.prepare_exit(PendingExit::InstallUpdate(staged.clone()), cx) {
            return;
        }
        let Some(update) = crate::app_update::AppUpdate::global(cx) else {
            return;
        };
        if update
            .update(cx, |update, cx| update.install_for_restart(&staged, cx))
            .is_ok()
        {
            crate::app_menus::quit_after_save(cx);
        }
    }

    fn render_update_prompt(
        &mut self,
        viewport: gpui::Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        use crate::app_update::{AppUpdate, Flow, Prompt};
        let update = AppUpdate::global(cx)?;
        let theme = Theme::of(cx).for_popup();
        let current = space_update::current_version();
        let (title, body, buttons): (SharedString, SharedString, Vec<UpdatePromptButton>) = {
            let update = update.read(cx);
            match update.prompt()? {
                Prompt::Checking => (
                    "Checking for updates…".into(),
                    format!("You're on Space {current}.").into(),
                    vec![UpdatePromptButton::Close("Cancel")],
                ),
                Prompt::CheckFailed(message) => (
                    "Couldn't check for updates".into(),
                    message.clone(),
                    vec![
                        UpdatePromptButton::Close("Close"),
                        UpdatePromptButton::CheckAgain,
                    ],
                ),
                Prompt::Result => match update.available() {
                    None => (
                        "Space is up to date".into(),
                        format!("Version {current} is the newest release.").into(),
                        vec![UpdatePromptButton::Close("OK")],
                    ),
                    Some(latest) => {
                        let title: SharedString = format!("Space {latest} is available").into();
                        if let Some(blocker) = update.blocker() {
                            (
                                title,
                                blocker.to_string().into(),
                                vec![
                                    UpdatePromptButton::Close("Later"),
                                    UpdatePromptButton::OpenDownloads,
                                ],
                            )
                        } else if update.install().supports_desktop_update() {
                            match update.flow() {
                                Flow::Idle => (
                                    title,
                                    format!("You're on {current}.").into(),
                                    vec![
                                        UpdatePromptButton::Close("Later"),
                                        UpdatePromptButton::Download,
                                    ],
                                ),
                                Flow::Downloading { .. } | Flow::Installed => (
                                    title,
                                    "Downloading the update in the background — you can keep working."
                                        .into(),
                                    vec![UpdatePromptButton::Close("Hide")],
                                ),
                                Flow::Ready { version, .. } => (
                                    format!("Space {version} is ready").into(),
                                    "Restart to finish updating. If you don't, it installs the next time you quit Space."
                                        .into(),
                                    vec![
                                        UpdatePromptButton::Close("Later"),
                                        UpdatePromptButton::Restart,
                                    ],
                                ),
                                Flow::Failed { message, .. } => (
                                    title,
                                    format!("The download failed: {message}").into(),
                                    vec![
                                        UpdatePromptButton::Close("Later"),
                                        UpdatePromptButton::Download,
                                    ],
                                ),
                            }
                        } else if matches!(
                            update.install(),
                            space_update::InstallKind::Managed { .. }
                        ) {
                            (
                                title,
                                "Run `space update` in a terminal to install it.".into(),
                                vec![UpdatePromptButton::Close("OK")],
                            )
                        } else {
                            (
                                title,
                                "This copy of Space wasn't set up by an installer (for example, a source build), so it can't update itself."
                                    .into(),
                                vec![
                                    UpdatePromptButton::Close("Later"),
                                    UpdatePromptButton::OpenDownloads,
                                ],
                            )
                        }
                    }
                },
            }
        };
        let mut row = div()
            .mt(px(16.0))
            .flex()
            .flex_row()
            .justify_end()
            .gap(px(8.0));
        for button in buttons {
            row = row.child(match button {
                UpdatePromptButton::Close(label) => {
                    popover::btn_ghost(&theme, label, "update-prompt-close")
                        .id("update-prompt-close")
                        .on_click(cx.listener(|_, _, _, cx| {
                            if let Some(update) = crate::app_update::AppUpdate::global(cx) {
                                update.update(cx, |update, cx| update.dismiss_prompt(cx));
                            }
                        }))
                }
                UpdatePromptButton::CheckAgain => popover::btn_primary(&theme, "Try again")
                    .id("update-prompt-check")
                    .on_click(cx.listener(|_, _, _, cx| {
                        if let Some(update) = crate::app_update::AppUpdate::global(cx) {
                            update.update(cx, |update, cx| update.check_for_updates(cx));
                        }
                    })),
                UpdatePromptButton::Download => popover::btn_primary(&theme, "Download")
                    .id("update-prompt-download")
                    .on_click(cx.listener(|_, _, _, cx| {
                        if let Some(update) = crate::app_update::AppUpdate::global(cx) {
                            update.update(cx, |update, cx| update.start_download(cx));
                        }
                    })),
                UpdatePromptButton::Restart => popover::btn_primary(&theme, "Restart to update")
                    .id("update-prompt-restart")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let Some(update) = crate::app_update::AppUpdate::global(cx) else {
                            return;
                        };
                        let staged = update.read(cx).staged();
                        update.update(cx, |update, cx| update.dismiss_prompt(cx));
                        if let Some(staged) = staged {
                            this.apply_staged_update(staged, cx);
                        }
                    })),
                UpdatePromptButton::OpenDownloads => {
                    popover::btn_primary(&theme, "Open download page")
                        .id("update-prompt-downloads")
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.open_url(space_update::LATEST_RELEASE_PAGE);
                            if let Some(update) = crate::app_update::AppUpdate::global(cx) {
                                update.update(cx, |update, cx| update.dismiss_prompt(cx));
                            }
                        }))
                }
            });
        }
        let card = popover::dialog_card(&theme)
            .child(popover::dialog_title(&theme, &title))
            .child(div().mt(px(6.0)).child(popover::dialog_body(&theme, body)))
            .child(row)
            .into_any_element();
        Some(popover::modal("update-prompt-dialog", viewport, card))
    }

    fn render_sidebar_footer_row(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("sidebar-footer-row")
            .debug_selector(|| "sidebar-footer-row".into())
            .w_full()
            .flex()
            .items_center()
            .gap(px(SIDEBAR_FOOTER_ACTION_GAP))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.render_sidebar_footer(theme, cx)),
            )
            .into_any_element()
    }

    fn render_sidebar_footer(&mut self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        self.render_user_menu(
            SharedString::from(crate::profile::display_name(
                self.settings.profile_name.as_deref(),
            )),
            theme,
            cx,
        )
    }

    fn render_user_menu(
        &mut self,
        user_line: SharedString,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = &theme.for_popup();
        let open = self.user_menu.is_open();

        let voice_trigger = self.render_voice_trigger(theme, cx);
        let voice_present = voice_trigger.is_some();

        let avatar = crate::profile::avatar_element(
            SIDEBAR_FOOTER_AVATAR_SIZE,
            user_line.as_str(),
            crate::profile::avatar_media(&self.data_dir, self.settings.profile_avatar.as_deref())
                .as_ref(),
            theme,
        );
        let mut trigger = div()
            .id("user-menu")
            .debug_selector(|| "user-menu".into())
            .role(gpui::Role::Button)
            .aria_label(format!("Account menu: {user_line}"))
            .aria_expanded(open)
            .tab_index(0)
            .focus_visible(|s| s.border_2().border_color(theme.accent))
            .relative()
            .h(px(SIDEBAR_FOOTER_BUTTON_SIZE))
            .min_w_0()
            .flex_shrink_1()
            .w_full()
            .rounded(px(8.0))
            .px(px(Theme::SPACE_SM))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(Theme::SPACE_SM))
            .text_size(crate::typography::ui_rems(13.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(if open {
                theme.text
            } else {
                motion::hover_blend("user-menu-trigger", theme.text.opacity(0.8), theme.text)
            })
            .cursor_pointer()
            .bg(if open {
                theme.glass_hover()
            } else {
                motion::hover_blend(
                    "user-menu-trigger",
                    theme.glass_hover().opacity(0.0),
                    theme.glass_hover().opacity(0.8),
                )
            })
            .on_hover(motion::hover_listener("user-menu-trigger"))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.user_menu.note_trigger_press()),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                if this.user_menu.take_press_was_open() {
                    this.close_user_menu(cx);
                } else {
                    this.user_menu.open(());
                }
                cx.notify();
            }))
            .child(avatar)
            .child(sidebar_faded_label(
                "user-menu-label".into(),
                false,
                div().line_height(px(17.0)).child(user_line),
            ));
        if self.user_menu.get().is_some() {
            let closing = self.user_menu.closing_since();

            let menu = popover::popover_card(theme)
                .w(px(self.sidebar_content_width()
                    - 2.0 * Theme::SPACE_SM
                    - if voice_present {
                        SIDEBAR_FOOTER_BUTTON_SIZE + SIDEBAR_FOOTER_ACTION_GAP
                    } else {
                        0.0
                    }))
                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                    this.close_user_menu(cx);
                }))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    popover::menu_row(theme, false, "user-menu-pull-requests")
                        .id("user-menu-pull-requests")
                        .debug_selector(|| "user-menu-pull-requests".into())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_user_menu(cx);
                            this.settings_focus_pending = false;
                            this.open_pull_requests(cx);
                        }))
                        .child(
                            icon(icons::PULL_REQUEST)
                                .size(px(16.0))
                                .text_color(theme.text_muted),
                        )
                        .child(SharedString::from("Pull requests")),
                )
                .child(
                    popover::menu_row(theme, false, "user-menu-settings")
                        .id("user-menu-settings")
                        .debug_selector(|| "user-menu-settings".into())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_user_menu(cx);
                            this.open_last_settings(cx);
                        }))
                        .child(
                            icon(icons::SETTINGS)
                                .size(px(16.0))
                                .text_color(theme.text_muted),
                        )
                        .child(SharedString::from("Settings")),
                )
                .when(!cfg!(target_os = "macos"), |menu| {
                    menu.child(
                        popover::menu_row(theme, false, "user-menu-check-updates")
                            .id("user-menu-check-updates")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_user_menu(cx);
                                crate::app_update::check_for_updates(cx);
                            }))
                            .child(
                                icon(icons::REFRESH)
                                    .size(px(16.0))
                                    .text_color(theme.text_muted),
                            )
                            .child(SharedString::from("Check for updates")),
                    )
                })
                .into_any_element();

            trigger = trigger.child(popover::anchored_menu_above(
                "user-menu-popover",
                menu,
                closing,
            ));
        }
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(trigger)
            .children(voice_trigger)
            .into_any_element()
    }

    fn active_changes(&self, cx: &App) -> Option<Entity<Changes>> {
        if !self.right_pane_shown(cx) {
            return None;
        }
        let RightSurface::Diff(id) = self.resolved_right_active(cx) else {
            return None;
        };
        self.diffs.get(&id).cloned()
    }

    fn capture_escape_surface(&mut self, cx: &mut Context<Self>) -> bool {
        if self.delete_confirm.is_some()
            || self.delete_space_confirm.is_some()
            || self.chat_menu.get().is_some()
            || self.space_menu.get().is_some()
            || self.user_menu.get().is_some()
        {
            return true;
        }
        if self.harness_update_expanded {
            self.set_harness_updates_expanded(false, cx);
            return true;
        }
        if self.chat_rename.is_some() {
            self.finish_rename_chat(false, cx);
            return true;
        }
        if self.rename_space_dialog.is_some() {
            self.rename_space_dialog = None;
            cx.notify();
            return true;
        }
        if self.discard_working_tree.is_some() {
            self.discard_working_tree = None;
            cx.notify();
            return true;
        }
        if let Some(update) = crate::app_update::AppUpdate::global(cx)
            && update.read(cx).prompt().is_some()
        {
            update.update(cx, |update, cx| update.dismiss_prompt(cx));
            return true;
        }

        if self.add_space.is_some() && self.project_crumb_menu.is_open() {
            self.close_project_crumb_menu(cx);
            return true;
        }

        if self.add_space_cancel_path_edit(cx) {
            return true;
        }
        if self.add_space.is_some() {
            self.close_add_space(cx);
            return true;
        }
        if self.spaces_menu.is_open() {
            self.close_spaces_menu(cx);
            return true;
        }
        if self.spaces_menu.get().is_some() {
            return true;
        }

        if self.right_plus.is_open() {
            self.close_right_plus(cx);
            return true;
        }
        if self.right_plus.get().is_some() {
            return true;
        }
        self.active_changes(cx)
            .is_some_and(|changes| changes.update(cx, |changes, cx| changes.handle_escape(cx)))
    }

    fn on_key_down_capture(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape" && self.voice.read(cx).stage_open {
            self.set_voice_stage_open(false, cx);
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key == "escape" && self.sidebar_session_transfer.is_some() {
            cx.stop_active_drag(window);
            self.cancel_sidebar_session_transfer(cx);
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key == "escape" && self.command_palette.is_some() {
            self.close_command_palette(window, cx);
            cx.stop_propagation();
            return;
        }
        if matches!(self.route, Route::Settings(_)) {
            return;
        }
        if event.keystroke.key == "escape" && self.capture_escape_surface(cx) {
            cx.stop_propagation();
        }
    }

    fn on_key_down(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.keystroke.modifiers;
        if event.keystroke.key == "tab"
            && !modifiers.control
            && !modifiers.alt
            && !modifiers.platform
        {
            if modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            cx.stop_propagation();
            return;
        }

        let (state, composer) = self
            .side_chats
            .values()
            .find(|tab| {
                tab.composer
                    .read(cx)
                    .focus_handle(cx)
                    .contains_focused(window, cx)
            })
            .map(|tab| (tab.state.clone(), tab.composer.clone()))
            .unwrap_or_else(|| (self.state.clone(), self.composer.clone()));
        let selected_chat = state.read(cx).selected_chat.clone();
        let indicator = selected_chat
            .as_deref()
            .map(|chat_id| state.read(cx).indicator_for(chat_id, Utc::now()))
            .unwrap_or(Indicator::None);
        let interrupting = selected_chat
            .as_deref()
            .is_some_and(|chat_id| composer.read(cx).is_interrupting(chat_id));
        let escape_stops_active_agent = self.settings.escape_stops_active_agent;

        match resolve_shell_escape(
            &event.keystroke.key,
            false,
            escape_stops_active_agent,
            self.route,
            selected_chat.as_deref(),
            indicator,
            interrupting,
        ) {
            ShellEscapeOutcome::Blocked => cx.stop_propagation(),
            ShellEscapeOutcome::InterruptChat(chat_id) => {
                cx.stop_propagation();
                composer.update(cx, |composer, cx| composer.interrupt_chat(chat_id, cx));
            }
            ShellEscapeOutcome::OtherKey | ShellEscapeOutcome::Ignored => {}
        }
    }

    fn render_overlays(
        &mut self,
        viewport: gpui::Size<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = Theme::of(cx).for_popup();
        let mut overlays: Vec<AnyElement> = Vec::new();

        if let Some(menu_state) = self.chat_menu.get().cloned() {
            let chat_id = menu_state.chat_id;
            let position = menu_state.position;
            let chat_menu_closing = self.chat_menu.closing_since();
            let is_side_chat = matches!(menu_state.tab, Some((_, RightSurface::SideChat(_))))
                || self
                    .state
                    .read(cx)
                    .chats
                    .iter()
                    .any(|chat| chat.id == chat_id && chat.parent_chat_id.is_some());
            let is_pinned = self.active_sidebar_pins(cx).contains(&chat_id);
            let rename_id = chat_id.clone();
            let pin_id = chat_id.clone();
            let archive_id = chat_id.clone();
            let delete_id = chat_id.clone();
            let menu = popover::popover_card(&theme)
                .w(px(216.0))
                .on_mouse_down_out(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if this
                        .chat_copy_bounds
                        .is_some_and(|bounds| bounds.contains(&event.position))
                    {
                        return;
                    }
                    this.close_chat_menu(cx);
                }))
                .flex()
                .flex_col();
            let copy_open = menu_state.page == ChatMenuPage::Copy;
            let menu = if chat_id.is_empty() {
                menu
            } else {
                let rename =
                    popover::menu_row(&theme, false, format!("chat-menu-rename-{chat_id}"))
                        .id("chat-menu-rename")
                        .debug_selector(|| "chat-menu-rename".into())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_rename_chat(rename_id.clone(), cx)
                        }))
                        .child(icon(icons::PEN).size(px(16.0)).text_color(theme.text_muted))
                        .child(SharedString::from("Rename"));
                let menu = menu.child(self.chat_menu_hover_row(CHAT_MENU_ROW_RENAME, rename, cx));
                let menu = if is_side_chat {
                    menu
                } else {
                    let pin = popover::menu_row(&theme, false, format!("chat-menu-pin-{chat_id}"))
                        .id("chat-menu-pin")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_chat_pinned(pin_id.clone(), !is_pinned, cx)
                        }))
                        .child(icon(icons::PIN).size(px(16.0)).text_color(theme.text_muted))
                        .child(SharedString::from(if is_pinned { "Unpin" } else { "Pin" }));
                    let archive =
                        popover::menu_row(&theme, false, format!("chat-menu-archive-{chat_id}"))
                            .id("chat-menu-archive")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.archive_chat(archive_id.clone(), cx)
                            }))
                            .child(
                                icon(icons::ARCHIVE_MINIMALISTIC)
                                    .size(px(16.0))
                                    .text_color(theme.text_muted),
                            )
                            .child(SharedString::from("Archive"));
                    let copy = self.render_chat_copy_trigger(&chat_id, copy_open, &theme, cx);
                    menu.child(self.chat_menu_hover_row(CHAT_MENU_ROW_PIN, pin, cx))
                        .child(self.chat_menu_hover_row(CHAT_MENU_ROW_ARCHIVE, archive, cx))
                        .child(self.chat_menu_hover_row(CHAT_MENU_ROW_COPY, copy, cx))
                };
                let delete =
                    popover::menu_row(&theme, false, format!("chat-menu-delete-{chat_id}"))
                        .id("chat-menu-delete")
                        .text_color(theme.danger)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.close_chat_menu(cx);
                            this.delete_confirm = Some(delete_id.clone());
                            cx.notify();
                        }))
                        .child(
                            icon(icons::TRASH_BIN_MINIMALISTIC)
                                .size(px(16.0))
                                .text_color(theme.danger),
                        )
                        .child(SharedString::from("Delete…"));
                menu.child(popover::menu_separator())
                    .child(self.chat_menu_hover_row(CHAT_MENU_ROW_DELETE, delete, cx))
            };
            let mut menu = menu;
            if let Some((key, surface)) = menu_state.tab {
                if !chat_id.is_empty() {
                    menu = menu.child(popover::menu_separator());
                }
                for (ix, (action, label)) in [
                    (TabCloseAction::This, "Close tab"),
                    (TabCloseAction::Others, "Close other tabs"),
                    (TabCloseAction::Left, "Close tabs to the left"),
                    (TabCloseAction::Right, "Close tabs to the right"),
                ]
                .into_iter()
                .enumerate()
                {
                    let enabled = !self.tabs_to_close(surface, action, cx).is_empty();
                    let key = key.clone();
                    let row = popover::menu_row(&theme, false, label)
                        .id(SharedString::from(label))
                        .when(!enabled, |el| el.opacity(0.4).cursor_default())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if !enabled {
                                return;
                            }
                            this.close_chat_menu(cx);
                            if this.panel_key(cx) == key {
                                for tab in this.tabs_to_close(surface, action, cx) {
                                    this.close_right_surface(tab, window, cx);
                                }
                            }
                        }))
                        .child(label);
                    menu =
                        menu.child(self.chat_menu_hover_row(CHAT_MENU_ROW_TAB + ix as u8, row, cx));
                }
            }
            let menu = menu.into_any_element();
            overlays.push(popover::menu_at(
                "chat-context-menu",
                position,
                menu,
                chat_menu_closing,
            ));
        }
        if let Some(menu) = self.render_pull_request_tab_menu(cx) {
            overlays.push(menu);
        }

        overlays.extend(self.render_space_overlays(viewport, window, cx));
        overlays.extend(self.render_section_overlays(viewport, window, cx));
        if let Some(overlay) = self.render_command_palette(viewport, window, cx) {
            overlays.push(overlay);
        }
        if let Some(overlay) = self.render_add_space_overlay(viewport, window, cx) {
            overlays.push(overlay);
        }
        if let Some(overlay) = self.render_project_action_overlay(viewport, window, cx) {
            overlays.push(overlay);
        }

        if let Some(chat_id) = self.delete_confirm.clone() {
            let chat = self.state.read(cx).chats.iter().find(|c| c.id == chat_id);
            let title = transcript::single_line(
                &chat
                    .and_then(|c| c.title.clone())
                    .unwrap_or_else(|| "New session".into()),
            );
            let body = format!(
                "\u{201C}{title}\u{201D} will be permanently deleted. This can\u{2019}t be undone."
            );
            let card = popover::dialog_card(&theme)
                .child(popover::dialog_title(&theme, "Delete session?"))
                .child(div().mt(px(6.0)).child(popover::dialog_body(&theme, body)))
                .child(
                    div()
                        .mt(px(16.0))
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap(px(8.0))
                        .child(
                            popover::btn_ghost(&theme, "Cancel", "delete-chat-cancel")
                                .id("delete-chat-cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.delete_confirm = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            popover::btn_danger(&theme, "Delete")
                                .id("delete-chat-confirm")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.delete_chat(chat_id.clone(), cx)
                                })),
                        ),
                )
                .into_any_element();
            overlays.push(popover::modal("delete-chat-dialog", viewport, card));
        }

        if let Some(flow) = self.discard_working_tree.clone() {
            let card = match flow {
                DiscardWorkingTreeFlow::Confirm(_) => {
                    popover::dialog_card(&theme)
                        .child(popover::dialog_title(
                            &theme,
                            "Discard working tree changes?",
                        ))
                        .child(div().mt(px(6.0)).child(popover::dialog_body(
                            &theme,
                            "Discard all uncommitted changes in this working tree? This can’t be undone.",
                        )))
                        .child(
                            div()
                                .mt(px(16.0))
                                .flex()
                                .flex_row()
                                .justify_end()
                                .gap(px(8.0))
                                .child(
                                    popover::btn_ghost(
                                        &theme,
                                        "Cancel",
                                        "discard-working-tree-cancel",
                                    )
                                    .id("discard-working-tree-cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.discard_working_tree = None;
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    popover::btn_danger(&theme, "Discard changes")
                                        .id("discard-working-tree-confirm")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_discard_working_tree(cx)
                                        })),
                                ),
                        )
                        .into_any_element()
                }
                DiscardWorkingTreeFlow::Failed(error) => popover::dialog_card(&theme)
                    .child(popover::dialog_title(&theme, "Couldn’t discard changes"))
                    .child(div().mt(px(6.0)).child(popover::dialog_body(&theme, error)))
                    .child(
                        div().mt(px(16.0)).flex().justify_end().child(
                            popover::btn_primary(&theme, "Close")
                                .id("discard-working-tree-error-close")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.discard_working_tree = None;
                                    cx.notify();
                                })),
                        ),
                    )
                    .into_any_element(),
            };
            overlays.push(popover::modal(
                "discard-working-tree-dialog",
                viewport,
                card,
            ));
        }

        if let Some(update) = self.render_update_prompt(viewport, cx) {
            overlays.push(update);
        }

        overlays
    }

    fn resize_handle<T>(
        &self,
        id: &'static str,
        kind: PaneResizeKind,
        marker: fn() -> T,
        reset: fn(&mut Shell, &mut Context<Shell>),
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div>
    where
        T: 'static,
    {
        let theme = Theme::of(cx);
        let fade_key = format!("pane-resize-{id}");
        let hover_highlight = motion::hover_blend(
            &fade_key,
            theme.border_strong.opacity(0.0),
            theme.border_strong,
        );
        let active = self.pane_resize_active == Some(kind);
        let constrained = self.pane_resize_dragging == Some(kind) && !active;
        let highlight = if constrained {
            theme.border_strong.opacity(0.0)
        } else if active {
            theme.border_strong
        } else {
            hover_highlight
        };
        let clear = highlight.opacity(0.0);
        let release_key = fade_key.clone();
        let release_out_key = fade_key.clone();
        div()
            .id(id)
            .absolute()
            .top(px(PANE_RESIZE_HITBOX_TOP))
            .bottom_0()
            .w(px(PANE_RESIZE_HITBOX_HALF_WIDTH * 2.0))
            .flex_none()
            .occlude()
            .cursor_col_resize()
            .on_hover(motion::hover_listener(fade_key))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(PANE_RESIZE_HITBOX_HALF_WIDTH))
                    .w(px(1.0))
                    .flex()
                    .flex_col()
                    .child(div().flex_1().bg(gpui::linear_gradient(
                        180.0,
                        gpui::linear_color_stop(clear, 0.0),
                        gpui::linear_color_stop(highlight, 1.0),
                    )))
                    .child(div().flex_1().bg(gpui::linear_gradient(
                        180.0,
                        gpui::linear_color_stop(highlight, 0.0),
                        gpui::linear_color_stop(clear, 1.0),
                    ))),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.pane_resize_dragging = Some(kind);
                    this.pane_resize_active = Some(kind);
                    cx.notify();
                }),
            )
            .on_drag(marker(), |_, _point: Point<gpui::Pixels>, _, cx| {
                cx.stop_propagation();
                cx.new(|_| DragGhost)
            })
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseUpEvent, window, cx| {
                    if event.click_count == 2 {
                        reset(this, cx);
                        this.schedule_save(cx);
                        cx.notify();
                    }
                    this.finish_pane_resize(kind);
                    motion::set_hover(&release_key, false, this.reduced_motion);
                    window.refresh();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, _, window, _| {
                    this.finish_pane_resize(kind);
                    motion::set_hover(&release_out_key, false, this.reduced_motion);
                    window.refresh();
                }),
            )
    }

    fn render_main(
        &mut self,
        window: &mut Window,
        main_content_width: f32,
        transcript_width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme_owned = Theme::of(cx).clone();
        let theme = &theme_owned;
        let (border, text, faint) = (theme.border, theme.text, theme.text_faint);

        if matches!(self.route, Route::PullRequests) {
            if self.pull_requests_page.is_none() {
                self.pull_requests_page =
                    Some(cx.new(|cx| PullRequestsPage::new(self.state.clone(), cx)));
            }
            let outlet = self
                .pull_requests_page
                .as_ref()
                .cloned()
                .map(IntoElement::into_any_element)
                .unwrap_or_else(|| Empty.into_any_element());
            return div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .child(div().flex_1().min_h_0().child(outlet))
                .into_any_element();
        }

        let _ = (text, border);
        let has_selection = self.state.read(cx).selected_chat.is_some();
        let has_spaces = !self.state.read(cx).spaces.is_empty();
        let has_appshots = !self.composer.read(cx).staged_appshots().is_empty();
        let no_project = self.state.read(cx).no_project;
        let transcript_geometry_ready = bottom_stack_measurement_matches(
            self.bottom_stack_has_composer.get(),
            (has_spaces || no_project || has_appshots) && has_selection,
        );
        let new_thread_background_setting = self.settings.new_thread_composer_background.clone();
        let new_thread_background_effect = self.settings.new_thread_background_effect;
        let new_thread_background_adjustment = new_thread_background_setting
            .as_ref()
            .map(|background| background.adjustment)
            .unwrap_or_default();
        let frame_time = self.render_time.unwrap_or_else(std::time::Instant::now);

        let artwork = new_thread_background_setting
            .as_ref()
            .and_then(|background| {
                crate::new_thread_background_effects::prepare(
                    new_thread_background_effect,
                    theme,
                    std::path::Path::new(&background.path),
                    cx,
                )
            });
        let artwork_frame = self.new_thread_artwork_ready.frame(
            artwork,
            new_thread_background_setting
                .as_ref()
                .map(|background| std::path::Path::new(&background.path)),
            new_thread_background_adjustment,
            new_thread_background_setting.is_some(),
            self.reduced_motion,
            frame_time,
        );
        let dock_frame =
            self.composer_dock
                .borrow_mut()
                .tick(has_selection, self.reduced_motion, frame_time);
        if dock_frame.active {
            self.motion_active.set(true);
        }
        self.composer
            .update(cx, |composer, cx| composer.set_dock_frame(dock_frame, cx));

        let (session_docked, session_reveal, session_reserve) =
            self.session_info_frame(has_selection, cx);
        self.transcript.update(cx, |transcript, cx| {
            transcript.set_right_reserve(session_reserve, cx)
        });

        let direct_width =
            self.reduced_motion || self.viewport_resized || self.pane_resize_dragging.is_some();
        let composer_width = self.composer_dock.borrow_mut().layout_width(
            composer_target_width(
                main_content_width - session_reserve,
                self.settings.transcript_width,
                has_selection,
            ),
            direct_width,
            frame_time,
        );
        self.composer.update(cx, |composer, cx| {
            composer.set_available_width(composer_width, cx)
        });
        let terminal_geometry =
            std::rc::Rc::new(std::cell::Cell::new(crate::terminal::dock::Geometry::new(
                self.eval_tween(self.terminal_tween, self.terminal_target(cx)),
                self.settings.terminal_height,
                (self.viewport_height * TERMINAL_MAX_VH).min(
                    (self.viewport_height - Theme::TITLEBAR_HEIGHT - Theme::STATUS_STRIP_HEIGHT)
                        .max(0.0),
                ),
            )));
        let term_h = self.terminal_geometry.get().height;
        let render_background = should_render_wallpaper_background(
            has_selection,
            dock_frame.active,
            self.settings.show_wallpaper_in_chats,
            new_thread_background_setting.is_some(),
            artwork_frame.active,
        );
        let (reveal_multiplier, reveal_active) = self.wallpaper_reveal.frame(
            &artwork_frame,
            render_background,
            self.reduced_motion,
            frame_time,
        );
        if reveal_active {
            window.request_animation_frame();
            self.motion_active.set(true);
        }

        let image_settled =
            artwork_frame.current.is_some() && !artwork_frame.active && !reveal_active;
        let content_settled =
            background_settled(new_thread_background_setting.as_ref(), image_settled);
        self.tick_splash(window, cx, content_settled);

        let new_thread_background_layer = render_background.then(|| {
            if artwork_frame.active {
                window.request_animation_frame();
            }
            let width = (self.viewport_width - self.sidebar_now()).max(0.0);
            let bounds = self.composer.read(cx).surface_bounds();
            let base_opacity = wallpaper_handoff_opacity(
                theme.is_frost(),
                self.settings.show_wallpaper_in_chats,
                self.settings.chat_wallpaper_opacity_override,
                dock_frame.dissolve(),
            );

            let mask_dissolve = if self.settings.show_wallpaper_in_chats {
                dock_frame.dissolve()
            } else {
                0.0
            };
            let opacity = base_opacity * reveal_multiplier;
            let content = div()
                .absolute()
                .inset_0()
                .child(new_thread_background(
                    artwork_frame.previous,
                    artwork_frame.previous_adjustment,
                    self.viewport_height,
                    width,
                    bounds.clone(),
                    mask_dissolve,
                    (1.0 - artwork_frame.mix) * opacity,
                ))
                .child(new_thread_background(
                    artwork_frame.current,
                    artwork_frame.current_adjustment,
                    self.viewport_height,
                    width,
                    bounds,
                    mask_dissolve,
                    artwork_frame.mix * opacity,
                ));
            div()
                .absolute()
                .inset_0()
                .child(wallpaper_canvas(content, terminal_geometry.clone()))
                .into_any_element()
        });

        let departing_transcript = !has_selection && dock_frame.transcript() > 0.0;
        if !has_selection && !departing_transcript {
            self.transcript
                .update(cx, |transcript, cx| transcript.finish_route_exit(cx));
        }
        let outlet: AnyElement = if has_selection || departing_transcript {
            div()
                .relative()
                .size_full()
                .overflow_hidden()
                .child(
                    div()
                        .relative()
                        .top(px(8.0 * (1.0 - dock_frame.transcript())))
                        .size_full()
                        .when(departing_transcript, |el| el.w(px(transcript_width)))
                        .opacity(if transcript_geometry_ready || departing_transcript {
                            dock_frame.transcript()
                        } else {
                            0.0
                        })
                        .child(self.transcript.clone()),
                )
                .when(departing_transcript, |el| {
                    el.child(div().absolute().inset_0().occlude())
                })
                .into_any_element()
        } else if !has_spaces && !no_project {
            let _ = faint;
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .child(motion::fade_in(
                    "no-spaces-canvas",
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .child(
                            icon(icons::SPACE_LOGO)
                                .w(px(48.0))
                                .h(px(48.0))
                                .text_color(theme.text.opacity(0.09)),
                        )
                        .child(
                            div()
                                .mt(px(24.0))
                                .text_size(crate::typography::ui_rems(16.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child(SharedString::from("Add a project to get started")),
                        )
                        .child(
                            div()
                                .mt(px(6.0))
                                .text_size(crate::typography::ui_rems(13.0))
                                .text_color(theme.text_muted.opacity(0.7))
                                .child(SharedString::from(
                                    "A project is a folder on this computer.",
                                )),
                        )
                        .child(
                            popover::btn_primary(&theme_owned, "Add a project")
                                .id("onboarding-add-space")
                                .mt(px(20.0))
                                .on_click(cx.listener(|this, _, _, cx| this.open_add_space(cx))),
                        ),
                ))
                .into_any_element()
        } else {
            Empty.into_any_element()
        };

        let chip_opacity = if has_selection {
            1.0 - crate::composer_dock::stage(dock_frame.dissolve(), 0.0, 0.22)
        } else {
            dock_frame.selectors()
        } * self.composer_dock.borrow().opacity();
        if has_selection {
            self.set_harness_updates_expanded(false, cx);
        }
        let harness_update_card = if chip_opacity > 0.001 && (!has_selection || dock_frame.active) {
            self.render_harness_update_card(window, main_content_width, cx)
        } else {
            None
        };
        let status = div()
            .relative()
            .left(px(-session_reserve / 2.0))
            .child(self.render_status_strip(composer_width, cx));
        let session_card = self.render_session_info(
            session_docked,
            session_reveal,
            self.viewport_height - Theme::TITLEBAR_HEIGHT - self.bottom_stack.get() - 24.0,
            cx,
        );
        self.chat_dropzone("chat-dropzone", self.composer.clone(), cx)
            .debug_selector(|| "chat-dropzone".into())
            .track_focus(&self.navigation_focus.main)
            .capture_any_mouse_down(cx.listener(|this, _, window, cx| {
                this.capture_navigation_focus(false, false, window, cx);
            }))
            .on_key_down(|event, _, cx| navigation_focus::copy_transcript_selection(event, cx))
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .children(new_thread_background_layer)
            .child({
                let stack_h = (self.bottom_stack.get() - term_h).max(0.0);

                let bottom_band = (stack_h - Theme::STATUS_STRIP_HEIGHT).max(1.0);
                div()
                    .absolute()
                    .inset_0()
                    .child(crate::terminal::dock::above_terminal(
                        crate::edge_fade::edge_faded(
                            Theme::TRANSCRIPT_FADE_BAND,
                            true,
                            true,
                            div().size_full().child(outlet),
                        )
                        .inset_top(Theme::TITLEBAR_HEIGHT)
                        .band_top(Theme::TRANSCRIPT_FADE_BAND)
                        .band_bottom(bottom_band),
                        terminal_geometry.clone(),
                    ))
            })
            .children(session_card)
            .when_some(harness_update_card, |column, chip| {
                column.child(
                    div()
                        .absolute()
                        .inset_0()
                        .child(crate::terminal::dock::above_terminal(
                            div().size_full().overflow_hidden().child(
                                div().relative().w_full().h(px(self.viewport_height)).child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .right_0()
                                        .bottom(px(24.0 - 8.0 * (1.0 - chip_opacity)))
                                        .opacity(chip_opacity)
                                        .flex()
                                        .justify_center()
                                        .child(chip)
                                        .when(has_selection, |el| {
                                            el.child(div().absolute().inset_0().occlude())
                                        }),
                                ),
                            ),
                            terminal_geometry.clone(),
                        )),
                )
            })
            .child(div().flex_1().min_h_0())
            .child({
                let measured = self.bottom_stack.clone();
                let measured_has_composer = self.bottom_stack_has_composer.clone();
                let contains_composer = (has_spaces || no_project || has_appshots) && has_selection;
                let composer = self.composer.clone();
                div()
                    .flex_none()
                    .relative()
                    .flex()
                    .flex_col()
                    .child(
                        gpui::canvas(
                            move |bounds, window, cx| {
                                let next_height = f32::from(bounds.size.height)
                                    + composer.read(cx).dock_clearance_correction();
                                let changed = (measured.get() - next_height).abs() > 0.5
                                    || measured_has_composer.get() != contains_composer;
                                measured.set(next_height);
                                measured_has_composer.set(contains_composer);
                                if changed {
                                    window.request_animation_frame();
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .children(self.render_voice_composer_orb(composer_width, cx))
                    .child(status)
                    .when(has_spaces || no_project || has_appshots, |el| {
                        let composer_opacity = self.composer_dock.borrow().opacity();
                        el.child(
                            crate::composer_dock::docked_composer(
                                div()
                                    .id("persistent-composer")
                                    .relative()
                                    .w(px(composer_width))
                                    .opacity(composer_opacity)
                                    .mx_auto()
                                    .child(self.composer.clone())
                                    .children(if has_selection {
                                        self.render_jump_to_bottom(cx)
                                    } else {
                                        None
                                    }),
                                self.composer_dock.clone(),
                                self.viewport_height,
                                self.reduced_motion,
                                frame_time,
                            )
                            .shift_x(-session_reserve / 2.0)
                            .reserve_terminal(terminal_geometry.clone()),
                        )
                    })
                    .child(self.render_terminal_container(terminal_geometry, window, cx))
            })
            .child(Self::attachment_drop_overlay(theme))
            .child(Self::mention_drop_overlay(theme))
            .into_any_element()
    }

    fn render_jump_to_bottom(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.transcript.read(cx).jump_button_shown() {
            return None;
        }
        Some(
            div()
                .absolute()
                .top(px(-36.0))
                .left_0()
                .right(px(10.0))
                .flex()
                .justify_center()
                .child(self.jump_pill("jump-to-bottom", "jump-pill", self.transcript.clone(), cx))
                .into_any_element(),
        )
    }

    fn jump_pill(
        &self,
        anim_key: &'static str,
        hover_key: &'static str,
        transcript: Entity<Transcript>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = Theme::of(cx).for_popup();
        let glass = theme.is_frost();
        let base = if glass {
            popover::surface_bg(&theme)
        } else {
            motion::hover_blend(hover_key, theme.surface_raised, theme.surface_raised_hover)
        };
        let wash = if glass {
            motion::hover_blend(hover_key, gpui::transparent_black(), theme.glass_hover())
        } else {
            gpui::transparent_black()
        };
        let pill = div()
            .id(anim_key)
            .h(px(30.0))
            .rounded_full()
            .border_1()
            .border_color(theme.border)
            .when(!glass, |el| el.shadow_md())
            .cursor_pointer()
            .bg(base)
            .on_hover(motion::hover_listener(hover_key))
            .on_click(cx.listener(move |_, _, _, cx| {
                transcript.update(cx, |transcript, cx| transcript.jump_to_bottom(cx));
            }))
            .child(
                div()
                    .h_full()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .pl(px(11.0))
                    .pr(px(13.0))
                    .bg(wash)
                    .child(
                        div()
                            .text_size(crate::typography::ui_rems(13.0))
                            .text_color(theme.text_muted)
                            .child(SharedString::from("↓")),
                    )
                    .child(
                        div()
                            .text_size(crate::typography::ui_rems(13.0))
                            .text_color(theme.text)
                            .child(SharedString::from("Scroll to bottom")),
                    ),
            );

        crate::frost::frosted(
            15.0,
            crate::frost::MENU_BLUR,
            motion::dialog_in(anim_key, pill),
        )
        .into_any_element()
    }

    fn render_terminal_container(
        &mut self,
        geometry: crate::terminal::dock::SharedGeometry,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = self.terminal_target(cx);
        let tween = self.terminal_tween;
        if target <= 0.0 && tween.is_none() {
            self.terminal_geometry
                .set(crate::terminal::dock::Geometry::default());
            return gpui::Empty.into_any_element();
        }

        if self.terminal_open(cx) && self.terminal.is_none() {
            let panel = self.terminal_panel(cx);
            panel.update(cx, |panel, cx| panel.set_open(true, cx));
        }
        let Some(panel) = self.terminal.clone() else {
            return gpui::Empty.into_any_element();
        };

        let window_corner = Self::window_corner_radius(window) > 0.0;
        {
            let bl = window_corner && self.sidebar_now() < 0.5;
            let br = window_corner && !self.right_pane_open(cx) && !self.files_panel_open(cx);
            panel.update(cx, |panel, cx| panel.set_window_corners(bl, br, cx));
        }
        let border = Theme::of(cx).border;
        let handle_key = "pane-resize-terminal-resize";
        let handle_hover = motion::hover_blend(
            handle_key,
            Theme::of(cx).border_strong.opacity(0.0),
            Theme::of(cx).border_strong,
        );
        let terminal_active = self.pane_resize_active == Some(PaneResizeKind::Terminal);
        let terminal_constrained =
            self.pane_resize_dragging == Some(PaneResizeKind::Terminal) && !terminal_active;
        let handle_highlight = if terminal_constrained {
            Theme::of(cx).border_strong.opacity(0.0)
        } else if terminal_active {
            Theme::of(cx).border_strong
        } else {
            handle_hover
        };
        let handle = div()
            .id("terminal-resize")
            .h(px(TERMINAL_RESIZE_HITBOX_HEIGHT))
            .w_full()
            .flex_none()
            .cursor_row_resize()
            .on_hover(motion::hover_listener(handle_key))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(1.0))
                    .bg(handle_highlight),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    this.terminal_drag_anchor = Some((
                        f32::from(event.position.y),
                        this.terminal_geometry.get().height,
                    ));
                    this.pane_resize_dragging = Some(PaneResizeKind::Terminal);
                    this.pane_resize_active = Some(PaneResizeKind::Terminal);
                    cx.notify();
                }),
            )
            .on_drag(TerminalResize, |_, _point: Point<gpui::Pixels>, _, cx| {
                cx.stop_propagation();
                cx.new(|_| DragGhost)
            })
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    if event.click_count == 2 {
                        this.settings.terminal_height = TERMINAL_DEFAULT_HEIGHT;
                        this.schedule_save(cx);
                        cx.notify();
                    }
                    this.finish_pane_resize(PaneResizeKind::Terminal);
                    motion::set_hover(handle_key, false, this.reduced_motion);
                    window.refresh();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, window, _| {
                    this.finish_pane_resize(PaneResizeKind::Terminal);
                    motion::set_hover(handle_key, false, this.reduced_motion);
                    window.refresh();
                }),
            );

        crate::terminal::dock::terminal(geometry, self.terminal_geometry.clone(), move |geometry| {
            let inner = div()
                .h(px(geometry.content_height))
                .w_full()
                .relative()
                .flex()
                .flex_col()
                .child(div().flex_1().min_h_0().child(panel))
                .child(handle.absolute().top_0().left_0().right_0());

            div()
                .w_full()
                .flex_none()
                .overflow_hidden()
                .when(geometry.height > 0.0, |el| el.border_t_1())
                .border_color(border)
                .h(px(geometry.height))
                .child(inner)
                .into_any_element()
        })
        .into_any_element()
    }

    fn render_status_strip(&mut self, composer_width: f32, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).clone();
        let now = Utc::now();
        let state = self.state.read(cx);

        let strip = div()
            .h(px(Theme::STATUS_STRIP_HEIGHT))
            .flex_none()
            .w_full()
            .max_w(px(composer_width))
            .mx_auto()
            .flex()
            .items_center()
            .gap(px(Theme::SPACE_SM))
            .px(px(Theme::SPACE_LG + 8.0))
            .text_size(crate::typography::ui_rems(11.0));

        let Some(chat_id) = state.selected_chat.clone() else {
            return strip.into_any_element();
        };
        let indicator = state.indicator_for(&chat_id, now);

        let started = state
            .session_for(&chat_id)
            .and_then(|s| s.started_at)
            .into_iter()
            .chain(state.pending_send_started(&chat_id, now))
            .max();
        let elapsed_secs = started
            .map(|t| now.signed_duration_since(t).num_seconds().max(0))
            .unwrap_or(0);
        let sending = self.composer.read(cx).is_sending();

        let _ = elapsed_secs;
        match indicator {
            Indicator::Working => strip.into_any_element(),

            Indicator::AwaitingInput => strip.into_any_element(),
            Indicator::Errored => strip
                .text_color(theme.danger)
                .child(SharedString::from("Run failed"))
                .into_any_element(),
            Indicator::None if sending => strip
                .child(loaders::gradient_spinner(
                    "sending-indicator",
                    &theme,
                    2.5,
                    cx.entity_id(),
                    cx,
                ))
                .child(
                    div()
                        .text_size(crate::typography::ui_rems(12.0))
                        .text_color(theme.text_muted)
                        .child(SharedString::from("Sending…")),
                )
                .into_any_element(),
            Indicator::None => strip.into_any_element(),
        }
    }

    fn render_right_pane(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let exiting = self.fit_exit_width(1).is_some();
        if !self.horizontal_fit().right && !exiting {
            return Empty.into_any_element();
        }
        let theme = Theme::of(cx).clone();
        let showing = self.right_pane_open(cx) || self.tween_active(self.right_tween) || exiting;
        let content: AnyElement = if showing {
            match self.resolved_right_active(cx) {
                RightSurface::File(id) => {
                    if let Some(file) = self.file_surfaces.get(&id).cloned() {
                        if self.right_pane_open(cx) {
                            file.update(cx, |file, cx| file.ensure_loaded(cx));
                        }
                        file.into_any_element()
                    } else {
                        self.render_surface_picker(cx)
                    }
                }
                RightSurface::Diff(id) if self.diffs.contains_key(&id) => {
                    let changes = self.diffs.get(&id).cloned().expect("checked");

                    changes.update(cx, |changes, cx| changes.ensure_content(cx));

                    let controls =
                        changes.update(cx, |changes, cx| changes.render_header_controls(cx));
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .child(crate::surface_chrome::toolbar(&theme).child(controls))
                        .child(div().flex_1().min_h_0().child(changes))
                        .into_any_element()
                }
                RightSurface::Browser(id) => self
                    .browsers
                    .get(&id)
                    .cloned()
                    .map(|browser| browser.into_any_element())
                    .unwrap_or_else(|| self.render_surface_picker(cx)),
                RightSurface::Terminal(tab) => {
                    let panel = self.right_terminal_panel(cx);

                    let resize_suspended = self.tween_active(self.right_tween)
                        || self.tween_active(self.files_tween)
                        || self.tween_active(self.sidebar_tween);
                    panel.update(cx, |panel, cx| {
                        panel.set_resize_suspended(resize_suspended);
                        panel.select_tab_by_key(tab, cx);
                    });
                    panel.into_any_element()
                }
                RightSurface::SideChat(id) => self.render_side_chat(id, cx),
                RightSurface::PullRequest(id) => self
                    .render_chat_pull_request(id, cx)
                    .unwrap_or_else(|| self.render_surface_picker(cx)),
                RightSurface::Subagent(id) if self.subagent_tabs.contains_key(&id) => {
                    let transcript = self
                        .subagent_tabs
                        .get(&id)
                        .expect("checked")
                        .transcript
                        .clone();

                    let pill = transcript.read(cx).jump_button_shown().then(|| {
                        div()
                            .absolute()
                            .bottom(px(16.0))
                            .left_0()
                            .right_0()
                            .flex()
                            .justify_center()
                            .child(self.jump_pill(
                                "subagent-jump-to-bottom",
                                "subagent-jump-pill",
                                transcript.clone(),
                                cx,
                            ))
                    });

                    div()
                        .size_full()
                        .relative()
                        .flex()
                        .flex_col()
                        .child(div().flex_1().min_h_0().child(transcript))
                        .children(pill)
                        .into_any_element()
                }
                _ => self.render_surface_picker(cx),
            }
        } else {
            gpui::Empty.into_any_element()
        };

        let panel_bg = theme.panel_bg();
        let panel = div()
            .id("right-pane-focus")
            .debug_selector(|| "right-pane".into())
            .track_focus(&self.navigation_focus.right)
            .capture_any_mouse_down(cx.listener(|this, _, window, cx| {
                this.capture_navigation_focus(true, false, window, cx);
            }))
            .on_key_down(|event, _, cx| navigation_focus::copy_transcript_selection(event, cx))
            .size_full()
            .flex()
            .flex_col()
            .when(!self.right_pane_expanded, |el| {
                el.border_l_1().border_color(theme.border)
            })
            .when(
                Self::window_corner_radius(window) > 0.0 && self.files_visible_width(cx) <= 0.0,
                |el| {
                    let corner = Self::window_corner_radius(window);
                    el.rounded_tr(px(corner)).rounded_br(px(corner))
                },
            )
            .bg(panel_bg)
            .overflow_hidden()
            .when(
                !matches!(self.resolved_right_active(cx), RightSurface::SideChat(_)),
                |el| el.pt(px(Theme::TITLEBAR_HEIGHT)),
            )
            .child(content);
        let target = self.right_target(cx);
        let edge_offset = self.eval_resize_edge_bounce(
            self.right_edge_bounce,
            self.right_pane_open(cx) && !self.right_pane_expanded,
        );
        self.right_pane_container(
            target,
            self.right_visible_width(cx),
            edge_offset,
            div().h_full().relative().child(panel).into_any_element(),
        )
    }

    fn render_surface_picker(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).clone();
        let text = theme.text;
        let muted = theme.text_muted;
        let border = theme.border;
        let border_strong = theme.border_strong;
        let row = |id: &'static str, icon_path: &'static str, title: &'static str| {
            div()
                .id(id)
                .w_full()
                .h(px(44.0))
                .px(px(14.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(border)
                .bg(crate::theme::ink(0.02))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .cursor_pointer()
                .hover(move |s| s.bg(crate::theme::ink(0.05)).border_color(border_strong))
                .child(icon(icon_path).size(px(15.0)).flex_none().text_color(muted))
                .child(
                    div()
                        .text_size(crate::typography::ui_rems(13.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(text)
                        .child(SharedString::from(title)),
                )
        };
        div()
            .size_full()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.0))
            .child(
                div()
                    .w_full()
                    .max_w(px(280.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        row("surface-card-browser", icons::GLOBE, "Browser").on_click(cx.listener(
                            |this, _, window, cx| this.add_browser_surface(None, window, cx),
                        )),
                    )
                    .child(
                        row("surface-card-terminal", icons::TERMINAL, "Terminal").on_click(
                            cx.listener(|this, _, _, cx| {
                                this.add_terminal_surface(cx);
                            }),
                        ),
                    )
                    .when(self.space_git_detected(cx), |el| {
                        el.child(row("surface-card-diffs", icons::LIST, "Diffs").on_click(
                            cx.listener(|this, _, window, cx| {
                                this.add_diff_surface(window, cx);
                            }),
                        ))
                        .child(
                            row("surface-card-history", icons::GIT_BRANCH, "History").on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.add_history_surface(window, cx);
                                }),
                            ),
                        )
                    }),
            )
            .into_any_element()
    }

    fn close_right_plus(&mut self, cx: &mut Context<Self>) {
        if self.right_plus.begin_close() {
            popover::reap_popup(cx, |shell: &mut Self| &mut shell.right_plus);
        }
        cx.notify();
    }

    pub(crate) fn render_right_tab_strip(&mut self, cx: &mut Context<Self>) -> AnyElement {
        use crate::surface_chrome::{
            TAB_CHIP_HEIGHT as CHIP_H, TAB_CHIP_SLOT as CHIP_SLOT, TAB_CHIP_WIDTH as CHIP_W,
        };

        let theme = Theme::of(cx).clone();

        if self.right_tab_drag.is_some() && !cx.has_active_drag() {
            self.right_tab_drag = None;
        }
        let rows = self.right_surface_rows(cx);
        let count = rows.len();
        let active = self.resolved_right_active(cx);
        let drag = self
            .right_tab_drag
            .as_ref()
            .map(|d| (d.from, d.over, d.epoch, d.prev_over));

        let scroll_for_drag = self.right_tab_scroll.clone();
        let mut strip = div()
            .id("right-surface-strip")
            .track_focus(&self.navigation_focus.tabs)
            .capture_any_mouse_down(cx.listener(|this, _, window, cx| {
                this.capture_navigation_focus(true, true, window, cx);
            }))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .min_w_0()
            .overflow_x_scroll()
            .track_scroll(&self.right_tab_scroll)
            .when(cfg!(target_os = "windows"), |strip| strip.occlude())
            .on_drag_move::<RightTabDrag>(cx.listener(
                move |this, event: &gpui::DragMoveEvent<RightTabDrag>, _, cx| {
                    let payload = event.drag(cx);
                    if payload.panel_key != this.panel_key(cx) {
                        return;
                    }
                    let from = payload.from;
                    let rel_x = f32::from(event.event.position.x)
                        - f32::from(event.bounds.left())
                        - f32::from(scroll_for_drag.offset().x);
                    let over = crate::terminal::panel::drop_index(rel_x, CHIP_SLOT, count);
                    this.update_right_tab_drag_over(from, over, cx);
                },
            ))
            .on_drop::<RightTabDrag>(cx.listener(move |this, payload: &RightTabDrag, _, cx| {
                if payload.panel_key != this.panel_key(cx) {
                    this.right_tab_drag = None;
                    cx.notify();
                    return;
                }
                let to = this
                    .right_tab_drag
                    .as_ref()
                    .map(|d| d.over)
                    .unwrap_or(payload.from);
                this.right_tab_drag = None;
                this.reorder_right_tabs(payload.from, to, cx);
            }));
        for (ix, (surface, title, dirty, detail)) in rows.into_iter().enumerate() {
            let is_active = surface == active;
            let file_identity_path = detail.as_ref().cloned().unwrap_or_else(|| title.clone());
            let harness_icon = match surface {
                RightSurface::SideChat(id) => self.side_chats.get(&id).and_then(|tab| {
                    tab.state
                        .read(cx)
                        .selected_chat_row()
                        .and_then(|chat| chat.config.as_ref().map(|config| config.harness))
                }),
                RightSurface::Subagent(id) => {
                    self.subagent_tabs.get(&id).and_then(|tab| tab.harness)
                }
                _ => None,
            }
            .map(crate::pickers::harness_brand_icon);
            let icon_path = match surface {
                RightSurface::File(_) => icons::DOCUMENT,
                RightSurface::Diff(id) => self
                    .diffs
                    .get(&id)
                    .map(|changes| {
                        if changes.read(cx).is_history() {
                            icons::GIT_BRANCH
                        } else {
                            icons::LIST
                        }
                    })
                    .unwrap_or(icons::LIST),
                RightSurface::SideChat(_) => icons::CHAT_ROUND_LINE,
                RightSurface::Subagent(_) => icons::BOT,
                RightSurface::Terminal(_) => icons::TERMINAL,
                RightSurface::Browser(_) => icons::GLOBE,
                RightSurface::PullRequest(_) => icons::PULL_REQUEST,
                RightSurface::Picker => icons::PLUS,
            };

            let browser_favicon = match surface {
                RightSurface::Browser(id) => self
                    .browsers
                    .get(&id)
                    .and_then(|b| b.read(cx).favicon.clone()),
                _ => None,
            };
            let subagent_running = match surface {
                RightSurface::SideChat(id) => self.side_chats.get(&id).is_some_and(|tab| {
                    let state = tab.state.read(cx);
                    state
                        .selected_chat
                        .as_deref()
                        .is_some_and(|id| state.indicator_for(id, Utc::now()) == Indicator::Working)
                }),
                RightSurface::Browser(id) => self
                    .browsers
                    .get(&id)
                    .is_some_and(|b| b.read(cx).page.loading),
                RightSurface::PullRequest(id) => self.chat_pull_request_loading(id, cx),
                RightSurface::Subagent(id) => self.subagent_tabs.get(&id).is_some_and(|tab| {
                    self.state
                        .read(cx)
                        .sub_transcript(&tab.doc_id)
                        .last()
                        .is_some_and(|e| e.status == Some(space_doc::MessageStatus::Streaming))
                }),
                _ => false,
            };
            let ghost_title = title.clone();
            let workspace_path = self.workspace_path_for_surface(surface, cx);
            let accessible_name = detail.as_ref().unwrap_or(&title);
            let accessible_label = if dirty {
                format!("{accessible_name}, unsaved changes")
            } else {
                accessible_name.to_string()
            };
            let leading = if subagent_running {
                loaders::mini_glyph_spinner(
                    format!("subagent-tab-{ix}"),
                    2.0,
                    theme.glyph,
                    cx.entity_id(),
                    cx,
                )
                .into_any_element()
            } else if let Some(favicon) = browser_favicon {
                gpui::img(favicon).size(px(12.0)).into_any_element()
            } else if matches!(surface, RightSurface::File(_)) {
                crate::file_icons::icon(
                    crate::file_icons::FileIconIdentity::file(file_identity_path.as_ref()),
                    theme.appearance,
                )
                .size(px(14.0))
                .when(!is_active, |icon| icon.opacity(0.78))
                .into_any_element()
            } else if let Some((icon_path, Some(brand_color))) = harness_icon {
                icon(icon_path)
                    .size(px(12.0))
                    .text_color(brand_color.opacity(if is_active { 1.0 } else { 0.7 }))
                    .into_any_element()
            } else {
                let icon_path = harness_icon.map_or(icon_path, |(path, _)| path);
                crate::surface_chrome::tab_chip_icon(icon_path, is_active, &theme)
            };
            let chip = crate::surface_chrome::tab_chip(
                crate::surface_chrome::TabChip {
                    id: "right-surface-tab",
                    close_id: "right-surface-close",
                    ix,
                    active: is_active,
                    title,
                    dirty,
                    leading,
                },
                &theme,
                cx.listener(move |this, _, window, cx| {
                    this.close_right_surface(surface, window, cx);
                }),
            )
            .aria_label(accessible_label)
            .when_some(detail, |chip, detail| {
                chip.tooltip(crate::settings::widgets::text_tooltip(detail))
                    .tooltip_show_delay(Duration::from_millis(350))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.activate_right_surface(surface, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    let chat_id = match surface {
                        RightSurface::SideChat(id) => this
                            .side_chats
                            .get(&id)
                            .filter(|tab| tab.fork.is_none())
                            .and_then(|tab| tab.state.read(cx).selected_chat.clone())
                            .unwrap_or_default(),
                        _ => String::new(),
                    };
                    this.chat_menu.open(ChatMenuState {
                        chat_id,
                        tab: Some((this.panel_key(cx), surface)),
                        position: event.position,
                        page: ChatMenuPage::Root,
                    });
                    cx.notify();
                }),
            )
            .on_mouse_down(
                gpui::MouseButton::Middle,
                cx.listener(move |this, _, window, cx| {
                    this.close_right_surface(surface, window, cx);
                }),
            )
            .on_drag(
                RightTabDrag {
                    panel_key: self.panel_key(cx),
                    from: ix,
                    title: ghost_title,
                    workspace_path,
                },
                |payload, _point, _, cx| {
                    let title = payload.title.clone();
                    cx.stop_propagation();
                    cx.new(|_| SurfaceTabGhost { title })
                },
            )
            .on_drop::<RightTabDrag>(cx.listener(
                move |this, payload: &RightTabDrag, _, cx| {
                    if payload.panel_key != this.panel_key(cx) {
                        this.right_tab_drag = None;
                        cx.notify();
                        return;
                    }
                    let to = this
                        .right_tab_drag
                        .as_ref()
                        .map(|d| d.over)
                        .unwrap_or(payload.from);
                    this.right_tab_drag = None;
                    this.reorder_right_tabs(payload.from, to, cx);
                },
            ));

            let wrapped: AnyElement = match drag {
                Some((from, over, epoch, prev_over)) if ix != from => {
                    let target = crate::terminal::panel::slide_offset(ix, from, over) * CHIP_SLOT;
                    let start =
                        crate::terminal::panel::slide_offset(ix, from, prev_over) * CHIP_SLOT;
                    div()
                        .relative()
                        .child(chip.with_animation(
                            ("right-tab-slide", (ix as u64) | ((epoch as u64) << 32)),
                            TAB_SLIDE.animation(),
                            move |el, t| el.left(px(motion::lerp(start, target, t))),
                        ))
                        .into_any_element()
                }
                Some((from, ..)) if ix == from => div()
                    .w(px(CHIP_W))
                    .h(px(CHIP_H))
                    .flex_none()
                    .into_any_element(),
                _ => chip.into_any_element(),
            };
            strip = strip.child(wrapped);
        }

        let plus_open = self.right_plus.get().is_some();
        let plus_fade = "right-surface-add-fade";
        let mut plus = div()
            .id("right-surface-add")
            .size(px(24.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .cursor_pointer()
            .bg(motion::hover_blend(
                plus_fade,
                crate::theme::wash(0.0),
                crate::theme::wash(0.11),
            ))
            .on_hover(motion::hover_listener(plus_fade))
            .block_mouse_except_scroll()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, _| {
                    window.prevent_default();
                    this.right_plus.note_trigger_press();
                }),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                if this.right_plus.take_press_was_open() {
                    this.close_right_plus(cx);
                } else {
                    this.right_plus.open(());
                    cx.notify();
                }
            }))
            .tooltip(crate::settings::widgets::text_tooltip("New tab"))
            .child(
                icon(icons::PLUS)
                    .size(px(13.0))
                    .text_color(theme.text_muted),
            );
        if plus_open {
            let closing = self.right_plus.closing_since();
            let menu = popover::popover_card(&theme)
                .w(px(168.0))
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_right_plus(cx)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            popover::menu_row(&theme, false, "right-plus-files")
                                .id("right-plus-files-row")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.add_files_surface(window, cx);
                                    this.close_right_plus(cx);
                                }))
                                .child(
                                    icon(icons::FOLDER_WITH_FILES)
                                        .size(px(13.0))
                                        .text_color(theme.text_muted),
                                )
                                .child(SharedString::from("Files")),
                        )
                        .child(
                            popover::menu_row(&theme, false, "right-plus-browser")
                                .id("right-plus-browser-row")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.add_browser_surface(None, window, cx);
                                    this.close_right_plus(cx);
                                }))
                                .child(
                                    icon(icons::GLOBE)
                                        .size(px(13.0))
                                        .text_color(theme.text_muted),
                                )
                                .child(SharedString::from("Browser")),
                        )
                        .child(
                            popover::menu_row(&theme, false, "right-plus-terminal")
                                .id("right-plus-terminal-row")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.add_terminal_surface(cx);
                                    this.close_right_plus(cx);
                                }))
                                .child(
                                    icon(icons::TERMINAL)
                                        .size(px(13.0))
                                        .text_color(theme.text_muted),
                                )
                                .child(SharedString::from("Terminal")),
                        )
                        .when(self.space_git_detected(cx), |menu| {
                            menu.child(
                                popover::menu_row(&theme, false, "right-plus-diff")
                                    .id("right-plus-diff-row")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_diff_surface(window, cx);
                                        this.close_right_plus(cx);
                                    }))
                                    .child(
                                        icon(icons::LIST)
                                            .size(px(13.0))
                                            .text_color(theme.text_muted),
                                    )
                                    .child(SharedString::from("Diffs")),
                            )
                            .child(
                                popover::menu_row(&theme, false, "right-plus-history")
                                    .id("right-plus-history-row")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_history_surface(window, cx);
                                        this.close_right_plus(cx);
                                    }))
                                    .child(
                                        icon(icons::GIT_BRANCH)
                                            .size(px(13.0))
                                            .text_color(theme.text_muted),
                                    )
                                    .child(SharedString::from("History")),
                            )
                        }),
                )
                .into_any_element();
            plus = plus.relative().child(popover::anchored_menu_below_gap(
                "right-plus-menu",
                menu,
                closing,
                10.0,
            ));
        }

        strip = strip.when(count > 0, |strip| strip.child(plus));
        crate::surface_chrome::tab_strip_region(strip, &self.right_tab_scroll, &theme)
    }

    fn toggle_right_pane_expand(&mut self, cx: &mut Context<Self>) {
        if !self.right_pane_shown(cx) {
            return;
        }

        let from = self.right_visible_width(cx);
        let content_from = self.right_content_width(self.right_target(cx));
        self.right_edge_bounce = None;
        self.right_resize_edge = None;
        self.finish_pane_resize(PaneResizeKind::Right);
        let sidebar_now = self.sidebar_now();
        let from_main = self.main_content_width(self.main_target_width(from, cx), cx);
        self.right_pane_expanded = !self.right_pane_expanded;
        let to = self.right_target(cx);
        let right_transition = self.panel_tween(from, to);
        self.right_tween = Some(right_transition);
        self.right_content_tween = Some(WidthTween {
            from: content_from,
            ..right_transition
        });
        self.main_takeover_tween = Some(WidthTween {
            from: from_main,
            to: conversation_width(
                self.viewport_width - self.files_reserved_width(cx),
                sidebar_now,
                to,
            ),
            ..right_transition
        });
        cx.notify();
    }
}

fn window_control_button(
    id: &'static str,
    icon_path: &'static str,
    label: &'static str,
    theme: &Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let glyph = icon(icon_path).size(px(16.0)).text_color(theme.text_muted);
    window_control_button_with(id, glyph, label, theme, on_click)
}

fn window_control_button_with(
    id: &'static str,
    glyph: impl IntoElement,
    label: &'static str,
    theme: &Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let fade_key = format!("window-control-{id}");
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .size(px(24.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .cursor_pointer()
        .bg(motion::hover_blend(
            &fade_key,
            theme.glass_hover().opacity(0.0),
            theme.glass_hover(),
        ))
        .on_hover(motion::hover_listener(fade_key))
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx)
        })
        .child(glyph)
        .tooltip(crate::settings::widgets::text_tooltip(label))
}

const WINDOWS_CAPTION_BUTTON_WIDTH: f32 = 36.0;
const WINDOWS_CAPTION_WIDTH: f32 = WINDOWS_CAPTION_BUTTON_WIDTH * 3.0;

fn titlebar_right_padding(is_windows: bool, linux_right_captions: usize, base: f32) -> f32 {
    base + if is_windows {
        WINDOWS_CAPTION_WIDTH
    } else if linux_right_captions > 0 {
        10.0 + caption_buttons_width(linux_right_captions)
    } else {
        0.0
    }
}

fn windows_caption_button(
    id: &'static str,
    glyph: &'static str,
    area: WindowControlArea,
    theme: &Theme,
    close: bool,
) -> impl IntoElement {
    let (hover_bg, hover_fg, active_bg, active_fg) = if close {
        let red: gpui::Hsla = gpui::rgb(0xe81123).into();
        (
            red,
            gpui::white(),
            red.opacity(0.8),
            gpui::white().opacity(0.8),
        )
    } else {
        (
            theme.glass_hover(),
            theme.text,
            theme.glass_hover().opacity(0.7),
            theme.text,
        )
    };
    div()
        .id(id)
        .w(px(WINDOWS_CAPTION_BUTTON_WIDTH))
        .h_full()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .text_size(crate::typography::ui_rems(10.0))
        .text_color(theme.text)
        .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
        .active(move |style| style.bg(active_bg).text_color(active_fg))
        .occlude()
        .window_control_area(area)
        .child(glyph)
}

fn linux_caption_button(
    id: &'static str,
    label: &'static str,
    icon_path: &'static str,
    close: bool,
    theme: &Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let (muted, hover_bg, hover_fg) = if close {
        let red: gpui::Hsla = gpui::rgb(0xe81123).into();
        (theme.text_muted, red, gpui::white())
    } else {
        (theme.text_muted, theme.glass_hover(), theme.text)
    };
    div()
        .id(id)
        .group("linux-caption-button")
        .size(px(24.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .cursor_pointer()
        .hover(move |style| style.bg(hover_bg))
        .role(gpui::Role::Button)
        .aria_label(label)
        .tooltip(crate::settings::widgets::text_tooltip(label))
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx)
        })
        .child(
            icon(icon_path)
                .size(px(16.0))
                .text_color(muted)
                .group_hover("linux-caption-button", move |style| {
                    style.text_color(hover_fg)
                }),
        )
}

fn nav_history_button(
    id: &'static str,
    icon_path: &'static str,
    label: &'static str,
    enabled: bool,
    theme: &Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    if !enabled {
        return div()
            .size(px(24.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .child(
                icon(icon_path)
                    .size(px(16.0))
                    .text_color(theme.text_muted.opacity(0.35)),
            )
            .into_any_element();
    }
    window_control_button(id, icon_path, label, theme, on_click).into_any_element()
}

fn header_icon_button(
    id: &'static str,
    icon_path: &'static str,
    label: &'static str,
    theme: &Theme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let glyph = icon(icon_path).size(px(16.0)).text_color(theme.text_muted);
    header_icon_button_with(id, glyph, label, on_click)
}

fn header_icon_button_with(
    id: &'static str,
    glyph: impl IntoElement,
    label: &'static str,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let fade_key = format!("header-icon-{id}");
    div()
        .id(id)
        .debug_selector(|| id.into())
        .size(px(28.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .cursor_pointer()
        .bg(motion::hover_blend(
            &fade_key,
            crate::theme::wash(0.0),
            crate::theme::wash(0.11),
        ))
        .on_hover(motion::hover_listener(fade_key))
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_click(event, window, cx)
        })
        .tooltip(crate::settings::widgets::text_tooltip(label))
        .child(glyph)
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Utc::now();
        let wake = shell_clock_wake(self.state.read(cx), now);
        self.clock
            .arm(wake, now, |shell: &mut Shell| &mut shell.clock, cx);
        let active_files_key = self.panel_key(cx);
        let hidden_explorers = self
            .files
            .iter()
            .filter(|(key, _)| {
                key.as_str() != active_files_key || !matches!(self.route, Route::Chat)
            })
            .map(|(_, files)| files.clone())
            .collect::<Vec<_>>();
        for files in hidden_explorers {
            files.update(cx, |files, cx| files.suspend_tree_interactions(cx));
        }
        settings::wallpaper::preload(cx);
        self.sync_voice_stage(window, cx);
        self.navigation_focus
            .remember(&self.shortcut_focus, window, cx);
        if let Some(command) = self.pending_workspace_command.take() {
            use crate::composer::WorkspaceCommand;
            match command {
                WorkspaceCommand::Model => self
                    .composer
                    .update(cx, |c, cx| c.open_model_menu(window, cx)),
                WorkspaceCommand::New => self.open_new_session(None, cx),
                WorkspaceCommand::Resume => self.toggle_command_palette(window, cx),
                WorkspaceCommand::Settings => self.open_last_settings(cx),
                WorkspaceCommand::Diff if !self.active_chat.is_empty() => {
                    self.add_diff_surface(window, cx)
                }
                WorkspaceCommand::Files if !self.active_chat.is_empty() => {
                    self.add_files_surface(window, cx)
                }
                WorkspaceCommand::Terminal if !self.active_chat.is_empty() => {
                    self.add_terminal_surface(cx)
                }
                WorkspaceCommand::Rename if !self.active_chat.is_empty() => {
                    self.open_rename_chat(self.active_chat.clone(), cx)
                }
                WorkspaceCommand::Stop => {
                    self.composer.update(cx, |c, cx| c.interrupt_selected(cx))
                }
                _ => {}
            }
        }
        self.focus_rename_chat(window, cx);

        self.render_time = Some(self.motion_time());
        if self.all_file_edits_flushed(cx)
            && let Some(action) = self.pending_exit.take()
        {
            let shell = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                if matches!(action, PendingExit::Quit) {
                    crate::app_menus::request_quit(cx);
                } else {
                    shell
                        .update(cx, |shell, cx| match action {
                            PendingExit::CloseWindow => {
                                if shell.prepare_window_close(cx) {
                                    window.remove_window();
                                }
                            }
                            PendingExit::InstallUpdate(staged) => {
                                shell.apply_staged_update(staged, cx)
                            }
                            PendingExit::Quit => unreachable!(),
                        })
                        .ok();
                }
            });
        }
        crate::transcript::record_view_frame("shell");
        self.observe_viewport_width(f32::from(window.viewport_size().width), cx);

        self.settings.appearance = crate::appearance::mode(cx);
        self.settings.theme_selection = crate::appearance::themes(cx);
        self.settings.accent = crate::appearance::accent(cx);
        self.settings.surface = crate::appearance::surface(cx);
        self.pull_settings(cx);
        let theme = Theme::of(cx);

        let (frost, text, font) = (theme.glass(), theme.text, theme.font_sans.clone());
        let gate = self
            .debug_gate
            .clone()
            .unwrap_or_else(|| self.state.read(cx).gate());

        self.sync_browser_profile(cx);

        self.reduced_motion = motion::reduced_motion(cx);
        self.motion_active.set(false);
        self.track_horizontal_fit(cx);

        if !matches!(gate, GatePhase::Ready)
            || matches!(self.route, Route::Settings(_))
            || self.sidebar_target() <= 0.0
        {
            self.dismiss_session_card(cx);
        }
        self.suspend_hidden_right_images(cx);

        let browser_active = matches!(gate, GatePhase::Ready)
            && matches!(self.route, Route::Chat)
            && (self.horizontal_fit().right || self.fit_exit_width(1).is_some())
            && (self.right_pane_open(cx) || self.tween_active(self.right_tween));

        let browser_dragging = cx.has_active_drag();
        #[cfg(target_os = "macos")]
        let browser_resize_inset = if self.right_pane_open(cx)
            && !self.right_pane_expanded
            && !self.tween_active(self.right_tween)
        {
            px(PANE_RESIZE_HITBOX_HALF_WIDTH - 1.0)
        } else {
            px(0.0)
        };
        #[cfg(any(target_os = "macos", windows))]
        let browser_overlay_width = px(if self.files_visible_width(cx) > 0.0 {
            self.files_visible_width(cx) + PANE_RESIZE_HITBOX_HALF_WIDTH
        } else {
            0.0
        });
        let selected_surface = self.resolved_right_active(cx);
        for (id, browser) in &self.browsers {
            let presentation = crate::browser::model::presentation(
                browser_active && selected_surface == RightSurface::Browser(*id),
                browser_dragging,
            );
            browser.update(cx, |browser, cx| {
                #[cfg(target_os = "macos")]
                browser.set_resize_inset(browser_resize_inset, cx);
                #[cfg(any(target_os = "macos", windows))]
                browser.set_right_occlusion(browser_overlay_width, cx);
                browser.set_shortcuts(&self.settings.keymap);
                browser.set_presentation(presentation, cx);
            });
        }

        let fullscreen = window.is_fullscreen();
        if self.fullscreen != Some(fullscreen) {
            if self.fullscreen.is_some() && cfg!(target_os = "macos") {
                self.titlebar_tween = Some(WidthTween::new(
                    titlebar_cluster_start(!fullscreen),
                    titlebar_cluster_start(fullscreen),
                ));
            }
            self.fullscreen = Some(fullscreen);
        }

        self.linux_captions = Self::resolve_linux_captions(window, cx);
        if cfg!(target_os = "linux") && self.button_layout_sub.is_none() {
            self.button_layout_sub =
                Some(cx.observe_button_layout_changed(window, |_, _, cx| cx.notify()));
        }

        if self.activation_sub.is_none() {
            let active = window.is_window_active();
            self.state
                .update(cx, |state, cx| state.set_viewport_focused(active, cx));
            self.activation_sub = Some(cx.observe_window_activation(
                window,
                |this: &mut Shell, window, cx| {
                    motion::window_activation_changed(window.is_window_active(), cx);
                    let active = window.is_window_active();
                    this.state.update(cx, |state, cx| {
                        state.set_viewport_focused(active, cx);
                    });
                    if window.is_window_active()
                        && let Some(update) = crate::app_update::AppUpdate::global(cx)
                    {
                        update.read(cx).poke();
                    }
                    if window.is_window_active() && !this.voice.read(cx).offered() {
                        this.check_voice_codex(true, cx);
                    }
                    if !window.is_window_active() {
                        this.reset_command_palette_key_state();
                        this.set_jump_hints(false, cx);
                        this.composer.update(cx, |composer, cx| {
                            composer.set_queue_shortcut_revealed(false, cx)
                        });
                    }
                },
            ));
        }

        if self.focus_sub.is_none() {
            self.focus_sub = Some(cx.on_focus_lost(window, |this: &mut Shell, window, cx| {
                let root = this.shortcut_focus.clone();
                let (preferred, unfocused) = this.navigation_focus_fallback(cx);
                window.on_next_frame(move |window, cx| {
                    restore_mounted_focus(&root, &preferred, &unfocused, window, cx);
                });
                cx.notify();
            }));
        }
        if self.settings_restore_pending {
            self.settings_restore_pending = false;
            let target = self
                .settings_return_focus
                .take()
                .unwrap_or_else(|| self.composer.focus_handle(cx));
            window.on_next_frame(move |window, cx| window.focus(&target, cx));
        }
        let shortcut_focus = self.shortcut_focus.clone();
        let (preferred_focus, unfocused) = self.navigation_focus_fallback(cx);
        window.defer(cx, move |window, cx| {
            restore_mounted_focus(&shortcut_focus, &preferred_focus, &unfocused, window, cx);
        });

        if !window.is_window_active() {
            self.set_jump_hints(false, cx);
        } else if self.jump_hints {
            self.update_jump_hints(&window.modifiers(), cx);
        }

        let root = div()
            .id("shell-root")
            .track_focus(&self.shortcut_focus)
            .child(div().track_focus(&self.unfocused))
            .relative()
            .flex()
            .flex_row()
            .size_full()
            .bg(frost)
            .when(Self::linux_window_floating(window), |el| {
                el.rounded(px(LINUX_WINDOW_CORNER_RADIUS)).overflow_hidden()
            })
            .text_color(text)
            .font_family(font)
            .text_size(crate::typography::ui_rems(14.0))
            .on_drag_move::<SidebarSessionDrag>(cx.listener(Self::contain_pinned_session_drag))
            .on_drop::<SidebarSessionDrag>(cx.listener(|this, _, _, cx| {
                this.cancel_sidebar_session_transfer(cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.sidebar_session_transfer.is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.sidebar_session_transfer.is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, _, cx| this.navigate_back(cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _, _, cx| this.navigate_forward(cx)),
            )
            .capture_key_down(cx.listener(Self::on_key_down_capture))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_drag_move(cx.listener(Self::on_sidebar_drag))
            .on_drag_move(cx.listener(Self::on_right_pane_drag))
            .on_drag_move(cx.listener(Self::on_pull_request_pane_drag))
            .on_drag_move(cx.listener(Self::on_files_panel_drag))
            .on_drag_move(cx.listener(Self::on_terminal_drag))
            .on_action(cx.listener(|this, _: &ToggleTerminal, window, cx| {
                if matches!(this.route, Route::Chat) {
                    this.toggle_terminal(window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &SaveFile, _, cx| {
                if matches!(this.route, Route::Chat) && this.right_pane_open(cx) {
                    let file = match this.resolved_right_active(cx) {
                        RightSurface::File(id) => this.file_surfaces.get(&id).cloned(),
                        _ => None,
                    };
                    if let Some(file) = file {
                        file.update(cx, |file, cx| file.save_active_document(cx));
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                if !matches!(this.route, Route::Settings(_)) {
                    this.toggle_sidebar(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RandomWallpaper, _, cx| {
                this.random_wallpaper(cx);
            }))
            .on_action(cx.listener(
                |this, action: &crate::pull_request_detail::OpenPullRequest, window, cx| {
                    if this.chat_pull_requests_available() {
                        let target = this.chat_pull_request_device(action.1.clone(), cx);
                        this.open_chat_pull_request(action.0.clone(), target, window, cx);
                        return;
                    }
                    let target = if let Some(device) = action.1.clone() {
                        (Some(device.as_str()) != this.state.read(cx).local_device_id.as_deref())
                            .then_some(device)
                    } else if matches!(this.route, Route::PullRequests) {
                        None
                    } else {
                        let state = this.state.read(cx);
                        state.selected_chat_row().and_then(|chat| {
                            (Some(chat.device_id.as_str()) != state.local_device_id.as_deref())
                                .then(|| chat.device_id.clone())
                        })
                    };

                    this.enter_pull_requests_route(cx);
                    this.nav.push(NavEntry::PullRequest {
                        url: action.0.clone(),
                        device: target.clone(),
                    });
                    this.show_pull_request_detail(action.0.clone(), target, window, cx);
                },
            ))
            .on_action(cx.listener(
                |this,
                 action: &crate::pull_request_detail::OpenPullRequestInBrowser,
                 window,
                 cx| {
                    this.browse_chat_pull_request(action.0.clone(), window, cx);
                },
            ))
            .on_action(cx.listener(
                |this, _: &crate::pull_request_detail::ClosePullRequest, _, cx| {
                    if let Some(ix) = this.pull_request_pane.active_index() {
                        this.close_pull_request_tab(ix, cx);
                    }
                },
            ))
            .on_action(cx.listener(
                |this, _: &crate::pull_request_detail::AddPullRequestProject, _, cx| {
                    this.open_add_space(cx);
                },
            ))
            .on_action(cx.listener(
                |this, action: &crate::pull_request_detail::StartPullRequestSession, _, cx| {
                    if this.state.read(cx).space_row(&action.project_id).is_none() {
                        this.open_add_space(cx);
                        return;
                    }
                    this.open_new_session(
                        Some(NewSessionTarget::Project(action.project_id.clone())),
                        cx,
                    );

                    let composer = this.composer.clone();
                    let prompt = action.prompt.clone();
                    cx.defer(move |cx| {
                        composer.update(cx, |composer, cx| {
                            composer.input.update(cx, |input, cx| {
                                let draft = input.text().trim_end();
                                let text = if draft.is_empty() {
                                    prompt
                                } else {
                                    format!("{draft}\n\n{prompt}")
                                };
                                input.set_text(text, cx)
                            });
                            composer.focus_pending = true;
                            cx.notify();
                        });
                    });
                },
            ))
            .on_action(cx.listener(|this, _: &NewSession, _, cx| this.open_new_session(None, cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, _, cx| this.toggle_settings(cx)))
            .on_action(cx.listener(|this, _: &NextSession, window, cx| {
                this.cycle_navigation(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &PrevSession, window, cx| {
                this.cycle_navigation(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleChanges, window, cx| {
                if matches!(this.route, Route::PullRequests) {
                    this.toggle_pull_request_pane(cx);
                } else if matches!(this.route, Route::Chat) {
                    this.toggle_right_pane(cx);
                    if !this.right_pane_open(cx) {
                        window.focus(&this.composer.focus_handle(cx), cx);
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleFiles, window, cx| {
                if matches!(this.route, Route::Chat) {
                    this.toggle_files_panel(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ArchiveSession, _, cx| {
                if matches!(this.route, Route::Chat) && !this.overlay_owns_keyboard(cx) {
                    this.archive_selected_chat(cx)
                }
            }))
            .on_action(cx.listener(|this, jump: &JumpSession, _, cx| {
                let pickers = this
                    .open_side_chat_pickers(cx)
                    .unwrap_or_else(|| this.composer.read(cx).pickers().clone());
                let handled = pickers.update(cx, |pickers, cx| pickers.jump_model_slot(jump.0, cx));
                if !handled && !this.overlay_owns_keyboard(cx) {
                    this.jump_to_session(jump.0, cx)
                }
            }))
            .on_modifiers_changed(
                cx.listener(|this, event, _, cx| this.on_modifiers_changed(event, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleCommandPalette, window, cx| {
                this.toggle_command_palette(window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenModelPicker, window, cx| {
                if matches!(this.route, Route::Chat) && !this.overlay_owns_keyboard(cx) {
                    let pickers = this.composer.read(cx).pickers().clone();
                    pickers.update(cx, |pickers, cx| pickers.open_model_menu(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &AddSpacePalette, _, cx| {
                if matches!(this.route, Route::Settings(_)) {
                    return;
                }
                if this.add_space.is_some() {
                    this.close_add_space(cx);
                } else {
                    this.open_add_space(cx);
                }
            }));

        let render_gate = gate.clone();
        let root = match &render_gate {
            GatePhase::Ready => 'ready: {
                let window_active = window.is_window_active();

                if window_active {
                    let unseen_selected = {
                        let s = self.state.read(cx);
                        s.selected_chat_row()
                            .filter(|c| {
                                space_proto::view::has_unseen_activity(c, s.session_for(&c.id))
                            })
                            .map(|c| c.id.clone())
                    };
                    if let Some(chat_id) = unseen_selected {
                        self.state
                            .update(cx, |s, cx| s.mark_chat_seen(&chat_id, cx));
                    }
                }

                if self.debug_dialog.as_deref() == Some("model") {
                    self.debug_dialog = None;
                    self.composer
                        .update(cx, |c, cx| c.open_model_menu(window, cx));
                }

                let viewport = f32::from(window.viewport_size().width);
                self.viewport_height = f32::from(window.viewport_size().height);

                self.viewport_width = viewport;

                if let Some(setup) = self.render_setup_page(window, cx) {
                    let overlays = self.render_overlays(window.viewport_size(), window, cx);
                    let drag = self.titlebar_drag_region(
                        "setup-titlebar",
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(Theme::TITLEBAR_HEIGHT)),
                        cx,
                    );
                    let page = div()
                        .size_full()
                        .relative()
                        .child(setup)
                        .child(drag)
                        .children(overlays);
                    break 'ready root.child(motion::fade_in("phase-setup", page));
                }
                if let Route::Settings(section) = self.route {
                    let settings_page = self.render_settings_page(section, window, cx);

                    let voice_stage = self.render_voice_stage(window, cx);
                    let overlays = self.render_overlays(window.viewport_size(), window, cx);
                    let border_color = Theme::of(cx).border;
                    let sidebar_tone =
                        Self::sidebar_tone(self.settings.sidebar_width, border_color, window);
                    let page = div()
                        .size_full()
                        .relative()
                        .child(settings_page)
                        .children(voice_stage)
                        .children(overlays);
                    break 'ready root
                        .children(sidebar_tone)
                        .child(motion::fade_in("phase-app", page));
                }

                let on_chat = matches!(self.route, Route::Chat);
                let on_pull_requests = matches!(self.route, Route::PullRequests);
                if on_pull_requests && let Some((url, device)) = self.pending_pull_request.take() {
                    self.show_pull_request_detail(url, device, window, cx);
                }
                let right_target_width = if on_chat {
                    self.right_visible_width(cx)
                } else if on_pull_requests {
                    self.pull_request_pane_visible_width()
                } else {
                    0.0
                };
                let main_target_width = self.main_target_width(right_target_width, cx);

                self.composer_dock
                    .borrow_mut()
                    .observe_conversation(&self.panel_key(cx));
                let panel_handoff = self.composer_dock.borrow_mut().observe_column(
                    self.state.read(cx).selected_chat.is_some(),
                    (self.sidebar_now(), main_target_width),
                    on_chat && !self.reduced_motion,
                    self.render_time.unwrap_or_else(std::time::Instant::now),
                );
                if panel_handoff {
                    self.motion_active.set(true);
                }
                let main_takeover = self.main_takeover_active();
                let main_content_width = self.main_content_width(main_target_width, cx);
                let transcript_width = self.composer_dock.borrow_mut().transcript_width(
                    main_content_width,
                    self.state.read(cx).selected_chat.is_some(),
                    panel_handoff,
                );
                let main_width = (transcript_width - 10.0).max(0.0);

                let term_h = self.terminal_geometry.get().height;
                let stack_h = (self.bottom_stack.get() - term_h).max(0.0);
                let expected_has_composer = {
                    let state = self.state.read(cx);
                    (!state.spaces.is_empty() || state.no_project) && state.selected_chat.is_some()
                };
                let bottom_stack_ready = bottom_stack_measurement_matches(
                    self.bottom_stack_has_composer.get(),
                    expected_has_composer,
                );
                self.transcript.update(cx, |t, cx| {
                    t.set_rail_enabled(rail::rail_visible(main_width), cx);
                    if bottom_stack_ready && expected_has_composer {
                        t.set_bottom_clearance(stack_h, cx);
                    }
                });

                let sidebar = self.render_sidebar(cx);

                let sidebar_handle = (self.sidebar_now() > 0.5).then(|| {
                    self.resize_handle(
                        "sidebar-resize",
                        PaneResizeKind::Sidebar,
                        || SidebarResize,
                        |shell, cx| shell.reset_panel_widths(PaneResizeKind::Sidebar, cx),
                        cx,
                    )
                });
                let main = self.render_main(window, main_content_width, transcript_width, cx);

                let right_open = on_chat && self.right_pane_shown(cx);

                let right_handle = (right_open
                    && !panel_handoff
                    && !self.right_pane_expanded
                    && !self.tween_active(self.right_tween))
                .then(|| {
                    self.resize_handle(
                        "right-pane-resize",
                        PaneResizeKind::Right,
                        || RightPaneResize,
                        |shell, cx| shell.reset_panel_widths(PaneResizeKind::Right, cx),
                        cx,
                    )
                    .left(px(-PANE_RESIZE_HITBOX_HALF_WIDTH))
                })
                .or_else(|| {
                    on_pull_requests
                        .then(|| self.pull_request_pane_handle(cx))
                        .flatten()
                });
                let right: AnyElement = if on_chat {
                    self.render_right_pane(window, cx)
                } else if on_pull_requests {
                    self.render_pull_request_pane(window, cx)
                } else {
                    Empty.into_any_element()
                };
                let files_panel = self.render_files_panel(window, cx);
                let overlays = self.render_overlays(window.viewport_size(), window, cx);

                let voice_stage = self.render_voice_stage(window, cx);
                let under_stage = self.voice_stage_underlay_opacity(cx);

                let border_color = Theme::of(cx).border;

                let main = if main_takeover {
                    div()
                        .h_full()
                        .w(px(main_content_width))
                        .flex_none()
                        .flex()
                        .child(main)
                        .into_any_element()
                } else {
                    main
                };
                let card: AnyElement = div()
                    .id("conversation-column")
                    .debug_selector(|| "conversation-column".into())
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .opacity(under_stage)
                    .child(main)
                    .into_any_element();

                let sidebar_seam = div().w(px(0.0)).h_full().flex_none().relative().children(
                    sidebar_handle.map(|handle| handle.left(px(-PANE_RESIZE_HITBOX_HALF_WIDTH))),
                );

                let right_seam: AnyElement = if let Some(handle) = right_handle {
                    div()
                        .w(px(0.0))
                        .h_full()
                        .flex_none()
                        .absolute()
                        .left_0()
                        .top_0()
                        .child(handle)
                        .into_any_element()
                } else {
                    Empty.into_any_element()
                };
                let title_bar = self.render_title_bar(cx);

                let sidebar_now = self.sidebar_now();
                let sidebar_tone = Self::sidebar_tone(sidebar_now, border_color, window);

                let page = div()
                    .size_full()
                    .relative()
                    .child(
                        div()
                            .size_full()
                            .flex()
                            .flex_row()
                            .child(sidebar)
                            .child(sidebar_seam)
                            .child(card)
                            .child(
                                div()
                                    .h_full()
                                    .flex_none()
                                    .relative()
                                    .opacity(under_stage)
                                    .child(
                                        div()
                                            .h_full()
                                            .flex()
                                            .flex_row()
                                            .child(right)
                                            .child(files_panel),
                                    )
                                    .child(right_seam),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .opacity(under_stage)
                            .child(title_bar),
                    )
                    .children(voice_stage)
                    .child(self.render_titlebar_cluster(cx))
                    .children(self.render_sidebar_options_titlebar(cx))
                    .children(overlays);
                root.children(sidebar_tone)
                    .child(motion::fade_in("phase-app", page))
            }
            GatePhase::Loading => root,
            GatePhase::Failed(error) => {
                let card = self.render_gate_card(error, window, cx);
                root.child(card)
            }
        };

        let root = root.children(crate::toast::render_toaster(window, cx));

        let splash_animating =
            self.splash == SplashPhase::Visible && loaders::boot_mark_playing(cx);
        if self.motion_active.get()
            | motion::hover_fades_active()
            | motion::state_morphs_active()
            | splash_animating
        {
            window.request_animation_frame();
        }

        if self.splash == SplashPhase::Visible
            && matches!(render_gate, GatePhase::Ready)
            && standalone_ready_page(
                self.onboarding.is_some() || self.onboarding_pending.is_some(),
                &self.route,
            )
        {
            self.tick_splash(window, cx, true);
        }
        let root = match self.splash {
            SplashPhase::Visible => {
                let theme = Theme::of(cx).clone();
                root.child(loaders::splash_overlay(&theme, false, cx))
            }
            SplashPhase::FadingOut => {
                let theme = Theme::of(cx).clone();
                root.child(loaders::splash_overlay(&theme, true, cx))
            }
            SplashPhase::Gone => root,
        };

        let root = if matches!(gate, GatePhase::Ready) || cfg!(target_os = "macos") {
            root
        } else {
            root.child(
                self.titlebar_drag_region(
                    "gate-titlebar-drag",
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(Theme::TITLEBAR_HEIGHT)),
                    cx,
                ),
            )
        };
        let root = root
            .children(self.render_windows_caption_controls(window, cx))
            .children(self.render_linux_caption_controls(window, cx))
            .children(Self::render_linux_resize_borders(window));
        self.render_time = None;

        crate::smooth_scroll::smooth_scroll(root)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn chat_with_path(
        cwd: Option<&str>,
        source: Option<(&str, &str)>,
    ) -> space_proto::Chat {
        space_proto::Chat {
            id: "chat".into(),
            device_id: "remote-device".into(),
            title: None,
            archived: false,
            cwd: cwd.map(str::to_owned),
            branch: None,
            checkout_id: None,
            source_context: source.map(|(source_cwd, repo_root)| {
                space_proto::ConversationSourceContext {
                    checkout_id: "checkout".into(),
                    repo_root: repo_root.into(),
                    cwd: source_cwd.into(),
                    branch: "main".into(),
                    head_sha: None,
                    observed_at: chrono::Utc::now(),
                }
            }),
            config: None,
            last_message_preview: None,
            last_message_at: None,
            created_at: chrono::Utc::now(),
            harness_session_id: None,
            harness_session_cwd: None,
            harness_session_harness: None,
            space_id: None,
            last_seen_at: None,
            room_gen: None,
            parent_chat_id: None,
        }
    }

    #[test]
    fn copy_path_copies_the_chat_cwd_not_the_canonical_repo_root() {
        let chat = chat_with_path(
            Some("/remote/repo/packages/app"),
            Some(("/remote/repo/packages/app", "/remote/repo")),
        );
        assert_eq!(chat_copy_path(&chat), Some("/remote/repo/packages/app"));

        let windows = chat_with_path(
            Some(r"C:\Users\me\repo"),
            Some((r"C:\Users\me\repo", r"\\?\C:\Users\me\repo")),
        );
        assert_eq!(chat_copy_path(&windows), Some(r"C:\Users\me\repo"));
    }

    #[test]
    fn copy_path_accepts_host_absolute_paths_from_any_os() {
        for cwd in [
            "/home/me/repo",
            r"C:\Users\me\repo",
            "D:/work/repo",
            r"\\server\share\repo",
        ] {
            let chat = chat_with_path(Some(cwd), None);
            assert_eq!(chat_copy_path(&chat), Some(cwd));
        }
    }

    #[test]
    fn copy_path_is_unavailable_without_an_absolute_path() {
        for cwd in [
            None,
            Some(""),
            Some("  "),
            Some("~"),
            Some("~/repo"),
            Some("."),
            Some("C:"),
        ] {
            let chat = chat_with_path(cwd, None);
            assert_eq!(chat_copy_path(&chat), None);
        }
    }

    #[test]
    fn connection_pill_is_global_only() {
        use space_proto::{ChatConnectivity, ChatSyncState as S, Connectivity, ConnectivityState};

        let chat = |chat_id: &str, sync_state| ChatConnectivity {
            chat_id: chat_id.into(),
            sync_state,
            connected: false,
            delivery_live: false,
            pending_pushes: 3,
        };

        let mut conn = Connectivity {
            state: ConnectivityState::Connected,
            chats: [S::Waiting, S::Connecting, S::Offline, S::Unknown, S::Local]
                .into_iter()
                .enumerate()
                .map(|(i, state)| chat(&format!("chat-{i}"), state))
                .collect(),
            ..Connectivity::default()
        };
        assert_eq!(connection_pill_caption(&conn), None);
        conn.state = ConnectivityState::Disabled;
        assert_eq!(connection_pill_caption(&conn), None);
        conn.state = ConnectivityState::Reconnecting;
        assert_eq!(
            connection_pill_caption(&conn),
            Some(("Reconnecting…", false))
        );
        conn.state = ConnectivityState::Offline;
        assert_eq!(
            connection_pill_caption(&conn),
            Some(("Offline — sends are saved", true))
        );

        conn.chats.push(chat("background", S::StorageError));
        for state in [ConnectivityState::Offline, ConnectivityState::Connected] {
            conn.state = state;
            assert_eq!(
                connection_pill_caption(&conn),
                Some(("Changes could not be saved", true))
            );
        }
    }

    #[test]
    fn narrowest_sidebar_keeps_its_options_button_beside_the_titlebar_controls() {
        for is_macos in [true, false] {
            let cluster_end = cluster_buttons_start(is_macos, false, 0)
                + CLUSTER_BUTTONS_WIDTH
                + TITLEBAR_ACTION_SLOT_WIDTH;
            let options_right = cluster_end + TITLEBAR_GROUP_GAP + 24.0;
            assert!(
                options_right + Theme::SPACE_SM <= SIDEBAR_MIN,
                "options button ends at {options_right} in a {SIDEBAR_MIN} sidebar"
            );
        }
    }

    #[test]
    fn sidebar_drag_nudges_each_edge_once_until_rearmed() {
        let min = sidebar_drag_sample(SIDEBAR_MIN, None, false);
        assert_eq!(min.width, SIDEBAR_MIN);
        assert_eq!(min.edge, Some(motion::ResizeEdge::Min));
        assert!(min.starts_bounce);

        let held_min = sidebar_drag_sample(SIDEBAR_MIN - 80.0, min.edge, false);
        assert_eq!(held_min.width, SIDEBAR_MIN);
        assert_eq!(held_min.edge, min.edge);
        assert!(!held_min.starts_bounce);

        let inside = sidebar_drag_sample(SIDEBAR_MIN + 1.0, held_min.edge, false);
        assert_eq!(inside.edge, None);
        assert!(!inside.starts_bounce);

        let rearmed_min = sidebar_drag_sample(SIDEBAR_MIN - 1.0, inside.edge, false);
        assert!(rearmed_min.starts_bounce);

        let max = sidebar_drag_sample(SIDEBAR_MAX, rearmed_min.edge, false);
        assert_eq!(max.width, SIDEBAR_MAX);
        assert_eq!(max.edge, Some(motion::ResizeEdge::Max));
        assert!(max.starts_bounce);

        let held_max = sidebar_drag_sample(SIDEBAR_MAX + 80.0, max.edge, false);
        assert_eq!(held_max.width, SIDEBAR_MAX);
        assert!(!held_max.starts_bounce);
    }

    #[test]
    fn sidebar_drag_stays_exact_in_range_and_reduced_motion_never_nudges() {
        let middle = sidebar_drag_sample(312.0, None, false);
        assert_eq!(middle.width, 312.0);
        assert_eq!(middle.edge, None);
        assert!(!middle.starts_bounce);

        for pointer_x in [
            SIDEBAR_MIN - 100.0,
            SIDEBAR_MIN,
            SIDEBAR_MAX,
            SIDEBAR_MAX + 100.0,
        ] {
            let sample = sidebar_drag_sample(pointer_x, None, true);
            assert!((SIDEBAR_MIN..=SIDEBAR_MAX).contains(&sample.width));
            assert!(!sample.starts_bounce);
        }
    }

    #[test]
    fn right_pane_uses_the_shared_clamp_and_edge_latch() {
        let min =
            motion::resize_drag_sample(RIGHT_PANE_MIN - 40.0, RIGHT_PANE_MIN, 820.0, None, false);
        assert_eq!(min.width, RIGHT_PANE_MIN);
        assert_eq!(min.edge, Some(motion::ResizeEdge::Min));
        assert!(min.starts_bounce);

        let held = motion::resize_drag_sample(
            RIGHT_PANE_MIN - 80.0,
            RIGHT_PANE_MIN,
            820.0,
            min.edge,
            false,
        );
        assert!(!held.starts_bounce);

        let max = motion::resize_drag_sample(900.0, RIGHT_PANE_MIN, 820.0, None, false);
        assert_eq!(max.width, 820.0);
        assert_eq!(max.edge, Some(motion::ResizeEdge::Max));
        assert!(max.starts_bounce);
    }

    #[test]
    fn sidebar_bounce_has_rounded_out_and_return_phases() {
        assert_eq!(
            motion::resize_bounce_offset(motion::ResizeEdge::Max, 0.0),
            0.0
        );
        assert_eq!(
            motion::resize_bounce_offset(
                motion::ResizeEdge::Max,
                motion::RESIZE_EDGE_BOUNCE_OUT_FRACTION
            ),
            motion::RESIZE_EDGE_NUDGE
        );
        assert_eq!(
            motion::resize_bounce_offset(motion::ResizeEdge::Max, 1.0),
            0.0
        );

        let gentle_start = motion::resize_bounce_offset(motion::ResizeEdge::Max, 0.01);
        let outbound = motion::resize_bounce_offset(motion::ResizeEdge::Max, 0.2);
        let returning = motion::resize_bounce_offset(motion::ResizeEdge::Max, 0.7);
        assert!(gentle_start > 0.0 && gentle_start < 0.1);
        assert!(outbound > gentle_start && outbound < motion::RESIZE_EDGE_NUDGE);
        assert!(returning > 0.0 && returning < motion::RESIZE_EDGE_NUDGE);
        assert_eq!(
            motion::resize_bounce_offset(motion::ResizeEdge::Min, 0.2),
            -outbound
        );
    }

    #[test]
    fn every_default_shortcut_binds_on_this_platform() {
        for id in crate::settings::ShortcutId::ALL {
            let combo = platform_combo(id.default_combo());
            assert!(
                Keystroke::parse(&combo).is_ok(),
                "{} default {combo:?} does not parse",
                id.label()
            );
        }
    }

    #[test]
    fn island_stays_centered_on_controls_while_expanding() {
        let center = (Theme::TITLEBAR_HEIGHT + Theme::TITLEBAR_TOP_PAD) * 0.5;
        for step in 0..=20 {
            let (top, height) = titlebar_island_vertical_geometry(step as f32 / 20.0);
            assert_eq!(top + height * 0.5, center);
            assert!((28.0..=32.0).contains(&height));
        }
        let (top, height) = titlebar_island_vertical_geometry(1.0);
        assert_eq!(center, 21.0);
        assert_eq!(center - 12.0 - top, 4.0);
        assert_eq!(top + height - (center + 12.0), 4.0);
    }

    #[test]
    fn new_thread_handoff_is_continuous_and_staged() {
        assert!(bottom_stack_measurement_matches(false, false));
        assert!(bottom_stack_measurement_matches(true, true));
        assert!(!bottom_stack_measurement_matches(false, true));
        assert!(!bottom_stack_measurement_matches(true, false));
        assert_eq!(new_thread_background_height(400.0), 288.0);
        assert!((new_thread_background_height(600.0) - 432.0).abs() < 0.001);
        assert_eq!(new_thread_background_height(1_000.0), 720.0);
        assert_eq!(new_thread_background_height(1_200.0), 760.0);
        assert!(new_thread_background_height(848.0) > 848.0 / 2.0);
    }

    #[test]
    fn wallpaper_rendering_in_chats_opt_in_matrix() {
        assert!(should_render_wallpaper_background(
            false, false, false, true, false
        ));
        assert!(should_render_wallpaper_background(
            false, false, true, true, false
        ));
        assert!(should_render_wallpaper_background(
            false, false, false, false, false
        ));
        assert!(should_render_wallpaper_background(
            false, false, true, false, false
        ));

        assert!(should_render_wallpaper_background(
            true, true, false, true, false
        ));
        assert!(should_render_wallpaper_background(
            true, true, true, true, false
        ));
        assert!(should_render_wallpaper_background(
            true, true, false, false, false
        ));

        assert!(!should_render_wallpaper_background(
            true, false, false, true, false
        ));
        assert!(!should_render_wallpaper_background(
            true, false, false, true, true
        ));
        assert!(!should_render_wallpaper_background(
            true, false, false, false, false
        ));

        assert!(should_render_wallpaper_background(
            true, false, true, true, false
        ));
        assert!(should_render_wallpaper_background(
            true, false, true, false, true
        ));
        assert!(!should_render_wallpaper_background(
            true, false, true, false, false
        ));
    }

    #[test]
    fn wallpaper_handoff_preserves_new_thread_and_interpolates_continuously() {
        for frosted in [false, true] {
            let initial = settings::new_thread_background_opacity(frosted);
            for enabled in [false, true] {
                for custom in [None, Some(0.0), Some(0.5), Some(1.0)] {
                    let destination = if enabled {
                        settings::effective_chat_wallpaper_opacity(custom)
                    } else {
                        0.0
                    };
                    let steps = [0.0, 0.25, 0.5, 0.75, 0.99999, 1.0];
                    let forward: Vec<_> = steps
                        .iter()
                        .map(|d| wallpaper_handoff_opacity(frosted, enabled, custom, *d))
                        .collect();
                    assert_eq!(
                        forward[0], initial,
                        "chat preference must never alter New Thread"
                    );
                    assert!((forward[5] - destination).abs() < 0.00001);
                    assert!(
                        (forward[4] - forward[5]).abs() < 0.00002,
                        "no last-frame disappearance"
                    );
                    for (d, opacity) in steps.iter().zip(forward) {
                        assert!(
                            (opacity - (initial * (1.0 - d) + destination * d)).abs() < 0.00001
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn wallpaper_shell_opacity_composes_reveal_replacement_and_removal() {
        use crate::new_thread_background_effects::Readiness;
        use std::{sync::Arc, time::Instant};
        let image = || {
            Arc::new(gpui::RenderImage::new([image::Frame::new(
                image::RgbaImage::new(1, 1),
            )]))
        };
        let first = image();
        let second = image();
        let adjustment = settings::NewThreadBackgroundAdjustment::default();
        let mut readiness = Readiness::default();
        let mut reveal = WallpaperReveal::default();
        let now = Instant::now();
        let initial = readiness.frame(Some(first.clone()), None, adjustment, true, false, now);
        assert_eq!(reveal.frame(&initial, true, false, now), (0.0, true));
        let halfway = now + motion::FADE_IN.total().mul_f32(motion::speed_scale() * 0.5);
        let frame = readiness.frame(Some(first.clone()), None, adjustment, true, false, halfway);
        let (alpha, active) = reveal.frame(&frame, true, false, halfway);
        assert!(active && alpha > 0.0 && alpha < 1.0);
        assert_eq!(
            reveal.frame(&frame, true, false, halfway).0,
            alpha,
            "rerender cannot restart reveal"
        );
        let settled = now + Duration::from_secs(10);
        let frame = readiness.frame(Some(first.clone()), None, adjustment, true, false, settled);
        assert_eq!(reveal.frame(&frame, true, false, settled), (1.0, false));
        let frame = readiness.frame(Some(second.clone()), None, adjustment, true, false, settled);
        assert!(frame.previous.is_some() && frame.current.is_some());
        assert_eq!(
            reveal.frame(&frame, true, false, settled),
            (1.0, false),
            "replacement uses only Readiness crossfade"
        );
        let midpoint = settled
            + motion::WALLPAPER_CROSSFADE
                .total()
                .mul_f32(motion::speed_scale() * 0.5);
        let crossfade = readiness.frame(
            Some(second.clone()),
            None,
            adjustment,
            true,
            false,
            midpoint,
        );
        let (alpha, _) = reveal.frame(&crossfade, true, false, midpoint);
        assert!(crossfade.mix > 0.0 && crossfade.mix < 1.0);
        assert_eq!((1.0 - crossfade.mix) * alpha + crossfade.mix * alpha, 1.0);
        let later = settled + Duration::from_secs(10);
        readiness.frame(Some(second), None, adjustment, true, false, later);
        let removal = readiness.frame(None, None, adjustment, false, false, later);
        assert!(removal.previous.is_some() && removal.current.is_none());
        let (alpha, _) = reveal.frame(&removal, true, false, later);
        assert_eq!(
            (1.0 - removal.mix) * alpha,
            1.0,
            "departing artwork remains visible at removal start"
        );
        let during = later
            + motion::WALLPAPER_CROSSFADE
                .total()
                .mul_f32(motion::speed_scale() * 0.5);
        let removal = readiness.frame(None, None, adjustment, false, false, during);
        let (alpha, _) = reveal.frame(&removal, true, false, during);
        assert!((1.0 - removal.mix) * alpha > 0.0 && (1.0 - removal.mix) * alpha < 1.0);
        let done = readiness.frame(
            None,
            None,
            adjustment,
            false,
            false,
            later + Duration::from_secs(10),
        );
        assert_eq!(
            reveal.frame(&done, true, false, later + Duration::from_secs(10)),
            (0.0, false)
        );
        let frame = readiness.frame(Some(first), None, adjustment, true, true, later);
        assert_eq!(reveal.frame(&frame, true, true, later), (1.0, false));
        let frame = readiness.frame(None, None, adjustment, false, true, later);
        assert_eq!(reveal.frame(&frame, true, true, later), (0.0, false));
    }

    #[gpui::test]
    fn wallpaper_canvas_clips_tall_ambient_art_at_the_terminal(cx: &mut gpui::TestAppContext) {
        use std::{cell::Cell, rc::Rc};
        let window = cx.add_window(|_, _| gpui::Empty);
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        for height in [0.0, 200.0, 440.0, 200.0, 0.0] {
            let measured = Rc::new(Cell::new(None));
            let paint_mask = measured.clone();
            let geometry = Rc::new(Cell::new(crate::terminal::dock::Geometry::new(
                height, height, 440.0,
            )));
            visual.draw(
                gpui::Point::default(),
                gpui::size(px(800.0), px(600.0)),
                |_, _| {
                    wallpaper_canvas(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .w(px(800.0))
                            .h(px(new_thread_background_height(1200.0)))
                            .child(
                                gpui::canvas(
                                    |_, _, _| {},
                                    move |_, _, window, _| {
                                        paint_mask.set(Some(window.content_mask().bounds))
                                    },
                                )
                                .absolute()
                                .inset_0(),
                            ),
                        geometry,
                    )
                    .into_element()
                },
            );
            let mask = measured.get().unwrap();
            assert_eq!(mask.size.height, px(600.0 - height));
            assert_eq!(mask.bottom(), px(600.0 - height));
        }
    }

    #[test]
    fn right_pane_ceiling_preserves_the_chat_floor() {
        assert_eq!(right_pane_max_width(1200.0, 256.0, CHAT_PANEL_MIN), 644.0);
        assert_eq!(1200.0 - 256.0 - 644.0, CHAT_PANEL_MIN);

        assert_eq!(right_pane_max_width(800.0, 256.0, CHAT_PANEL_MIN), 244.0);
        assert_eq!(800.0 - 256.0 - 244.0, CHAT_PANEL_MIN);
    }

    #[test]
    fn right_pane_takeover_consumes_the_chat_column() {
        assert_eq!(right_pane_takeover_width(1200.0, 256.0), 944.0);
        assert_eq!(1200.0 - 256.0 - 944.0, 0.0);
    }

    #[test]
    fn escape_interrupts_only_the_active_live_chat() {
        assert_eq!(
            resolve_shell_escape(
                "escape",
                false,
                true,
                Route::Chat,
                Some("chat-a"),
                Indicator::Working,
                false,
            ),
            ShellEscapeOutcome::InterruptChat("chat-a".to_owned())
        );
        assert_eq!(
            resolve_shell_escape(
                "escape",
                false,
                true,
                Route::Chat,
                Some("chat-b"),
                Indicator::AwaitingInput,
                false,
            ),
            ShellEscapeOutcome::InterruptChat("chat-b".to_owned())
        );
    }

    fn clock_epoch() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-07-19T12:00:00Z")
            .unwrap()
            .to_utc()
    }

    fn clock_session(
        chat_id: &str,
        status: space_proto::SessionStatus,
        updated_at: DateTime<Utc>,
    ) -> space_proto::Session {
        space_proto::Session {
            last_completed_turn: None,
            chat_id: chat_id.into(),
            device_id: "remote".into(),
            status,
            started_at: Some(updated_at),
            updated_at,
            last_turn_outcome: None,
            terminal_activity: None,
            running_subagents: 0,
            background_tasks: Vec::new(),
        }
    }

    struct ClockProbe {
        clock: ClockRedraw,
    }

    fn clock_probe(
        cx: &mut gpui::TestAppContext,
    ) -> (
        gpui::Entity<ClockProbe>,
        std::rc::Rc<std::cell::Cell<usize>>,
        gpui::Subscription,
    ) {
        use gpui::AppContext as _;
        let probe = cx.new(|_| ClockProbe {
            clock: ClockRedraw::default(),
        });
        let redraws = std::rc::Rc::new(std::cell::Cell::new(0));
        let counter = redraws.clone();
        let subscription =
            cx.update(|cx| cx.observe(&probe, move |_, _| counter.set(counter.get() + 1)));
        (probe, redraws, subscription)
    }

    fn arm_probe(
        cx: &mut gpui::TestAppContext,
        probe: &gpui::Entity<ClockProbe>,
        wake: DateTime<Utc>,
        now: DateTime<Utc>,
    ) {
        probe.update(cx, |probe, cx| {
            probe
                .clock
                .arm(wake, now, |probe: &mut ClockProbe| &mut probe.clock, cx)
        });
    }

    fn assert_redraw_at(
        cx: &mut gpui::TestAppContext,
        state: &AppState,
        now: DateTime<Utc>,
        expected: DateTime<Utc>,
    ) {
        let wake = shell_clock_wake(state, now);
        assert_eq!(wake, expected);
        let (probe, redraws, _subscription) = clock_probe(cx);
        arm_probe(cx, &probe, wake, now);
        let delay = (expected - now).to_std().unwrap();
        cx.executor()
            .advance_clock(delay - Duration::from_millis(1));
        assert_eq!(redraws.get(), 0, "no redraw before the deadline");
        cx.executor().advance_clock(Duration::from_millis(1));
        assert_eq!(redraws.get(), 1, "one redraw at the deadline");
    }

    #[gpui::test]
    fn idle_shell_sleeps_until_the_minute(cx: &mut gpui::TestAppContext) {
        let now = clock_epoch() + chrono::TimeDelta::seconds(20);
        let mut state = AppState::new();

        state.sessions = vec![
            clock_session("failed", space_proto::SessionStatus::Errored, now),
            clock_session("idle", space_proto::SessionStatus::Idle, now),
        ];
        state.selected_chat = Some("failed".into());
        state.connectivity.state = space_proto::ConnectivityState::Reconnecting;
        assert_redraw_at(
            cx,
            &state,
            now,
            clock_epoch() + chrono::TimeDelta::minutes(1),
        );
    }

    #[gpui::test]
    fn selected_working_chat_redraws_every_second(cx: &mut gpui::TestAppContext) {
        let now = clock_epoch();
        let mut state = AppState::new();
        state.sessions = vec![clock_session(
            "chat",
            space_proto::SessionStatus::Working,
            now,
        )];
        state.selected_chat = Some("chat".into());
        assert_redraw_at(cx, &state, now, now + chrono::TimeDelta::seconds(1));

        state.sessions[0].status = space_proto::SessionStatus::AwaitingInput;
        assert_redraw_at(cx, &state, now, now + chrono::TimeDelta::minutes(1));
    }

    #[gpui::test]
    fn clock_redraw_keeps_the_earliest_deadline(cx: &mut gpui::TestAppContext) {
        let now = clock_epoch();
        let (probe, redraws, _subscription) = clock_probe(cx);
        arm_probe(cx, &probe, now + chrono::TimeDelta::seconds(10), now);

        arm_probe(cx, &probe, now + chrono::TimeDelta::seconds(5), now);
        arm_probe(cx, &probe, now + chrono::TimeDelta::seconds(30), now);
        cx.executor().advance_clock(Duration::from_secs(5));
        assert_eq!(redraws.get(), 1);

        cx.executor().advance_clock(Duration::from_secs(60));
        assert_eq!(redraws.get(), 1);
        assert!(probe.read_with(cx, |probe, _| probe.clock.task.is_none()));
    }

    #[test]
    fn escape_ignores_non_live_or_ineligible_views() {
        assert_eq!(
            resolve_shell_escape(
                "escape",
                true,
                true,
                Route::Chat,
                Some("chat-a"),
                Indicator::Working,
                false,
            ),
            ShellEscapeOutcome::Blocked
        );
        for (route, selected, indicator, interrupting) in [
            (Route::Chat, Some("chat-a"), Indicator::None, false),
            (Route::Chat, None, Indicator::Working, false),
            (Route::Chat, Some("chat-a"), Indicator::Working, true),
            (
                Route::Settings(SettingsSection::Harnesses),
                Some("chat-a"),
                Indicator::Working,
                false,
            ),
        ] {
            assert_eq!(
                resolve_shell_escape(
                    "escape",
                    false,
                    true,
                    route,
                    selected,
                    indicator,
                    interrupting,
                ),
                ShellEscapeOutcome::Ignored
            );
        }
        assert_eq!(
            resolve_shell_escape(
                "enter",
                true,
                true,
                Route::Chat,
                Some("chat-a"),
                Indicator::Working,
                false,
            ),
            ShellEscapeOutcome::OtherKey
        );
    }

    #[test]
    fn escape_interrupt_is_opt_in() {
        assert_eq!(
            resolve_shell_escape(
                "escape",
                false,
                false,
                Route::Chat,
                Some("chat-a"),
                Indicator::Working,
                false,
            ),
            ShellEscapeOutcome::Ignored
        );
    }

    #[test]
    fn right_pane_takeover_control_reverses_direction() {
        assert_eq!(tabs::right_pane_expand_icon(false), icons::EXPAND_ARROWS);
        assert_eq!(tabs::right_pane_expand_icon(true), icons::COLLAPSE_ARROWS);
    }

    #[test]
    fn pane_resize_hitboxes_yield_the_titlebar_chrome() {
        assert_eq!(PANE_RESIZE_HITBOX_TOP, Theme::TITLEBAR_HEIGHT);
        assert_eq!(PANE_RESIZE_HITBOX_HALF_WIDTH * 2.0, 20.0);
        assert_eq!(TERMINAL_RESIZE_HITBOX_HEIGHT, 10.0);
    }

    #[test]
    fn new_session_action_lives_in_the_titlebar_only_when_useful() {
        assert_eq!(titlebar_new_session_alpha(&Route::Chat, true), 1.0);
        assert_eq!(titlebar_new_session_alpha(&Route::Chat, false), 0.0);
        assert_eq!(titlebar_new_session_alpha(&Route::PullRequests, false), 1.0);
        assert_eq!(titlebar_new_session_alpha(&Route::PullRequests, true), 1.0);
        assert_eq!(
            titlebar_new_session_alpha(&Route::Settings(SettingsSection::Harnesses), true),
            0.0
        );
        assert_eq!(
            titlebar_new_session_alpha(&Route::Settings(SettingsSection::Harnesses), false),
            0.0
        );
    }

    #[test]
    fn composer_width_shares_the_maximum_only_in_established_threads() {
        for (setting, outer) in [(560.0, 592.0), (736.0, 768.0), (1200.0, 1232.0)] {
            assert_eq!(composer_target_width(1600.0, setting, true), outer);
            assert_eq!(composer_target_width(1600.0, setting, false), 768.0);

            assert_eq!(composer_target_width(500.0, setting, true), 500.0);
            assert_eq!(composer_target_width(500.0, setting, false), 500.0);
            assert_eq!(composer_target_width(0.0, setting, true), 0.0);
        }
    }

    #[test]
    fn default_composer_width_preserves_main_resizing_and_many_attachment_rows() {
        for panel_width in (0..=1600).step_by(8) {
            let panel_width = panel_width as f32;
            assert_eq!(
                composer_target_width(panel_width, settings::TRANSCRIPT_WIDTH_DEFAULT, true),
                panel_width.min(crate::composer::COMPOSER_MAX_WIDTH),
                "default width must preserve main's responsive layout at {panel_width}px"
            );
        }

        for setting in [560.0, 736.0, 1200.0] {
            let width = composer_target_width(300.0, setting, true);
            let inner = width - 2.0 * Theme::SPACE_LG - 2.0;
            for (count, expected_height) in [(3, 68.0), (60, 1284.0), (120, 2564.0)] {
                assert_eq!(
                    crate::composer::attachment_strip_height(count, inner),
                    expected_height
                );
            }
        }
    }

    #[test]
    fn right_panel_content_keeps_the_larger_width_only_during_transition() {
        assert_eq!(right_panel_content_width(520.0, None, None), 520.0);
        assert_eq!(
            right_panel_content_width(0.0, Some((520.0, 0.0)), None),
            520.0
        );
        assert_eq!(
            right_panel_content_width(760.0, Some((520.0, 760.0)), None),
            760.0
        );
        assert_eq!(
            right_panel_content_width(1064.0, Some((520.0, 1064.0)), Some(760.0)),
            760.0
        );

        let conversation = conversation_width(1320.0, 256.0, 520.0);
        let takeover = conversation_width(1320.0, 256.0, 1064.0);
        assert_eq!(conversation, 544.0);
        assert_eq!(takeover, 0.0);
        assert_eq!(
            stable_panel_content_width(takeover, Some((conversation, takeover))),
            conversation
        );
        assert_eq!(
            stable_panel_content_width(conversation, Some((takeover, conversation))),
            conversation
        );
    }

    #[test]
    fn titlebar_cluster_matches_space_window_controls() {
        assert_eq!(titlebar_cluster_start(false), 88.0);
        assert_eq!(titlebar_cluster_start(true), 12.0);
        assert_eq!(TITLEBAR_CONTROL_GAP, 2.0);
        assert_eq!(TITLEBAR_GROUP_GAP, Theme::SPACE_SM);
        assert_eq!(TITLEBAR_IDENTITY_GAP, Theme::SPACE_MD);
        assert_eq!(CLUSTER_BUTTONS_WIDTH, 82.0);
        assert_eq!(TITLEBAR_ACTION_SLOT_WIDTH, 32.0);
        assert_eq!(TITLEBAR_ACTION_EDGE_INSET, 6.0);
    }

    #[test]
    fn titlebar_spacer_selects_per_platform_and_fullscreen() {
        assert_eq!(titlebar_spacer_width(true, false, 10.0), 78.0);
        assert_eq!(titlebar_spacer_width(true, false, 12.0), 76.0);
        assert_eq!(titlebar_spacer_width(true, false, 26.0), 62.0);

        assert_eq!(titlebar_spacer_width(true, true, 10.0), 2.0);
        assert_eq!(titlebar_spacer_width(true, true, 26.0), 0.0);

        assert_eq!(titlebar_spacer_width(false, false, 10.0), 0.0);
        assert_eq!(titlebar_spacer_width(false, true, 10.0), 0.0);
        assert_eq!(
            TITLEBAR_CLUSTER_PAD + titlebar_spacer_width(true, false, TITLEBAR_CLUSTER_PAD),
            titlebar_cluster_start(false),
            "the rendered row padding and spacer must land on the declared cluster start"
        );
    }

    #[test]
    fn windows_caption_controls_reserve_titlebar_space() {
        assert_eq!(titlebar_right_padding(true, 0, 16.0), 124.0);
        assert_eq!(titlebar_right_padding(false, 0, 16.0), 16.0);
    }

    #[test]
    fn linux_caption_controls_reserve_titlebar_space() {
        assert_eq!(caption_buttons_width(0), 0.0);
        assert_eq!(caption_buttons_width(1), 24.0);
        assert_eq!(caption_buttons_width(3), 76.0);

        assert_eq!(titlebar_right_padding(false, 3, 16.0), 16.0 + 10.0 + 76.0);

        assert_eq!(titlebar_right_padding(false, 1, 16.0), 16.0 + 10.0 + 24.0);

        assert_eq!(cluster_buttons_start(false, false, 0), 10.0);
        assert_eq!(cluster_buttons_start(false, false, 1), 10.0 + 24.0 + 2.0);
        assert_eq!(cluster_buttons_start(false, false, 3), 10.0 + 76.0 + 2.0);

        assert_eq!(cluster_buttons_start(true, false, 3), 88.0);
    }

    #[test]
    fn cluster_clearance_clears_the_overlay_buttons() {
        assert_eq!(cluster_clearance(false, false, 0, 16.0), 84.0);
        assert_eq!(cluster_clearance(false, false, 0, 10.0), 90.0);

        assert_eq!(cluster_clearance(false, false, 1, 16.0), 84.0 + 26.0);

        assert_eq!(
            cluster_clearance(true, false, 0, 16.0),
            88.0 + CLUSTER_BUTTONS_WIDTH + 8.0 - 16.0
        );

        assert_eq!(
            cluster_clearance(true, true, 0, 16.0),
            12.0 + CLUSTER_BUTTONS_WIDTH + 8.0 - 16.0
        );
    }

    #[test]
    fn session_panels_default_closed_per_chat() {
        let panels = SessionPanels::default();
        assert_eq!(panels.get("a"), ChatPanels::default());

        assert!(!panels.get("a").terminal_open);
        assert!(!panels.get("a").changes_open);
        assert_eq!(panels.get("a").right_active, RightSurface::Picker);

        assert!(!panels.get("").terminal_open);
    }

    #[test]
    fn session_panels_flags_are_chat_scoped() {
        let mut panels = SessionPanels::default();

        assert!(panels.toggle_terminal("a"));
        assert!(panels.get("a").terminal_open);
        assert!(!panels.get("b").terminal_open);
        assert!(!panels.get("").terminal_open);

        assert!(panels.toggle_changes("b"));
        assert!(panels.get("b").changes_open);
        assert!(!panels.get("b").terminal_open);
        assert!(!panels.get("a").changes_open);

        assert!(panels.get("a").terminal_open);

        assert!(!panels.toggle_terminal("a"));
        assert!(!panels.get("a").terminal_open);
    }

    #[test]
    fn session_panels_both_flags_coexist_per_chat() {
        let mut panels = SessionPanels::default();
        panels.toggle_terminal("a");
        panels.toggle_changes("a");
        assert_eq!(
            panels.get("a"),
            ChatPanels {
                terminal_open: true,
                changes_open: true,
                ..Default::default()
            }
        );
        assert_eq!(panels.get("b"), ChatPanels::default());

        assert!(!panels.toggle_changes("a"));
        assert!(!panels.get("a").changes_open);
    }

    #[test]
    fn session_panels_update_tracks_right_surfaces() {
        let mut panels = SessionPanels::default();
        panels.update("a", |p| p.right_active = RightSurface::Diff(3));
        assert_eq!(panels.get("a").right_active, RightSurface::Diff(3));

        assert_eq!(panels.get("b").right_active, RightSurface::Picker);
        panels.update("a", |p| p.right_active = RightSurface::Terminal(7));
        assert_eq!(panels.get("a").right_active, RightSurface::Terminal(7));
        panels.update("a", |p| p.right_active = RightSurface::File(0));
        assert_eq!(panels.get("a").right_active, RightSurface::File(0));
    }

    #[test]
    fn session_panels_right_history_tracks_visits_without_duplicates() {
        let mut panels = SessionPanels::default();
        let [a, b, c, d] = [1, 2, 3, 4].map(RightSurface::Browser);
        for surface in [a, b, c, d, c, b, d, d] {
            panels.update("chat", |p| p.right_active = surface);
        }
        assert_eq!(panels.right_tab_history["chat"], vec![a, c, b, d]);
        panels.forget_right_surface("chat", d);
        let next = panels.right_surface_fallback("chat", [a, b, c].into_iter());
        assert_eq!(next, b);
        panels.update("chat", |p| p.right_active = next);
        panels.forget_right_surface("chat", b);
        assert_eq!(panels.right_surface_fallback("chat", [a, c].into_iter()), c);

        assert_eq!(panels.right_surface_fallback("chat", [c, a].into_iter()), c);
    }

    #[test]
    fn session_panels_right_history_is_scoped_and_skips_stale_surfaces() {
        let mut panels = SessionPanels::default();
        let a = RightSurface::File(1);
        let b = RightSurface::SideChat(2);
        let stale = RightSurface::Terminal(3);
        for surface in [a, b, stale] {
            panels.update("first", |p| p.right_active = surface);
        }
        for surface in [b, a] {
            panels.update("second", |p| p.right_active = surface);
        }
        assert_eq!(
            panels.right_surface_fallback("first", [a, b].into_iter()),
            b
        );
        assert_eq!(
            panels.right_surface_fallback("second", [a, b].into_iter()),
            a
        );
        assert_eq!(panels.right_surface_fallback("new", [a, b].into_iter()), a);
        assert_eq!(
            panels.right_surface_fallback("first", [].into_iter()),
            RightSurface::Picker
        );

        panels.update("first", |p| p.changes_open = true);
        panels.update("first", |p| p.right_active = RightSurface::Picker);
        assert_eq!(panels.right_tab_history["first"], vec![a, b, stale]);
        for surface in [a, b, stale] {
            panels.forget_right_surface("first", surface);
        }
        assert!(!panels.right_tab_history.contains_key("first"));
        assert_eq!(panels.right_tab_history["second"], vec![b, a]);
    }

    #[gpui::test]
    fn right_tabs_close_in_visit_order_across_surface_types(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        window
            .update(cx, |shell, window, cx| {
                shell.active_chat = "owner".into();
                let mut tabs = Vec::new();
                for _ in 0..4 {
                    shell.add_browser_surface(None, window, cx);
                    tabs.push(RightSurface::Browser(shell.browser_seq));
                }
                let [a, b, c, d] = <[_; 4]>::try_from(tabs).unwrap();
                for surface in [c, b, d] {
                    shell.set_right_active(surface, cx);
                }
                shell.reorder_right_tabs(2, 0, cx);
                shell.close_right_surface(d, window, cx);
                assert_eq!(shell.resolved_right_active(cx), b);
                shell.close_right_surface(a, window, cx);
                assert_eq!(shell.resolved_right_active(cx), b, "inactive close");
                shell.close_right_surface(b, window, cx);
                assert_eq!(shell.resolved_right_active(cx), c);

                shell.add_browser_surface(None, window, cx);
                let recent = RightSurface::Browser(shell.browser_seq);
                shell.add_file_surface("README.md".into(), window, cx);
                let file = RightSurface::File(shell.file_surface_seq);
                shell.close_right_surface(file, window, cx);
                assert_eq!(shell.resolved_right_active(cx), recent);

                shell.add_file_surface("README.md".into(), window, cx);
                let file = RightSurface::File(shell.file_surface_seq);
                let owner = shell.panel_key(cx);
                shell.active_chat = "other".into();
                shell.add_browser_surface(None, window, cx);
                let other = RightSurface::Browser(shell.browser_seq);
                shell.complete_file_close(file, &owner, cx);
                assert_eq!(shell.resolved_right_active(cx), other);
                shell.active_chat = "owner".into();
                assert_eq!(shell.resolved_right_active(cx), recent);
                shell.close_right_surface(recent, window, cx);
                shell.close_right_surface(c, window, cx);
                assert_eq!(shell.resolved_right_active(cx), RightSurface::Picker);
                assert!(!shell.panels.right_tab_history.contains_key(&owner));
                assert!(!shell.right_pane_open(cx));
            })
            .unwrap();
    }

    #[test]
    fn file_surface_is_single_instance_per_tab_list() {
        let mut tabs = vec![RightSurface::Terminal(1)];
        assert!(push_unique_right_surface(&mut tabs, RightSurface::File(0)));
        assert!(!push_unique_right_surface(&mut tabs, RightSurface::File(0)));
        assert_eq!(tabs, vec![RightSurface::Terminal(1), RightSurface::File(0)]);
    }

    #[test]
    fn file_editors_are_distinct_surface_tabs_with_stable_titles() {
        let mut tabs = vec![RightSurface::File(0)];
        assert!(push_unique_right_surface(&mut tabs, RightSurface::File(1)));
        assert!(push_unique_right_surface(&mut tabs, RightSurface::File(2)));
        assert!(!push_unique_right_surface(&mut tabs, RightSurface::File(1)));
        assert_eq!(workspace_file_title("src/árbol.rs"), "árbol.rs");
    }

    fn keys(list: &[(&str, f32)]) -> Vec<(String, f32)> {
        list.iter().map(|(k, h)| (k.to_string(), *h)).collect()
    }

    #[test]
    fn sidebar_chat_height_tracks_visible_metadata() {
        assert_eq!(chat_row_height(false, false), 45.0);
        assert_eq!(chat_row_height(true, false), 61.0);
        assert_eq!(chat_row_height(false, true), 63.0);
        assert_eq!(chat_row_height(true, true), 63.0);
    }

    #[test]
    fn sidebar_harness_geometry_reflects_row_hierarchy() {
        assert_eq!(SIDEBAR_ACTIVE_HARNESS_TITLE_GAP, Theme::SPACE_SM);
    }

    #[test]
    fn sidebar_height_change_is_not_a_reorder() {
        let open = keys(&[("first-group", 105.0), ("second-group", 240.0)]);
        let collapsed = keys(&[("first-group", 40.0), ("second-group", 240.0)]);
        assert!(!sidebar_key_order_changed(&open, &collapsed));

        let reordered = keys(&[("second-group", 240.0), ("first-group", 40.0)]);
        assert!(sidebar_key_order_changed(&collapsed, &reordered));
    }

    #[test]
    fn resort_offsets_empty_when_order_unchanged() {
        let order = keys(&[("a", 29.0), ("b", 29.0), ("c", 45.0)]);
        assert!(resort_offsets(&order, &order, 2.0).is_empty());
    }

    #[test]
    fn resort_offsets_activity_moves_row_to_top() {
        let old = keys(&[("a", 29.0), ("b", 29.0), ("c", 29.0)]);
        let new = keys(&[("c", 29.0), ("a", 29.0), ("b", 29.0)]);
        let offsets = resort_offsets(&old, &new, 2.0);
        assert_eq!(offsets.get("c"), Some(&62.0));
        assert_eq!(offsets.get("a"), Some(&-31.0));
        assert_eq!(offsets.get("b"), Some(&-31.0));
    }

    #[test]
    fn resort_offsets_respect_heights_and_gap() {
        let old = keys(&[("tall", 45.0), ("short", 29.0)]);
        let new = keys(&[("short", 29.0), ("tall", 45.0)]);
        let offsets = resort_offsets(&old, &new, 2.0);

        assert_eq!(offsets.get("short"), Some(&47.0));
        assert_eq!(offsets.get("tall"), Some(&-31.0));
    }

    #[test]
    fn resort_offsets_ignore_added_and_removed_keys() {
        let old = keys(&[("a", 29.0), ("gone", 29.0), ("b", 29.0)]);
        let new = keys(&[("new", 29.0), ("a", 29.0), ("b", 29.0)]);
        let offsets = resort_offsets(&old, &new, 2.0);

        assert!(!offsets.contains_key("new"));
        assert!(!offsets.contains_key("gone"));

        assert_eq!(offsets.get("a"), Some(&-31.0));
        assert_eq!(offsets.get("b"), None);
    }

    #[test]
    fn resort_glide_spec_matches_original() {
        assert_eq!(RESORT.duration_ms, 260);
        assert_eq!(RESORT.curve, motion::EASE_RESORT);
    }

    fn chat(id: &str) -> NavEntry {
        NavEntry::Chat(id.to_string())
    }

    #[test]
    fn nav_history_starts_with_nothing_to_walk() {
        let nav = NavHistory::new(chat(""));
        assert!(!nav.can_back());
        assert!(!nav.can_forward());
        assert_eq!(*nav.current(), chat(""));
    }

    #[test]
    fn nav_push_then_back_and_forward() {
        let mut nav = NavHistory::new(chat("a"));
        nav.push(chat("b"));
        nav.push(NavEntry::Settings(SettingsSection::Harnesses));
        assert!(nav.can_back());
        assert!(!nav.can_forward());

        assert_eq!(
            nav.back(),
            Some(chat("b")),
            "back lands on the previous route"
        );
        assert_eq!(nav.back(), Some(chat("a")));
        assert!(!nav.can_back());
        assert!(nav.can_forward());
        assert_eq!(nav.back(), None, "past the oldest entry is a no-op");

        assert_eq!(nav.forward(), Some(chat("b")));
        assert_eq!(
            nav.forward(),
            Some(NavEntry::Settings(SettingsSection::Harnesses))
        );
        assert!(!nav.can_forward());
        assert_eq!(nav.forward(), None);
    }

    #[test]
    fn nav_push_dedups_the_current_route() {
        let mut nav = NavHistory::new(chat("a"));
        nav.push(chat("a"));
        nav.push(chat("a"));
        assert_eq!(nav.len(), 1, "re-selecting the current route never stacks");
        nav.push(NavEntry::Settings(SettingsSection::Harnesses));
        nav.push(NavEntry::Settings(SettingsSection::Harnesses));
        assert_eq!(nav.len(), 2);
    }

    #[test]
    fn nav_push_truncates_the_forward_branch() {
        let mut nav = NavHistory::new(chat("a"));
        nav.push(chat("b"));
        nav.push(chat("c"));
        nav.back();
        nav.back();
        assert_eq!(*nav.current(), chat("a"));
        assert!(nav.can_forward());
        nav.push(chat("d"));
        assert!(!nav.can_forward(), "the old branch is unreachable");
        assert_eq!(nav.len(), 2);
        assert_eq!(nav.back(), Some(chat("a")));
        assert_eq!(nav.forward(), Some(chat("d")));
    }

    #[test]
    fn nav_replace_swaps_in_place() {
        let mut nav = NavHistory::new(chat(""));
        nav.replace(chat("boot"));
        assert_eq!(nav.len(), 1);
        assert_eq!(*nav.current(), chat("boot"));
        assert!(!nav.can_back());
    }

    #[test]
    fn nav_settings_sections_are_distinct_entries() {
        let mut nav = NavHistory::new(chat("a"));
        nav.push(NavEntry::Settings(SettingsSection::Harnesses));
        nav.push(NavEntry::Settings(SettingsSection::Shortcuts));
        assert_eq!(nav.len(), 3, "section changes are navigations");
        assert_eq!(
            nav.back(),
            Some(NavEntry::Settings(SettingsSection::Harnesses))
        );
        assert_eq!(nav.back(), Some(chat("a")));
    }

    #[test]
    fn pull_request_route_participates_in_browser_history() {
        let mut nav = NavHistory::new(chat("a"));
        nav.push(NavEntry::PullRequests);
        assert_eq!(nav.back(), Some(chat("a")));
        assert_eq!(nav.forward(), Some(NavEntry::PullRequests));

        nav.push(NavEntry::PullRequests);
        assert_eq!(nav.len(), 2, "reopening the active dashboard deduplicates");
        nav.push(chat("a"));
        assert_eq!(nav.back(), Some(NavEntry::PullRequests));
    }

    #[test]
    fn pull_request_route_can_open_from_and_return_to_settings() {
        let settings = NavEntry::Settings(SettingsSection::Harnesses);
        let mut nav = NavHistory::new(settings.clone());
        nav.push(NavEntry::PullRequests);
        assert_eq!(nav.back(), Some(settings));
    }

    #[test]
    fn sidebar_disclosure_motion_lands_exactly_on_its_target() {
        let mut tween = SidebarDisclosureMotion::new(1, 240.0, 0.0);
        tween.started = std::time::Instant::now() - motion::COLLAPSE.total().mul_f32(2.0);
        assert_eq!(tween.current(), 0.0);
        assert!(!tween.animating());
    }
}

#[cfg(test)]
mod exit_regressions {
    use super::*;
    use gpui::{AppContext, TestAppContext};

    #[gpui::test]
    fn boot_splash_defers_reveal_until_ready_and_settled(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            settings::init(settings::UiSettings::default(), dir.path(), cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
        });
        let boot = EngineBootConfig {
            data_dir: dir.path().into(),
            ipc_port: 0,

            default_harness: space_proto::HarnessId::Mock,
        };
        let state = cx.new(|_| AppState::new());
        let window = cx.add_window(|_, cx| Shell::new(state.clone(), boot.clone(), cx));

        window
            .update(cx, |shell, window, cx| {
                shell.tick_splash(window, cx, true);
                assert_eq!(shell.splash, SplashPhase::Visible);
            })
            .unwrap();

        state.update(cx, |state, cx| {
            state.connection = ConnectionStatus::Ready;
            cx.notify();
        });

        window
            .update(cx, |shell, window, cx| {
                shell.tick_splash(window, cx, false);
                assert_eq!(shell.splash, SplashPhase::Visible);
            })
            .unwrap();

        window
            .update(cx, |shell, window, cx| {
                shell.tick_splash(window, cx, true);
                assert_eq!(shell.splash, SplashPhase::Visible);
            })
            .unwrap();
    }

    #[test]
    fn boot_splash_waits_for_ready_and_settled_content() {
        assert!(!splash_can_leave(&ConnectionStatus::Connecting, true));
        assert!(!splash_can_leave(&ConnectionStatus::Ready, false));
        assert!(splash_can_leave(&ConnectionStatus::Ready, true));
        assert!(!splash_can_leave(
            &ConnectionStatus::Failed("offline".into()),
            true
        ));
    }

    #[test]
    fn standalone_ready_pages_do_not_block_splash() {
        assert!(standalone_ready_page(true, &Route::Chat));
        assert!(standalone_ready_page(
            false,
            &Route::Settings(SettingsSection::General)
        ));
        assert!(!standalone_ready_page(false, &Route::Chat));
        assert!(!standalone_ready_page(false, &Route::PullRequests));
    }

    #[test]
    fn background_settles_only_when_nothing_is_left_to_wait_for() {
        assert!(background_settled(None, false));
        let missing = settings::NewThreadComposerBackground {
            path: "__space_missing_background__.png".into(),
            name: "wallpaper.png".into(),
            adjustment: Default::default(),
        };

        assert!(background_settled(Some(&missing), true));

        assert!(background_settled(Some(&missing), false));

        let present = settings::NewThreadComposerBackground {
            path: std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            name: "wallpaper.png".into(),
            adjustment: Default::default(),
        };
        assert!(!background_settled(Some(&present), false));
        assert!(background_settled(Some(&present), true));
    }

    #[gpui::test]
    fn new_shell_only_shows_boot_splash_while_connecting(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            settings::init(settings::UiSettings::default(), dir.path(), cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
        });
        let boot = EngineBootConfig {
            data_dir: dir.path().into(),
            ipc_port: 0,

            default_harness: space_proto::HarnessId::Mock,
        };
        for (connection, expected) in [
            (ConnectionStatus::Connecting, SplashPhase::Visible),
            (ConnectionStatus::Ready, SplashPhase::Gone),
            (
                ConnectionStatus::Failed("offline".into()),
                SplashPhase::Gone,
            ),
        ] {
            let window = cx.add_window(|_, cx| {
                let state = cx.new(|_| {
                    let mut state = AppState::new();
                    state.connection = connection;
                    state
                });
                Shell::new(state, boot.clone(), cx)
            });
            window
                .update(cx, |shell, _, _| assert_eq!(shell.splash, expected))
                .unwrap();
        }
    }

    #[gpui::test]
    fn appshot_destinations_retain_last_session_and_use_new_canvas_defaults(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            settings::init(settings::UiSettings::default(), dir.path(), cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        window
            .update(cx, |shell, window, cx| {
                shell.state.update(cx, |state, cx| {
                    state.spaces = ["a", "b"]
                        .into_iter()
                        .map(|id| {
                            serde_json::from_value(serde_json::json!({
                                "id": id, "deviceId": "local", "path": "/tmp", "gitDetected": false,
                                "createdAt": Utc::now(),
                            }))
                            .unwrap()
                        })
                        .collect();
                    state.chats =
                        vec![serde_json::from_value(serde_json::json!({
                    "id": "last", "deviceId": "local", "spaceId": "a", "archived": false,
                    "createdAt": Utc::now(),
                })).unwrap()];
                    state.select_chat(Some("last".into()), cx);
                });
                shell.on_state_changed(&shell.state.clone(), cx);
                shell.settings.space_filter = Some("b".into());
                shell.open_new_session(None, cx);
                shell.on_state_changed(&shell.state.clone(), cx);
                assert!(shell.active_chat.is_empty());
                shell.settings.appshot_destination =
                    crate::appshots::AppshotDestination::LastSession;
                shell.receive_appshot(crate::appshots::tests::shot(), window, cx);
                assert_eq!(shell.state.read(cx).selected_chat.as_deref(), Some("last"));
                assert_eq!(shell.composer.read(cx).appshots["last"].len(), 1);
                shell.settings.appshot_destination =
                    crate::appshots::AppshotDestination::NewSession;
                shell.receive_appshot(crate::appshots::tests::shot(), window, cx);
                assert!(shell.state.read(cx).selected_chat.is_none());
                assert_eq!(shell.state.read(cx).selected_space.as_deref(), Some("b"));
                assert_eq!(shell.composer.read(cx).appshots[""].len(), 1);
            })
            .unwrap();
    }

    #[gpui::test]
    fn pane_geometry_uses_one_animation_time_per_frame(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            settings::init(settings::UiSettings::default(), dir.path(), cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        window
            .update(cx, |shell, _, cx| {
                let duration = RESIZE.total().mul_f32(motion::speed_scale());
                let started = std::time::Instant::now() - duration.mul_f32(2.);
                let tween = Some(WidthTween {
                    from: 520.,
                    to: 0.,
                    started,
                    duration,
                    curve: RESIZE.curve,
                });
                shell.reduced_motion = false;

                shell.render_time = Some(started + duration.mul_f32(0.5));
                assert!(shell.tween_active(tween));
                assert_eq!(shell.active_tween_endpoints(tween), Some((520., 0.)));
                let width = shell.eval_tween(tween, 0.);
                assert!(width > 0. && width < 520.);
                assert_eq!(shell.eval_tween(tween, 0.), width);
                shell.active_chat = "preview".into();
                shell.viewport_width = 1000.;
                shell.right_tween = tween;
                shell.toggle_right_pane(cx);
                assert_eq!(
                    shell.right_tween.unwrap().from,
                    width,
                    "reversing must not restart from zero"
                );
                let files = cx.new(|cx| {
                    FilesSurface::new(
                        shell.state.clone(),
                        "preview".into(),
                        false,
                        1000,
                        13.0,
                        false,
                        false,
                        cx,
                    )
                });
                let key = shell.panel_key(cx);
                shell.file_surfaces.insert(0, files.clone());
                shell
                    .right_tabs
                    .insert(key.clone(), vec![RightSurface::File(0)]);
                shell
                    .panels
                    .update(&key, |panel| panel.right_active = RightSurface::File(0));
                assert!(files.read(cx).test_images_visible());
                shell.toggle_right_pane(cx);
                assert!(!shell.right_pane_open(cx));
                assert!(shell.tween_active(shell.right_tween));
                assert!(
                    files.read(cx).test_images_visible(),
                    "file content stays painted through the closing mask"
                );
                let frame_time = shell.render_time;
                shell.render_time = Some(shell.right_tween.unwrap().started + duration);
                shell.suspend_hidden_right_images(cx);
                assert!(
                    !files.read(cx).test_images_visible(),
                    "image resources suspend once the close animation ends"
                );
                shell.render_time = frame_time;
                shell.settings.sidebar_collapsed = true;
                shell.sidebar_tween = tween;
                shell.toggle_sidebar(cx);
                assert_eq!(shell.sidebar_tween.unwrap().from, width);
                shell.render_time = None;
                assert!(!shell.tween_active(tween));
                assert_eq!(shell.active_tween_endpoints(tween), None);
                assert_eq!(shell.eval_tween(tween, 0.), 0.);
            })
            .unwrap();
    }

    #[gpui::test]
    fn panel_saves_preserve_settings_selected_outside_the_shell(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        for (index, effect) in settings::NewThreadBackgroundEffect::ALL
            .into_iter()
            .enumerate()
        {
            let open_links_in_space = index % 2 == 0;
            let terminal_family = if open_links_in_space {
                crate::typography::UiFontFamily::System
            } else {
                crate::typography::UiFontFamily::Geist
            };
            let code_family = if open_links_in_space {
                crate::typography::UiFontFamily::Geist
            } else {
                crate::typography::UiFontFamily::System
            };
            let terminal_size = 15.0 + index as f32;
            let code_size = 11.0 + index as f32;
            let transcript_width = 736.0 + 16.0 * index as f32;
            let geometry = Some(settings::WindowGeometry {
                display_uuid: Some(uuid::Uuid::from_u128(7)),
                x: 80.0 + index as f32,
                y: 60.0,
                width: 1100.0,
                height: 750.0,
            });
            window
                .update(cx, |shell, _, cx| {
                    shell.settings.sidebar_width = 280.0;
                    shell.schedule_save(cx);
                    settings::set_new_thread_background_effect(effect, cx);
                    settings::update(settings::SavePolicy::Immediate, cx, |settings| {
                        settings.wallpaper_folder = Some(dir.path().join("wallpapers"));
                        settings.wallpaper_source = Some(dir.path().join("wallpapers/current.png"));
                        settings.wallpaper_history =
                            vec![dir.path().join("wallpapers/current.png")];
                        settings.window_geometry = geometry;
                        settings.open_web_links_in_space = open_links_in_space;
                        settings.pull_request_destination =
                            settings::PullRequestDestination::External;
                        settings.last_pull_request_repository = Some("acme/space".into());
                        settings.last_pull_request_device = Some("remote-pr-device".into());
                        settings.terminal_font_family = terminal_family.clone();
                        settings.terminal_font_size = terminal_size;
                        settings.code_font_family = code_family.clone();
                        settings.code_font_size = code_size;
                        settings.transcript_width = transcript_width;
                        settings.skill_completion_by_harness.insert(
                            space_proto::HarnessId::ClaudeCode,
                            settings::SkillCompletionSettings {
                                dollar: open_links_in_space,
                                separate_from_slash: true,
                            },
                        );
                    });
                    for step in 0..3 {
                        shell.settings.sidebar_width = 290.0 + step as f32;
                        shell.settings.right_pane_width = 540.0 + step as f32;
                        shell.settings.terminal_height = 300.0 + step as f32;
                        shell.schedule_save(cx);
                        let current = settings::current(cx);
                        assert_eq!(
                            current.wallpaper_history,
                            vec![dir.path().join("wallpapers/current.png")]
                        );
                        assert_eq!(
                            current.wallpaper_folder,
                            Some(dir.path().join("wallpapers"))
                        );
                        assert_eq!(
                            current.wallpaper_source,
                            Some(dir.path().join("wallpapers/current.png"))
                        );
                        assert_eq!(
                            current.last_pull_request_repository.as_deref(),
                            Some("acme/space")
                        );
                        assert_eq!(
                            current.last_pull_request_device.as_deref(),
                            Some("remote-pr-device")
                        );
                        assert_eq!(current.window_geometry, geometry);
                        assert_eq!(current.new_thread_background_effect, effect);
                        assert_eq!(current.open_web_links_in_space, open_links_in_space);
                        assert_eq!(
                            current.pull_request_destination,
                            settings::PullRequestDestination::External
                        );
                        assert_eq!(current.terminal_font_family, terminal_family);
                        assert_eq!(current.terminal_font_size, terminal_size);
                        assert_eq!(current.code_font_family, code_family);
                        assert_eq!(current.code_font_size, code_size);
                        assert_eq!(current.transcript_width, transcript_width);
                        assert_eq!(
                            current
                                .skill_completion(space_proto::HarnessId::ClaudeCode)
                                .dollar,
                            open_links_in_space
                        );
                        assert!(
                            current
                                .skill_completion(space_proto::HarnessId::ClaudeCode)
                                .separate_from_slash
                        );
                    }
                    settings::flush(cx);
                    let loaded = settings::UiSettings::load(dir.path());
                    assert_eq!(
                        loaded.last_pull_request_repository.as_deref(),
                        Some("acme/space")
                    );
                    assert_eq!(
                        loaded.last_pull_request_device.as_deref(),
                        Some("remote-pr-device")
                    );
                    assert_eq!(loaded.window_geometry, geometry);
                    assert_eq!(
                        loaded.wallpaper_history,
                        vec![dir.path().join("wallpapers/current.png")]
                    );
                    assert_eq!(loaded.wallpaper_folder, Some(dir.path().join("wallpapers")));
                    assert_eq!(
                        loaded.wallpaper_source,
                        Some(dir.path().join("wallpapers/current.png"))
                    );
                    assert_eq!(loaded.new_thread_background_effect, effect);
                    assert_eq!(loaded.open_web_links_in_space, open_links_in_space);
                    assert_eq!(
                        loaded.pull_request_destination,
                        settings::PullRequestDestination::External
                    );
                    assert_eq!(loaded.terminal_font_family, terminal_family);
                    assert_eq!(loaded.terminal_font_size, terminal_size);
                    assert_eq!(loaded.code_font_family, code_family);
                    assert_eq!(loaded.code_font_size, code_size);
                    assert_eq!(loaded.transcript_width, transcript_width);
                    assert_eq!(loaded.sidebar_width, 292.0);
                    assert_eq!(loaded.right_pane_width, 542.0);
                    assert_eq!(loaded.terminal_height, 302.0);
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn shell_saves_never_revert_settings_written_outside_the_shell(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        let before = cx.update(|cx| settings::current(cx));
        window
            .update(cx, |shell, _, cx| {
                settings::set_transcript_compact_mode(!before.transcript_compact_mode, cx);
                settings::update(SavePolicy::Immediate, cx, |s| {
                    s.notifications_enabled = !before.notifications_enabled;
                    s.sidebar_show_branch = !before.sidebar_show_branch;
                    s.escape_stops_active_agent = !before.escape_stops_active_agent;
                });
                settings::set_chat_wallpaper_opacity_override(Some(0.5), cx);
                settings::set_show_wallpaper_in_chats(true, cx);

                shell.remember_settings_section(SettingsSection::Notifications, cx);

                shell.settings.sidebar_width += 10.0;
                shell.schedule_save(cx);
            })
            .unwrap();
        let after = cx.update(|cx| settings::current(cx));
        assert_eq!(
            after.transcript_compact_mode,
            !before.transcript_compact_mode
        );
        assert_eq!(after.notifications_enabled, !before.notifications_enabled);
        assert_eq!(after.sidebar_show_branch, !before.sidebar_show_branch);
        assert_eq!(
            after.escape_stops_active_agent,
            !before.escape_stops_active_agent
        );
        assert_eq!(
            after.settings_section,
            SettingsSection::Notifications.canonical()
        );
        assert_eq!(after.sidebar_width, before.sidebar_width + 10.0);
        assert_eq!(after.chat_wallpaper_opacity_override, Some(0.5));
        assert!(after.show_wallpaper_in_chats);
        window
            .update(cx, |shell, _, cx| {
                settings::set_chat_wallpaper_opacity_override(None, cx);
                shell.settings.sidebar_width += 1.0;
                shell.schedule_save(cx);
                settings::flush(cx);
                assert_eq!(
                    settings::UiSettings::load(dir.path()).chat_wallpaper_opacity_override,
                    None
                );
                assert_eq!(shell.settings.chat_wallpaper_opacity_override, None);
            })
            .unwrap();
    }

    #[gpui::test]
    fn workspace_slash_commands_open_existing_space_surfaces(cx: &mut TestAppContext) {
        use crate::composer::WorkspaceCommand;
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        for command in [
            WorkspaceCommand::Settings,
            WorkspaceCommand::New,
            WorkspaceCommand::Resume,
            WorkspaceCommand::Model,
        ] {
            window
                .update(cx, |shell, window, cx| {
                    if matches!(command, WorkspaceCommand::Model) {
                        shell.close_command_palette(window, cx);
                    }
                    shell.pending_workspace_command = Some(command);
                    cx.notify();
                })
                .unwrap();

            cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear())
                .unwrap();
            window
                .update(cx, |shell, _, cx| {
                    match command {
                        WorkspaceCommand::Settings => {
                            assert!(matches!(shell.route, Route::Settings(_)));
                        }
                        WorkspaceCommand::New => {
                            assert!(matches!(shell.route, Route::Chat));
                            assert!(shell.state.read(cx).selected_chat.is_none());
                        }
                        WorkspaceCommand::Resume => assert!(shell.command_palette.is_some()),
                        WorkspaceCommand::Model => {
                            assert!(shell.composer.read(cx).pickers().read(cx).is_open());
                        }
                        _ => unreachable!(),
                    }
                    assert!(shell.pending_workspace_command.is_none());
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn shell_saves_keep_motion_settings_chosen_in_appearance(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            settings::init(settings::UiSettings::default(), dir.path(), cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        window
            .update(cx, |shell, _, cx| {
                settings::update(SavePolicy::Immediate, cx, |settings| {
                    settings.reduce_motion = crate::motion::ReduceMotion::On;
                    settings.pause_animations_in_background = true;
                });
                settings::set_smooth_scrolling(false, cx);

                shell.schedule_save(cx);
                let saved = settings::current(cx);
                assert_eq!(saved.reduce_motion, crate::motion::ReduceMotion::On);
                assert!(saved.pause_animations_in_background);
                assert!(!saved.smooth_scrolling);
            })
            .unwrap();
    }

    #[gpui::test]
    fn shell_saves_keep_every_setting_chosen_outside_the_shell(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            settings::init(settings::UiSettings::default(), dir.path(), cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        window
            .update(cx, |shell, _, cx| {
                settings::update(SavePolicy::Immediate, cx, |settings| {
                    settings.dictation_enabled = true;
                    settings.dictation_input = Some("coreaudio:usb".into());
                    settings.codex_voice = Some("ember".into());
                    settings.transcript_compact_mode = true;
                    settings.code_fences_fit_content = true;
                    settings.diff_split = true;
                    settings.diff_wrap = true;
                });

                shell.settings.settings_section = SettingsSection::Appearance;
                shell.settings.sidebar_width = 300.0;
                shell.schedule_save(cx);
                let saved = settings::current(cx);
                assert!(saved.dictation_enabled);
                assert_eq!(saved.dictation_input.as_deref(), Some("coreaudio:usb"));
                assert_eq!(saved.codex_voice.as_deref(), Some("ember"));
                assert!(saved.transcript_compact_mode);
                assert!(saved.code_fences_fit_content);
                assert!(saved.diff_split);
                assert!(saved.diff_wrap);
                assert_eq!(saved.settings_section, SettingsSection::Appearance);
                assert_eq!(saved.sidebar_width, 300.0);

                settings::update(SavePolicy::Immediate, cx, |settings| {
                    settings.dictation_enabled = false;
                    settings.codex_voice = None;
                    settings.sidebar_width = 320.0;
                });
                shell.schedule_save(cx);
                let saved = settings::current(cx);
                assert!(!saved.dictation_enabled);
                assert_eq!(saved.codex_voice, None);
                assert_eq!(saved.sidebar_width, 320.0);
                assert_eq!(shell.settings.sidebar_width, 320.0);
            })
            .unwrap();
    }

    #[gpui::test]
    fn sidebar_user_menu_opens_the_settings_route(cx: &mut TestAppContext) {
        struct FooterHost(Entity<Shell>);
        impl Render for FooterHost {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.0.update(cx, |shell, cx| {
                    div()
                        .w(px(256.0))
                        .child(shell.render_sidebar_footer(&Theme::default(), cx))
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let (host, cx) = cx.add_window_view(|_, cx| {
            FooterHost(cx.new(|cx| {
                let state = cx.new(|_| AppState::new());
                Shell::new(
                    state,
                    EngineBootConfig {
                        data_dir: dir.path().into(),
                        ipc_port: 0,

                        default_harness: space_proto::HarnessId::Mock,
                    },
                    cx,
                )
            }))
        });
        let shell = host.read_with(cx, |host, _| host.0.clone());
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("user-menu-label").is_some());
        let trigger = cx.debug_bounds("user-menu").unwrap().center();
        cx.simulate_click(trigger, gpui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        let settings = cx
            .debug_bounds("user-menu-settings")
            .expect("the user menu keeps the Settings entry")
            .center();
        cx.simulate_click(settings, gpui::Modifiers::default());
        shell.read_with(cx, |shell, _| {
            assert!(matches!(
                shell.route,
                Route::Settings(SettingsSection::General)
            ));
        });
    }

    #[gpui::test]
    fn settings_footer_keeps_the_pull_requests_entry(cx: &mut TestAppContext) {
        struct FooterRow(Entity<Shell>);
        impl Render for FooterRow {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.0.update(cx, |shell, cx| {
                    div()
                        .w(px(256.0))
                        .child(shell.render_sidebar_footer_row(&Theme::default(), cx))
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let (host, cx) = cx.add_window_view(|_, cx| {
            FooterRow(cx.new(|cx| {
                let state = cx.new(|_| AppState::new());
                Shell::new(
                    state,
                    EngineBootConfig {
                        data_dir: dir.path().into(),
                        ipc_port: 0,

                        default_harness: space_proto::HarnessId::Mock,
                    },
                    cx,
                )
            }))
        });
        let shell = host.read_with(cx, |host, _| host.0.clone());
        shell.update(cx, |shell, cx| {
            shell.open_settings(SettingsSection::General, cx)
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let row = cx.debug_bounds("sidebar-footer-row").unwrap();
        let pill = cx.debug_bounds("user-menu").unwrap();

        assert!(pill.left() >= row.left() && pill.right() <= row.right());
        cx.simulate_click(pill.center(), gpui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        let entry = cx
            .debug_bounds("user-menu-pull-requests")
            .expect("Settings keeps the Pull requests entry");
        cx.simulate_click(entry.center(), gpui::Modifiers::default());
        shell.read_with(cx, |shell, _| {
            assert!(
                matches!(shell.route, Route::PullRequests),
                "it opens the board straight from Settings"
            )
        });
    }

    fn pull_request_shell(
        cx: &mut TestAppContext,
    ) -> (
        Entity<Shell>,
        &mut gpui::VisualTestContext,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let data_dir = dir.path().to_path_buf();
        let (shell, cx) = cx.add_window_view(|_, cx| {
            let state = cx.new(|_| {
                let mut state = AppState::new();
                state.connection = space_proto::view::ConnectionStatus::Ready;
                state
            });
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir,
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        shell.update(cx, |shell, _| shell.debug_gate = Some(GatePhase::Ready));
        (shell, cx, dir)
    }

    fn open_pull_request(cx: &mut gpui::VisualTestContext, number: u32) {
        cx.update(|window, cx| {
            window.dispatch_action(
                Box::new(crate::pull_request_detail::OpenPullRequest(
                    format!("https://github.com/a/b/pull/{number}"),
                    None,
                )),
                cx,
            );
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn pull_request_pane_follows_history_shortcuts_and_its_tab_menu(cx: &mut TestAppContext) {
        let (shell, cx, _dir) = pull_request_shell(cx);
        cx.update(|_, cx| motion::set_reduced_motion(cx, true));
        cx.simulate_resize(gpui::size(px(1400.0), px(800.0)));
        shell.update(cx, |shell, cx| shell.open_pull_requests(cx));
        cx.run_until_parked();
        for number in 1..=3 {
            open_pull_request(cx, number);
        }
        let redraw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear());
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
        };
        let pane = |cx: &mut gpui::VisualTestContext| {
            shell.read_with(cx, |shell, _| {
                (
                    shell.pull_request_pane_open(),
                    shell.pull_request_pane.active_index(),
                    shell.pull_request_pane.tabs.len(),
                )
            })
        };
        let back = |cx: &mut gpui::VisualTestContext, forward: bool| {
            shell.update(cx, |shell, cx| {
                if forward {
                    shell.navigate_forward(cx)
                } else {
                    shell.navigate_back(cx)
                }
            });
            redraw(cx);
        };

        back(cx, false);
        assert_eq!(pane(cx), (true, Some(1), 3));
        back(cx, false);
        assert_eq!(pane(cx), (true, Some(0), 3));
        back(cx, false);
        assert_eq!(pane(cx).0, false);
        assert_eq!(pane(cx).2, 3);
        back(cx, true);
        assert_eq!(pane(cx), (true, Some(0), 3));

        redraw(cx);
        let tab = cx.debug_bounds("pull-request-tab-2").unwrap();
        cx.simulate_click(tab.center(), gpui::Modifiers::default());
        assert_eq!(pane(cx).1, Some(2));
        back(cx, false);
        assert_eq!(pane(cx).1, Some(0));

        for open in [false, true] {
            cx.update(|window, cx| window.dispatch_action(Box::new(ToggleChanges), cx));
            redraw(cx);
            assert_eq!(pane(cx).0, open);
        }

        cx.update(|window, cx| {
            let focus = shell.read(cx).navigation_focus.right.clone();
            window.focus(&focus, cx);
            window.dispatch_action(Box::new(NextSession), cx);
        });
        redraw(cx);
        assert_eq!(pane(cx).1, Some(1));

        shell.update_in(cx, |shell, window, cx| {
            assert!(shell.close_active_surface(window, cx))
        });
        assert_eq!(pane(cx).2, 2);

        redraw(cx);
        let tab = cx.debug_bounds("pull-request-tab-0").unwrap();
        cx.simulate_mouse_down(
            tab.center(),
            gpui::MouseButton::Right,
            gpui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            tab.center(),
            gpui::MouseButton::Right,
            gpui::Modifiers::default(),
        );
        redraw(cx);
        let others = cx
            .debug_bounds("pull-request-tab-menu-Close other tabs")
            .unwrap();
        cx.simulate_click(others.center(), gpui::Modifiers::default());
        redraw(cx);
        let urls: Vec<_> = shell.read_with(cx, |shell, _| {
            shell
                .pull_request_pane
                .tabs
                .iter()
                .map(|tab| tab.url.clone())
                .collect()
        });
        assert_eq!(urls, ["https://github.com/a/b/pull/1"]);
    }

    #[gpui::test]
    fn pull_request_tab_cycling_keeps_focus_after_leaving_content(cx: &mut TestAppContext) {
        let (shell, cx, _dir) = pull_request_shell(cx);
        cx.update(|_, cx| motion::set_reduced_motion(cx, true));
        cx.simulate_resize(gpui::size(px(1400.0), px(800.0)));
        shell.update(cx, |shell, cx| shell.open_pull_requests(cx));
        cx.run_until_parked();
        open_pull_request(cx, 1);
        open_pull_request(cx, 2);
        cx.update(|window, cx| window.draw(cx).clear());

        let content = cx.debug_bounds("pr-detail-scroll").unwrap();
        cx.simulate_click(
            gpui::point(content.left() + px(24.0), content.top() + px(100.0)),
            gpui::Modifiers::default(),
        );
        cx.update(|window, cx| {
            let shell = shell.read(cx);
            assert!(!shell.right_pane_open(cx), "the chat pane is closed");
            assert!(shell.navigation_focus.in_right(window, cx));
            assert!(!shell.navigation_focus.right.is_focused(window));
        });

        for (key, expected) in [("ctrl-tab", 0), ("ctrl-tab", 1), ("ctrl-shift-tab", 0)] {
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
            cx.update(|window, cx| {
                let shell = shell.read(cx);
                assert!(matches!(shell.route, Route::PullRequests));
                assert_eq!(shell.pull_request_pane.active_index(), Some(expected));
                assert!(
                    shell.navigation_focus.in_right(window, cx),
                    "focus after {key}"
                );
            });
        }

        let content = cx.debug_bounds("pr-detail-scroll").unwrap();
        cx.simulate_click(
            gpui::point(content.left() + px(24.0), content.top() + px(100.0)),
            gpui::Modifiers::default(),
        );
        shell.update(cx, |shell, cx| shell.navigate_back(cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        cx.update(|window, cx| {
            let shell = shell.read(cx);
            assert_eq!(shell.pull_request_pane.active_index(), Some(1));
            assert!(shell.navigation_focus.in_right(window, cx));
        });
        cx.simulate_keystrokes("ctrl-shift-tab");
        cx.run_until_parked();
        shell.read_with(cx, |shell, _| {
            assert!(matches!(shell.route, Route::PullRequests));
            assert_eq!(shell.pull_request_pane.active_index(), Some(0));
        });
    }

    #[gpui::test]
    fn pull_request_tabs_reorder_by_dragging(cx: &mut TestAppContext) {
        let (shell, cx, _dir) = pull_request_shell(cx);
        cx.update(|_, cx| motion::set_reduced_motion(cx, true));
        cx.simulate_resize(gpui::size(px(1400.0), px(800.0)));
        shell.update(cx, |shell, cx| shell.open_pull_requests(cx));
        cx.run_until_parked();
        open_pull_request(cx, 1);
        open_pull_request(cx, 2);
        cx.update(|window, cx| window.draw(cx).clear());
        let from = cx.debug_bounds("pull-request-tab-0").unwrap().center();
        let to = cx.debug_bounds("pull-request-tab-1").unwrap().center();
        cx.simulate_mouse_down(from, MouseButton::Left, gpui::Modifiers::default());

        cx.simulate_mouse_move(to, Some(MouseButton::Left), gpui::Modifiers::default());
        cx.update(|_, cx| assert!(cx.has_active_drag(), "tab drag never started"));
        cx.simulate_mouse_move(to, Some(MouseButton::Left), gpui::Modifiers::default());
        cx.simulate_mouse_up(to, MouseButton::Left, gpui::Modifiers::default());
        shell.read_with(cx, |shell, _| {
            let urls: Vec<_> = shell
                .pull_request_pane
                .tabs
                .iter()
                .map(|tab| tab.url.as_str())
                .collect();
            assert_eq!(
                urls,
                [
                    "https://github.com/a/b/pull/2",
                    "https://github.com/a/b/pull/1"
                ]
            );

            assert_eq!(shell.pull_request_pane.active_index(), Some(0));
        });
    }

    #[gpui::test]
    fn pull_request_route_uses_full_window_without_titlebar_overlap(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let (shell, cx) = cx.add_window_view(|_, cx| {
            let state = cx.new(|_| {
                let mut state = AppState::new();
                state.connection = space_proto::view::ConnectionStatus::Ready;
                state
            });
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        shell.update(cx, |shell, cx| {
            shell.debug_gate = Some(GatePhase::Ready);
            shell.active_chat = "chat".into();
            shell
                .panels
                .update("chat", |panel| panel.changes_open = true);
            assert!(shell.right_pane_open(cx));
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("right-pane").is_some(),
            "the chat shows its side pane"
        );
        shell.update(cx, |shell, cx| {
            shell.open_pull_requests(cx);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("right-pane").is_none());
        let board = cx.debug_bounds("pull-requests-column").unwrap();
        assert!(
            board.size.width > px(300.0),
            "the board keeps the room the pane would take"
        );

        let open = |cx: &mut gpui::VisualTestContext, number: u32| {
            cx.update(|window, cx| {
                window.dispatch_action(
                    Box::new(crate::pull_request_detail::OpenPullRequest(
                        format!("https://github.com/a/b/pull/{number}"),
                        None,
                    )),
                    cx,
                );
            });
            cx.run_until_parked();
        };
        cx.update(|_, cx| motion::set_reduced_motion(cx, true));
        cx.simulate_resize(gpui::size(px(1400.0), px(800.0)));
        open(cx, 1);
        open(cx, 2);
        open(cx, 1);
        shell.read_with(cx, |shell, _| {
            let tabs: Vec<_> = shell
                .pull_request_pane
                .tabs
                .iter()
                .map(|tab| tab.url.as_str())
                .collect();
            assert_eq!(
                tabs,
                [
                    "https://github.com/a/b/pull/1",
                    "https://github.com/a/b/pull/2"
                ],
                "reopening a pull request reuses its tab"
            );
            assert_eq!(shell.pull_request_pane.active_index(), Some(0));
            assert!(shell.pull_request_pane_open());
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let pane = cx.debug_bounds("pull-request-pane").unwrap();
        let board = cx.debug_bounds("pull-requests-column").unwrap();
        assert!(
            board.right() <= pane.left(),
            "the board stays beside the pane"
        );
        assert!(pane.right() <= px(1400.0));

        let click = |cx: &mut gpui::VisualTestContext, selector: &'static str| {
            let bounds = cx.debug_bounds(selector).unwrap();
            cx.simulate_click(bounds.center(), gpui::Modifiers::default());
            cx.update(|window, cx| window.draw(cx).clear());
        };
        click(cx, "expand-pull-request-pane");
        let covering = cx.debug_bounds("pull-request-pane").unwrap();
        assert!(covering.size.width > pane.size.width);
        assert!(covering.left() <= board.left());
        click(cx, "expand-pull-request-pane");
        assert_eq!(cx.debug_bounds("pull-request-pane").unwrap(), pane);

        click(cx, "toggle-pull-request-pane");
        assert!(cx.debug_bounds("pull-request-pane").is_none());
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.pull_request_pane.tabs.len(), 2)
        });
        click(cx, "toggle-pull-request-pane");
        assert_eq!(cx.debug_bounds("pull-request-pane").unwrap(), pane);

        for _ in 0..2 {
            cx.update(|window, cx| {
                window.dispatch_action(Box::new(crate::pull_request_detail::ClosePullRequest), cx);
            });
            cx.run_until_parked();
        }
        shell.read_with(cx, |shell, _| {
            assert!(shell.pull_request_pane.tabs.is_empty());
            assert!(!shell.pull_request_pane_open());
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("pull-request-pane").is_none());

        cx.update(|window, cx| {
            motion::set_reduced_motion(cx, true);
            window.dispatch_action(
                Box::new(crate::pull_request_detail::OpenPullRequest(
                    "https://github.com/a/b/pull/1".into(),
                    None,
                )),
                cx,
            );
        });
        for width in [600.0, 1400.0] {
            cx.simulate_resize(gpui::size(px(width), px(800.0)));
            for collapsed in [true, false] {
                shell.update(cx, |shell, cx| {
                    shell.settings.sidebar_collapsed = collapsed;
                    shell.sidebar_tween = None;
                    cx.notify();
                });
                for fullscreen in [false, true] {
                    cx.update(|window, cx| {
                        if window.is_fullscreen() != fullscreen {
                            window.toggle_fullscreen();
                        }
                        window.draw(cx).clear();
                    });
                    cx.run_until_parked();
                    let new_session = cx.debug_bounds("titlebar-new-session").unwrap();
                    let tab = cx.debug_bounds("pull-request-tab-0").unwrap();

                    assert!(
                        tab.left() >= new_session.right(),
                        "PR tab overlaps New session: width={width}, collapsed={collapsed}, fullscreen={fullscreen}, tab={tab:?}, new_session={new_session:?}"
                    );
                    let toggle = cx.debug_bounds("toggle-pull-request-pane").unwrap();
                    assert!(toggle.left() >= tab.right() && toggle.right() <= px(width));

                    let title = cx.debug_bounds("pr-toolbar-title").unwrap();
                    assert!(title.top() >= px(Theme::TITLEBAR_HEIGHT));
                    let external = cx.debug_bounds("pr-external").unwrap();
                    assert!(external.right() <= px(width));
                }
            }
        }
    }

    #[gpui::test]
    fn pull_request_handoff_stages_its_prompt_in_a_new_session(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        window
            .update(cx, |shell, _, cx| {
                let space = |id: &str, device: &str| space_proto::Space {
                    github_repo: None,
                    id: id.into(),
                    device_id: device.into(),
                    path: format!("/{id}"),
                    name: None,
                    git_detected: true,
                    git_checked_at: None,
                    checkout_id: None,
                    repository_id: None,
                    created_at: Utc::now(),
                };
                shell.state.update(cx, |state, cx| {
                    state.local_device_id = Some("local".into());
                    state.apply_spaces(vec![
                        space("unrelated", "local"),
                        space("pr-project", "remote"),
                    ]);
                    state.select_space(Some("unrelated".into()), cx);
                });
                shell.settings.space_filter = Some("unrelated".into());
                shell.composer.update(cx, |composer, cx| {
                    composer
                        .input
                        .update(cx, |input, cx| input.set_text("half-written reply", cx))
                });
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |_, window, cx| {
                window.dispatch_action(
                    Box::new(crate::pull_request_detail::StartPullRequestSession {
                        prompt: "Review pull request #7".into(),
                        project_id: "pr-project".into(),
                        device: "local".into(),
                        repository: "a/b".into(),
                    }),
                    cx,
                )
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |shell, _, cx| {
                assert!(
                    shell.state.read(cx).selected_chat.is_none(),
                    "a new session opens"
                );
                assert_eq!(
                    shell.state.read(cx).selected_space.as_deref(),
                    Some("pr-project")
                );
                assert_eq!(
                    shell.state.read(cx).effective_device_id().as_deref(),
                    Some("local")
                );
                let composer = shell.composer.read(cx);
                assert_eq!(
                    composer.input.read(cx).text(),
                    "half-written reply\n\nReview pull request #7",
                    "a draft already on the canvas stays above the prompt"
                );
                assert!(composer.focus_pending);
            })
            .unwrap();
    }

    #[gpui::test]
    fn opening_terminals_focuses_the_terminal_once(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        let mut drawer_window = None;
        for embedded in [false, false, true] {
            let panel = window
                .update(cx, |shell, window, cx| {
                    shell.open_chat("terminal-session".into(), cx);
                    shell.active_chat = "terminal-session".into();
                    let panel = if embedded {
                        shell.add_terminal_surface(cx);
                        shell.right_terminal.clone().unwrap()
                    } else {
                        shell.toggle_terminal(window, cx);
                        shell.terminal.clone().unwrap()
                    };
                    assert!(!shell.composer.read(cx).focus_pending);
                    panel
                })
                .unwrap();
            let terminal_window = if !embedded && drawer_window.is_some() {
                drawer_window.unwrap()
            } else {
                let handle = cx.update(|cx| {
                    cx.open_window(gpui::WindowOptions::default(), |_, _| panel.clone())
                        .unwrap()
                });
                if !embedded {
                    drawer_window = Some(handle);
                }
                handle
            };
            cx.update_window(terminal_window.into(), |_, window, cx| {
                window.draw(cx).clear();
                assert!(
                    panel.read(cx).focus_handle().is_focused(window),
                    "embedded: {embedded}"
                );

                let other_input = cx.focus_handle();
                window.focus(&other_input, cx);
                window.draw(cx).clear();
                assert!(other_input.is_focused(window));
            })
            .unwrap();
            if !embedded {
                window
                    .update(cx, |shell, window, cx| {
                        shell.toggle_terminal(window, cx);
                        assert!(shell.composer.focus_handle(cx).is_focused(window));
                    })
                    .unwrap();
            }
        }
    }

    #[gpui::test]
    fn session_navigation_focuses_composer_once(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });

        let composer_window = cx.update(|cx| {
            let composer = window.read(cx).unwrap().composer.clone();
            cx.open_window(gpui::WindowOptions::default(), |_, _| composer)
                .unwrap()
        });
        for destination in ["initial", "chat", "chat", "new", "new", "back", "settings"] {
            window
                .update(cx, |shell, _, cx| match destination {
                    "chat" => shell.open_chat("existing-session".into(), cx),
                    "new" => shell.open_new_session(None, cx),
                    "back" => shell.apply_nav(NavEntry::Chat("existing-session".into()), cx),
                    "settings" => {
                        shell.open_settings(SettingsSection::Harnesses, cx);
                        shell.close_settings(cx);
                    }
                    _ => {}
                })
                .unwrap();
            cx.update_window(composer_window.into(), |composer, window, cx| {
                window.draw(cx).clear();

                assert_eq!(
                    composer
                        .downcast::<Composer>()
                        .unwrap()
                        .focus_handle(cx)
                        .is_focused(window),
                    destination != "settings",
                    "{destination}"
                );

                window.blur();
                window.draw(cx).clear();
                assert!(window.focused(cx).is_none(), "{destination}");
            })
            .unwrap();
        }
    }

    #[gpui::test]
    fn projectless_new_session_restores_opt_out_and_clears_sidebar_filter(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        crate::settings::composer::ComposerDefaults {
            no_project: true,
            ..Default::default()
        }
        .save(dir.path())
        .unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        window
            .update(cx, |shell, _, cx| {
                shell.state.update(cx, |state, _| {
                    state.apply_spaces(vec![space_proto::Space {
                        id: "repo".into(),
                        device_id: "local".into(),
                        path: "/repo".into(),
                        name: None,
                        git_detected: false,
                        git_checked_at: None,
                        checkout_id: None,
                        repository_id: None,
                        github_repo: None,
                        created_at: Utc::now(),
                    }]);

                    state.selected_chat = Some("existing-project-chat".into());
                    state.no_project = false;
                    state.local_device_id = Some("local".into());
                });
                shell.settings.space_filter = None;
                shell.open_new_session(None, cx);
                assert!(shell.state.read(cx).no_project);
                assert!(shell.state.read(cx).selected_space.is_none());
                assert_eq!(
                    shell.state.read(cx).effective_device_id().as_deref(),
                    Some("local")
                );

                shell.set_space_filter(Some("repo".into()), cx);
                shell
                    .state
                    .update(cx, |state, cx| state.select_space(None, cx));
                shell.on_state_changed(&shell.state.clone(), cx);
                assert!(shell.settings.space_filter.is_none());
                assert!(shell.state.read(cx).no_project);
            })
            .unwrap();
    }

    #[gpui::test]
    fn new_session_reopens_where_it_was_left_after_visiting_a_chat(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        let space = |id: &str, device: &str| space_proto::Space {
            id: id.into(),
            device_id: device.into(),
            path: format!("/{id}"),
            name: None,
            git_detected: false,
            git_checked_at: None,
            checkout_id: None,
            repository_id: None,
            github_repo: None,
            created_at: Utc::now(),
        };
        window
            .update(cx, |shell, _, cx| {
                shell.state.update(cx, |state, cx| {
                    state.local_device_id = Some("local".into());
                    state.apply_spaces(vec![space("mine", "local"), space("other", "remote")]);
                    state.apply_chats(vec![space_proto::Chat {
                        id: "elsewhere".into(),
                        device_id: "remote".into(),
                        title: None,
                        archived: false,
                        cwd: None,
                        branch: None,
                        checkout_id: None,
                        source_context: None,
                        config: None,
                        last_message_preview: None,
                        last_message_at: None,
                        created_at: Utc::now(),
                        harness_session_id: None,
                        harness_session_cwd: None,
                        harness_session_harness: None,
                        parent_chat_id: None,
                        space_id: Some("other".into()),
                        last_seen_at: None,
                        room_gen: None,
                    }]);
                    state.select_space(Some("mine".into()), cx);
                });
                shell.settings.space_filter = None;
                shell.open_chat("elsewhere".into(), cx);
                assert_eq!(
                    shell.state.read(cx).selected_space.as_deref(),
                    Some("other")
                );
                shell.open_new_session(None, cx);
                let state = shell.state.read(cx);
                assert!(state.selected_chat.is_none());
                assert_eq!(state.selected_space.as_deref(), Some("mine"));
                assert_eq!(state.effective_device_id().as_deref(), Some("local"));
            })
            .unwrap();
    }

    #[gpui::test]
    fn new_session_in_project_homes_the_canvas_on_that_project(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        let space = |id: &str| space_proto::Space {
            id: id.into(),
            device_id: "local".into(),
            path: format!("/{id}"),
            name: None,
            git_detected: false,
            git_checked_at: None,
            checkout_id: None,
            repository_id: None,
            github_repo: None,
            created_at: Utc::now(),
        };
        window
            .update(cx, |shell, _, cx| {
                shell.state.update(cx, |state, _| {
                    state.apply_spaces(vec![space("one"), space("two")]);
                });
                shell.settings.space_filter = None;
                shell.open_new_session(Some(NewSessionTarget::Project("two".into())), cx);
                let state = shell.state.read(cx);
                assert!(state.selected_chat.is_none());
                assert_eq!(state.selected_space.as_deref(), Some("two"));

                shell.settings.space_filter = Some("one".into());
                shell.open_new_session(Some(NewSessionTarget::Project("two".into())), cx);
                assert_eq!(shell.state.read(cx).selected_space.as_deref(), Some("two"));
            })
            .unwrap();
    }

    #[gpui::test]
    fn new_session_without_a_project_clears_the_sidebar_filter(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        window
            .update(cx, |shell, _, cx| {
                shell.state.update(cx, |state, cx| {
                    state.apply_spaces(vec![space_proto::Space {
                        id: "repo".into(),
                        device_id: "local".into(),
                        path: "/repo".into(),
                        name: None,
                        git_detected: false,
                        git_checked_at: None,
                        checkout_id: None,
                        repository_id: None,
                        github_repo: None,
                        created_at: Utc::now(),
                    }]);
                    state.select_space(Some("repo".into()), cx);
                });

                shell.settings.space_filter = Some("repo".into());
                shell.open_new_session(Some(NewSessionTarget::NoProject("local".into())), cx);
                let state = shell.state.read(cx);
                assert!(state.selected_chat.is_none());
                assert!(state.no_project);
                assert!(state.selected_space.is_none());
                shell.on_state_changed(&shell.state.clone(), cx);
                assert!(shell.settings.space_filter.is_none());
            })
            .unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[gpui::test]
    fn transcript_links_open_new_tabs_and_reject_stale_sessions(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        let weak = window
            .update(cx, |shell, window, cx| {
                use crate::markdown::render::{
                    LinkAction, LinkActivation, LinkOutcome, LinkTarget,
                };
                shell.active_chat = "first-session".into();
                shell.state.update(cx, |state, _| {
                    state.selected_chat = Some("first-session".into())
                });
                let mut activation = LinkActivation {
                    target: LinkTarget::new("Docs", "https://example.com/docs"),
                    action: LinkAction::Primary,
                    source_session: Some("first-session".into()),
                };
                assert!(!shell.right_pane_open(cx));
                assert_eq!(
                    shell.activate_session_link(&activation, window, cx),
                    LinkOutcome::Internal
                );
                assert!(shell.right_pane_open(cx));
                let first = shell.browser_seq;
                assert_eq!(
                    shell.browsers[&first].read(cx).page.url.as_deref(),
                    Some("https://example.com/docs")
                );
                assert_eq!(
                    shell.resolved_right_active(cx),
                    RightSurface::Browser(first)
                );
                shell.activate_session_link(&activation, window, cx);
                assert_eq!(shell.browsers.len(), 2);
                settings::update(settings::SavePolicy::Immediate, cx, |settings| {
                    settings.open_web_links_in_space = false;
                });
                assert_eq!(
                    shell.activate_session_link(&activation, window, cx),
                    LinkOutcome::External("https://example.com/docs".into())
                );
                assert_eq!(shell.browsers.len(), 2);
                activation.action = LinkAction::Internal;
                assert_eq!(
                    shell.activate_session_link(&activation, window, cx),
                    LinkOutcome::Internal,
                    "the explicit internal action ignores the default preference"
                );
                assert_eq!(shell.browsers.len(), 3);
                activation.action = LinkAction::External;
                assert_eq!(
                    shell.activate_session_link(&activation, window, cx),
                    LinkOutcome::External("https://example.com/docs".into())
                );
                assert_eq!(shell.browsers.len(), 3);
                activation.source_session = Some("other-session".into());
                assert_eq!(
                    shell.activate_session_link(&activation, window, cx),
                    LinkOutcome::Rejected
                );
                activation.source_session = Some("first-session".into());
                shell.state.update(cx, |state, _| {
                    state.selected_chat = Some("switch-in-progress".into())
                });
                assert_eq!(
                    shell.activate_session_link(&activation, window, cx),
                    LinkOutcome::Rejected
                );
                assert_eq!(shell.browsers.len(), 3);
                shell.state.update(cx, |state, _| {
                    state.selected_chat = Some("first-session".into())
                });
                shell.add_subagent_surface(
                    "first-session".into(),
                    "child-doc".into(),
                    "Child".into(),
                    true,
                    cx,
                );
                let child = shell
                    .subagent_tabs
                    .values()
                    .next()
                    .unwrap()
                    .transcript
                    .clone();
                let ui = child
                    .update(cx, |transcript, cx| transcript.link_ui(cx))
                    .unwrap();
                assert_eq!(ui.source_session.as_deref(), Some("first-session"));
                activation.action = LinkAction::Internal;
                activation.source_session = ui.source_session;
                assert_eq!(
                    shell.activate_session_link(&activation, window, cx),
                    LinkOutcome::Internal
                );
                assert_eq!(shell.browsers.len(), 4);
                let weak = shell.browsers[&first].downgrade();
                shell.close_right_surface(RightSurface::Browser(first), window, cx);
                weak
            })
            .unwrap();
        cx.run_until_parked();
        assert!(weak.upgrade().is_none());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[gpui::test]
    fn pull_requests_open_in_browser_tabs_when_settings_ask(cx: &mut TestAppContext) {
        use crate::markdown::render::{LinkAction, LinkActivation, LinkOutcome, LinkTarget};
        let dir = tempfile::tempdir().unwrap();
        let mut initial = settings::UiSettings::default();
        initial.pull_request_destination = settings::PullRequestDestination::Browser;
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            settings::init(initial, dir.path(), cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        window
            .update(cx, |shell, window, cx| {
                shell.active_chat = "first-session".into();
                shell.state.update(cx, |state, _| {
                    state.selected_chat = Some("first-session".into())
                });
                let mut link = LinkActivation {
                    target: LinkTarget::new("#1", "https://github.com/a/b/pull/1/files"),
                    action: LinkAction::Primary,
                    source_session: Some("first-session".into()),
                };
                let shown = |shell: &Shell, cx: &App| {
                    let RightSurface::Browser(id) = shell.resolved_right_active(cx) else {
                        panic!("a Browser tab is active");
                    };
                    shell.browsers[&id].read(cx).page.url.clone()
                };
                assert_eq!(
                    shell.activate_session_link(&link, window, cx),
                    LinkOutcome::Internal
                );
                assert!(shell.right_pane_open(cx));
                assert_eq!(
                    shown(shell, cx).as_deref(),
                    Some("https://github.com/a/b/pull/1/files")
                );
                assert!(shell.chat_pull_requests.is_empty());

                shell.browse_chat_pull_request("https://github.com/c/d/pull/2".into(), window, cx);
                assert_eq!(
                    shown(shell, cx).as_deref(),
                    Some("https://github.com/c/d/pull/2")
                );
                assert_eq!(shell.browsers.len(), 2);

                settings::update(settings::SavePolicy::Immediate, cx, |settings| {
                    settings.pull_request_destination = settings::PullRequestDestination::External;
                });
                assert!(settings::current(cx).open_web_links_in_space);
                assert_eq!(
                    shell.activate_session_link(&link, window, cx),
                    LinkOutcome::External("https://github.com/a/b/pull/1/files".into())
                );
                assert_eq!(shell.browsers.len(), 2);
                link.action = LinkAction::Internal;
                assert_eq!(
                    shell.activate_session_link(&link, window, cx),
                    LinkOutcome::Internal
                );
                assert_eq!(shell.browsers.len(), 3);
                assert!(shell.chat_pull_requests.is_empty());

                shell.enter_pull_requests_route(cx);
                shell.browse_chat_pull_request("https://github.com/e/f/pull/3".into(), window, cx);
                assert_eq!(shell.browsers.len(), 3);
            })
            .unwrap();
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://github.com/e/f/pull/3")
        );
    }

    #[cfg(unix)]
    #[gpui::test]
    fn encoded_and_outside_file_links_open_in_the_linking_chats_context(cx: &mut TestAppContext) {
        use crate::markdown::render::{LinkAction, LinkActivation, LinkOutcome, LinkTarget};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(root.join("2026-09-26/Some Folder")).unwrap();
        std::fs::write(
            root.join("2026-09-26/Some Folder/it's here.txt"),
            "encoded\n",
        )
        .unwrap();
        let outside = dir.path().join("outside/INFORME.md");
        std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
        std::fs::write(&outside, "# Informe\n").unwrap();
        cx.update(|cx| {
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        window
            .update(cx, |shell, window, cx| {
                let mut owner = super::tests::chat_with_path(Some(&root.to_string_lossy()), None);
                owner.id = "owner".into();
                owner.device_id = "local".into();
                shell.active_chat = "owner".into();
                shell.state.update(cx, |state, _| {
                    state.local_device_id = Some("local".into());
                    state.apply_chats(vec![owner]);
                    state.selected_chat = Some("owner".into());
                });

                let mut activation = LinkActivation {
                    target: LinkTarget::new("enc", "2026-09-26/Some%20Folder/it%27s%20here.txt"),
                    action: LinkAction::Primary,
                    source_session: Some("owner".into()),
                };
                assert_eq!(
                    shell.activate_session_link(&activation, window, cx),
                    LinkOutcome::Internal
                );
                let id = shell.file_surface_seq;
                assert_eq!(
                    shell.file_surface_paths.get(&id).map(String::as_str),
                    Some("2026-09-26/Some Folder/it's here.txt")
                );

                let absolute = format!(
                    "{}/2026-09-26/Some%20Folder/it%27s%20here.txt",
                    root.display()
                );
                activation.target = LinkTarget::new("abs", &absolute);
                assert_eq!(
                    shell.activate_session_link(&activation, window, cx),
                    LinkOutcome::Internal
                );
                let id = shell.file_surface_seq;
                assert_eq!(
                    shell.file_surface_paths.get(&id).map(String::as_str),
                    Some("2026-09-26/Some Folder/it's here.txt")
                );
                assert_eq!(shell.file_surfaces[&id].read(cx).chat_id(), "owner");

                let outside_target = outside.to_string_lossy().into_owned();
                activation.target = LinkTarget::new("outside", &outside_target);
                assert_eq!(
                    shell.activate_session_link(&activation, window, cx),
                    LinkOutcome::Internal
                );
                let id = shell.file_surface_seq;
                assert_eq!(
                    shell.file_surface_paths.get(&id).map(String::as_str),
                    Some(outside_target.as_str())
                );
                assert_eq!(shell.file_surfaces[&id].read(cx).chat_id(), "owner");

                let project = dir.path().join("other-project");
                shell.state.update(cx, |state, _| {
                    state.apply_spaces(vec![space_proto::Space {
                        id: "other".into(),
                        device_id: "local".into(),
                        path: project.to_string_lossy().into_owned(),
                        name: None,
                        git_detected: false,
                        git_checked_at: None,
                        checkout_id: None,
                        repository_id: None,
                        github_repo: None,
                        created_at: Utc::now(),
                    }]);
                });
                let project_target = project.join("notes.md").to_string_lossy().into_owned();
                activation.target = LinkTarget::new("project", &project_target);
                assert_eq!(
                    shell.activate_session_link(&activation, window, cx),
                    LinkOutcome::Internal
                );
                let id = shell.file_surface_seq;
                assert_eq!(
                    shell.file_surface_paths.get(&id).map(String::as_str),
                    Some(project_target.as_str())
                );
                assert_eq!(shell.file_surfaces[&id].read(cx).chat_id(), "owner");
            })
            .unwrap();
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[gpui::test]
    fn markdown_preview_events_open_browser_from_tree_and_file_tabs(cx: &mut TestAppContext) {
        use crate::markdown::render::{LinkAction, LinkActivation, LinkTarget};
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
            settings::init(settings::UiSettings::default(), dir.path(), cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        let surfaces = window
            .update(cx, |shell, window, cx| {
                shell.active_chat = "owner".into();
                shell
                    .state
                    .update(cx, |state, _| state.selected_chat = Some("owner".into()));
                shell.add_files_surface(window, cx);
                shell.add_file_surface("README.md".into(), window, cx);
                [
                    shell.files[&shell.panel_key(cx)].clone(),
                    shell.file_surfaces[&shell.file_surface_seq].clone(),
                ]
            })
            .unwrap();
        let mut last_external_url = None;
        for (index, surface) in surfaces.iter().enumerate() {
            let mut activation = LinkActivation {
                target: LinkTarget::new("Docs", &format!("https://example.com/preview/{index}")),
                action: LinkAction::Primary,
                source_session: Some("owner".into()),
            };
            surface.update(cx, |_, cx| {
                cx.emit(FilesEvent::OpenWebLink(activation.clone()))
            });
            cx.run_until_parked();
            assert_eq!(cx.opened_url(), last_external_url);
            window
                .update(cx, |shell, _, cx| {
                    assert!(shell.right_pane_open(cx));
                    assert_eq!(shell.browsers.len(), index + 1);
                    assert_eq!(
                        shell.resolved_right_active(cx),
                        RightSurface::Browser(shell.browser_seq)
                    );
                    assert_eq!(
                        shell.browsers[&shell.browser_seq]
                            .read(cx)
                            .page
                            .url
                            .as_deref(),
                        Some(activation.target.original.as_str())
                    );
                })
                .unwrap();
            activation.action = LinkAction::External;
            surface.update(cx, |_, cx| {
                cx.emit(FilesEvent::OpenWebLink(activation.clone()))
            });
            cx.run_until_parked();
            assert_eq!(
                cx.opened_url().as_deref(),
                Some(activation.target.original.as_str())
            );
            last_external_url = Some(activation.target.original.clone());
            activation.target = LinkTarget::new("Stale", "https://example.com/stale");
            activation.source_session = Some("stale-owner".into());
            for action in [LinkAction::Internal, LinkAction::External] {
                activation.action = action;
                surface.update(cx, |_, cx| {
                    cx.emit(FilesEvent::OpenWebLink(activation.clone()))
                });
                cx.run_until_parked();
                assert_eq!(cx.opened_url(), last_external_url);
            }
            window
                .update(cx, |shell, _, _| {
                    assert_eq!(shell.browsers.len(), index + 1)
                })
                .unwrap();
        }
    }

    #[gpui::test]
    fn browser_profile_changes_clear_tabs_and_reselect_the_stable_identity(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        window
            .update(cx, |shell, window, cx| {
                shell.active_chat = "session".into();
                shell.state.update(cx, |state, _| {
                    state.workspace_scope = Some(space_proto::WorkspaceScope::Local);
                    state.local_device_id = Some("device-a".into());
                });

                shell.add_browser_surface(None, window, cx);
                let original = shell.browser_profile.clone().unwrap();
                let original_cache = shell.pull_request_cache.clone();
                shell.pull_requests_page =
                    Some(cx.new(|cx| PullRequestsPage::new(shell.state.clone(), cx)));
                shell.active_chat = "another-chat".into();
                shell.add_browser_surface(None, window, cx);
                assert_eq!(shell.browsers.len(), 2);
                assert_eq!(shell.browser_profile.as_ref(), Some(&original));
                assert!(std::rc::Rc::ptr_eq(
                    &shell.pull_request_cache,
                    &original_cache
                ));
                assert!(shell.pull_requests_page.is_some());
                shell.state.update(cx, |state, _| {
                    state.local_device_id = Some("device-b".into())
                });
                shell.sync_browser_profile(cx);
                assert!(shell.browsers.is_empty());
                assert!(shell.browser_subs.is_empty());
                assert_ne!(shell.browser_profile.as_ref(), Some(&original));
                assert!(!std::rc::Rc::ptr_eq(
                    &shell.pull_request_cache,
                    &original_cache
                ));
                assert!(shell.pull_requests_page.is_none());
                shell.state.update(cx, |state, _| {
                    state.local_device_id = Some("device-a".into())
                });
                shell.sync_browser_profile(cx);
                assert_eq!(shell.browser_profile.as_ref(), Some(&original));
                shell.add_browser_surface(None, window, cx);
                let restored_cache = shell.pull_request_cache.clone();
                shell.pull_requests_page =
                    Some(cx.new(|cx| PullRequestsPage::new(shell.state.clone(), cx)));
                shell
                    .state
                    .update(cx, |state, _| state.workspace_scope = None);
                shell.sync_browser_profile(cx);
                assert!(shell.browser_profile.is_none());
                assert!(shell.browsers.is_empty());
                assert!(!std::rc::Rc::ptr_eq(
                    &shell.pull_request_cache,
                    &restored_cache
                ));
                assert!(shell.pull_requests_page.is_none());
            })
            .unwrap();
    }

    #[gpui::test]
    fn browser_tabs_keep_session_ownership_and_release_on_close(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        let weak = window
            .update(cx, |shell, window, cx| {
                shell.add_browser_surface(None, window, cx);
                assert!(shell.browsers.is_empty());
                shell.active_chat = "first-session".into();
                shell.add_browser_surface(None, window, cx);
                let first = shell.browser_seq;
                let weak = shell.browsers[&first].downgrade();
                shell.add_browser_surface(None, window, cx);
                let second = shell.browser_seq;
                assert_ne!(first, second);
                assert_eq!(
                    shell.resolved_right_active(cx),
                    RightSurface::Browser(second)
                );
                shell.active_chat = "second-session".into();
                assert!(shell.right_surface_rows(cx).is_empty());
                shell.add_browser_surface(None, window, cx);
                let other = shell.browser_seq;
                shell.active_chat = "first-session".into();
                assert_eq!(shell.right_surface_rows(cx).len(), 2);
                assert_eq!(
                    shell.resolved_right_active(cx),
                    RightSurface::Browser(second)
                );

                let focus = window.focused(cx);
                shell.close_right_surface(RightSurface::Browser(first), window, cx);
                assert_eq!(window.focused(cx), focus);
                assert_eq!(
                    shell.resolved_right_active(cx),
                    RightSurface::Browser(second)
                );
                shell.close_right_surface(RightSurface::Browser(second), window, cx);
                assert_eq!(shell.resolved_right_active(cx), RightSurface::Picker);
                shell.active_chat = "second-session".into();
                assert_eq!(
                    shell.resolved_right_active(cx),
                    RightSurface::Browser(other)
                );
                shell.close_right_surface(RightSurface::Browser(other), window, cx);
                assert!(shell.browsers.is_empty());
                assert!(shell.browser_subs.is_empty());
                weak
            })
            .unwrap();
        cx.run_until_parked();
        assert!(
            weak.upgrade().is_none(),
            "closed browser retained by callbacks"
        );
    }

    #[gpui::test]
    fn cmd_w_closes_the_active_right_pane_surface_before_the_window(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        window
            .update(cx, |shell, window, cx| {
                shell.active_chat = "session".into();
                shell.toggle_right_pane(cx);
                assert!(shell.right_pane_open(cx));

                shell.add_browser_surface(None, window, cx);
                let first = shell.browser_seq;
                shell.add_browser_surface(None, window, cx);
                let second = shell.browser_seq;
                assert_eq!(
                    shell.resolved_right_active(cx),
                    RightSurface::Browser(second)
                );

                shell.add_browser_surface(None, window, cx);
                let third = shell.browser_seq;
                let middle = RightSurface::Browser(second);
                assert_eq!(
                    shell.tabs_to_close(middle, TabCloseAction::Left, cx),
                    vec![RightSurface::Browser(first)]
                );
                assert_eq!(
                    shell.tabs_to_close(middle, TabCloseAction::Right, cx),
                    vec![RightSurface::Browser(third)]
                );
                assert_eq!(
                    shell.tabs_to_close(middle, TabCloseAction::Others, cx),
                    vec![RightSurface::Browser(first), RightSurface::Browser(third)]
                );
                assert_eq!(
                    shell.tabs_to_close(middle, TabCloseAction::This, cx),
                    vec![middle]
                );
                assert!(
                    shell
                        .tabs_to_close(RightSurface::Browser(first), TabCloseAction::Left, cx)
                        .is_empty()
                );
                assert!(
                    shell
                        .tabs_to_close(RightSurface::Browser(third), TabCloseAction::Right, cx)
                        .is_empty()
                );
                for tab in shell.tabs_to_close(middle, TabCloseAction::Right, cx) {
                    shell.close_right_surface(tab, window, cx);
                }
                shell.set_right_active(middle, cx);

                assert!(shell.close_active_surface(window, cx));
                assert_eq!(
                    shell.resolved_right_active(cx),
                    RightSurface::Browser(first)
                );

                assert!(shell.close_active_surface(window, cx));
                assert_eq!(shell.resolved_right_active(cx), RightSurface::Picker);
                assert!(!shell.right_pane_open(cx));

                assert!(!shell.close_active_surface(window, cx));

                shell.toggle_right_pane(cx);
                assert!(shell.right_pane_open(cx));
                assert!(!shell.close_active_surface(window, cx));
            })
            .unwrap();
    }

    #[gpui::test]
    fn lifecycle_actions_keep_pending_and_failed_file_saves_alive(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        for failed in [false, true] {
            window
                .update(cx, |shell, window, cx| {
                    window.activate_window();
                    let state = shell.state.clone();
                    let files = cx.new(|cx| {
                        let mut files = FilesSurface::new(
                            state,
                            "test".into(),
                            false,
                            1000,
                            13.0,
                            false,
                            false,
                            cx,
                        );
                        files.seed_pending_exit_test_document(failed);
                        files
                    });
                    shell.file_surfaces.insert(0, files);
                    shell
                        .file_surface_keys
                        .insert(("test".into(), "test".into(), "test.rs".into()), 0);
                })
                .unwrap();
            cx.update(|cx| cx.dispatch_action(&crate::app_menus::Quit));
            cx.run_until_parked();
            window
                .update(cx, |shell, _, cx| {
                    assert!(matches!(shell.pending_exit, Some(PendingExit::Quit)));
                    assert!(!shell.all_file_edits_flushed(cx));
                    shell.cancel_file_close(RightSurface::File(0), cx);
                    assert!(shell.pending_exit.is_none());
                })
                .unwrap();
            cx.update(|cx| cx.dispatch_action(&crate::app_menus::CloseWindow));
            cx.run_until_parked();
            window
                .update(cx, |shell, _, cx| {
                    assert!(matches!(shell.pending_exit, Some(PendingExit::CloseWindow)));
                    shell.apply_staged_update(PathBuf::from("must-not-install"), cx);
                    assert!(matches!(
                        shell.pending_exit,
                        Some(PendingExit::InstallUpdate(_))
                    ));
                    shell.cancel_file_close(RightSurface::File(0), cx);
                    assert!(shell.pending_exit.is_none());
                })
                .unwrap();
        }
    }
}

#[cfg(feature = "browser-fixture")]
impl Shell {
    pub fn fixture_focus_mounted(&self, window: &Window, cx: &App) -> bool {
        self.shortcut_focus.contains_focused(window, cx)
    }
    pub fn fixture_active_browser(
        &self,
        cx: &App,
    ) -> Option<(u64, Entity<crate::browser::BrowserSurface>)> {
        let RightSurface::Browser(id) = self.resolved_right_active(cx) else {
            return None;
        };
        self.browsers.get(&id).cloned().map(|browser| (id, browser))
    }
    pub fn fixture_open_browser(
        &mut self,
        url: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (u64, Entity<crate::browser::BrowserSurface>) {
        self.set_surfaces_open(true, cx);

        if f32::from(window.viewport_size().width) < 1200.0 {
            self.settings.sidebar_collapsed = true;
        }
        self.add_browser_surface(url, window, cx);
        (self.browser_seq, self.browsers[&self.browser_seq].clone())
    }
    pub fn fixture_select_browser(&mut self, id: u64, cx: &mut Context<Self>) {
        self.set_right_active(RightSurface::Browser(id), cx);
    }
    pub fn fixture_close_browser(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.close_right_surface(RightSurface::Browser(id), window, cx);
    }
    pub fn fixture_browser_menu(&mut self, open: bool, cx: &mut Context<Self>) {
        if open {
            self.right_plus.open(());
            cx.notify();
        } else {
            self.close_right_plus(cx);
        }
    }
    pub fn fixture_browser_menu_mounted(&self) -> bool {
        self.right_plus.get().is_some()
    }
    pub fn fixture_expand_browser(&mut self, cx: &mut Context<Self>) {
        self.toggle_right_pane_expand(cx);
    }
    pub fn fixture_blur_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.route = Route::Settings(SettingsSection::Harnesses);
        window.blur();
        cx.notify();
    }
    pub fn fixture_toggle_sidebar(&mut self, right: bool, cx: &mut Context<Self>) {
        if right {
            self.set_surfaces_open(!self.right_pane_open(cx), cx);
        } else {
            self.toggle_sidebar(cx);
        }
    }
    pub fn fixture_resize_browser(&mut self, width: f32, cx: &mut Context<Self>) {
        self.settings.right_pane_width = width;
        cx.notify();
    }
}

#[cfg(test)]
mod right_tab_mouse_regressions {
    use super::*;
    use gpui::{AppContext, TestAppContext, VisualTestContext};

    struct TabHost {
        shell: Entity<Shell>,
        _data_dir: tempfile::TempDir,
    }

    impl Render for TabHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.shell.update(cx, |shell, cx| {
                let tabs = shell.render_right_tab_strip(cx);
                shell.titlebar_drag_region(
                    "right-tab-test-titlebar",
                    div().w(px(400.)).h(px(40.)).child(tabs),
                    cx,
                )
            })
        }
    }

    fn setup(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
        });
        let (host, cx) = cx.add_window_view(|_, cx| {
            let shell = cx.new(|cx| {
                let state = cx.new(|_| AppState::new());
                let mut shell = Shell::new(
                    state,
                    EngineBootConfig {
                        data_dir: dir.path().into(),
                        ipc_port: 0,

                        default_harness: space_proto::HarnessId::Mock,
                    },
                    cx,
                );
                shell.active_chat = "parent".into();
                for id in ["first", "second"] {
                    shell.add_subagent_surface("parent".into(), id.into(), id.into(), false, cx);
                }
                shell
            });
            TabHost {
                shell,
                _data_dir: dir,
            }
        });
        let shell = host.read_with(cx, |host, _| host.shell.clone());
        cx.update(|window, cx| window.draw(cx).clear());
        (shell, cx)
    }

    #[gpui::test]
    fn update_banner_fires_during_continuous_state_changes(cx: &mut TestAppContext) {
        let (shell, cx) = setup(cx);
        shell.update(cx, |shell, cx| {
            shell.settings.notifications_enabled = false;
            shell.state.update(cx, |state, _| {
                state.harness_updates = vec![
                    serde_json::from_value(serde_json::json!({
                        "harness": "codex", "phase": "available", "latestVersion": "2.0.0",
                        "policy": "notify", "source": "unknown", "canApply": true
                    }))
                    .unwrap(),
                    serde_json::from_value(serde_json::json!({
                        "harness": "hermes", "phase": "available",
                        "policy": "notify", "source": "unknown", "canApply": true
                    }))
                    .unwrap(),
                ];
            });
        });
        for _ in 0..12 {
            shell.update(cx, |shell, cx| {
                shell.on_state_changed(&shell.state.clone(), cx)
            });
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(100));
        }
        cx.run_until_parked();
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.harness_update_seen.len(), 2);
            assert!(shell.harness_update_banner_task.is_none());
        });

        for phase in [
            space_proto::HarnessUpdatePhase::Checking,
            space_proto::HarnessUpdatePhase::Available,
        ] {
            shell.update(cx, |shell, cx| {
                shell
                    .state
                    .update(cx, |state, _| state.harness_updates[1].phase = phase);
                shell.on_state_changed(&shell.state.clone(), cx);
                assert!(shell.harness_update_banner_task.is_none());
            });
        }

        shell.update(cx, |shell, cx| {
            shell.state.update(cx, |state, _| {
                state.harness_updates[1].phase = space_proto::HarnessUpdatePhase::Current
            });
            shell.on_state_changed(&shell.state.clone(), cx);
            assert_eq!(shell.harness_update_seen.len(), 1);
            shell.state.update(cx, |state, _| {
                state.harness_updates[1].phase = space_proto::HarnessUpdatePhase::Available
            });
            shell.on_state_changed(&shell.state.clone(), cx);
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.harness_update_seen.len(), 2)
        });
    }

    #[gpui::test]
    fn subagent_close_press_does_not_start_parent_drag(cx: &mut TestAppContext) {
        let (shell, cx) = setup(cx);
        let start = cx.debug_bounds("right-surface-close-0").unwrap().center();
        let end = start + gpui::point(px(6.), px(0.));
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), gpui::Modifiers::default());
        cx.update(|_, cx| assert!(!cx.has_active_drag(), "close press started a tab drag"));
        cx.simulate_mouse_up(end, MouseButton::Left, gpui::Modifiers::default());
        shell.read_with(cx, |shell, cx| {
            assert!(!shell.subagent_tabs.contains_key(&1));
            assert!(shell.subagent_tabs.contains_key(&2));
            assert_eq!(shell.resolved_right_active(cx), RightSurface::Subagent(2));
        });
    }

    #[gpui::test]
    fn right_tab_close_sits_at_the_trailing_edge(cx: &mut TestAppContext) {
        let (_shell, cx) = setup(cx);
        let tab = cx.debug_bounds("right-surface-tab-0").unwrap();
        let close = cx.debug_bounds("right-surface-close-0").unwrap();
        assert!(
            close.left() > tab.center().x,
            "close is not after the title"
        );
        assert_eq!(close.right(), tab.right() - px(4.));
    }

    #[gpui::test]
    fn tab_strip_scrolls_over_chips_inside_titlebar(cx: &mut TestAppContext) {
        let (shell, cx) = setup(cx);
        shell.update(cx, |shell, cx| {
            for id in ["third", "fourth", "fifth", "sixth"] {
                shell.add_subagent_surface("parent".into(), id.into(), id.into(), false, cx);
            }
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let start = cx.debug_bounds("right-surface-tab-0").unwrap().center();
        cx.update(|window, cx| {
            window.dispatch_event(
                gpui::PlatformInput::ScrollWheel(gpui::ScrollWheelEvent {
                    position: start,
                    delta: gpui::ScrollDelta::Pixels(gpui::point(px(-100.), px(0.))),
                    modifiers: gpui::Modifiers::default(),
                    touch_phase: gpui::TouchPhase::Moved,
                }),
                cx,
            );
        });
        shell.read_with(cx, |shell, _| {
            assert!(
                shell.right_tab_scroll.offset().x < px(0.),
                "tab strip did not scroll"
            );
        });
    }

    #[gpui::test]
    fn subagent_tab_body_still_selects_drags_and_middle_closes(cx: &mut TestAppContext) {
        let (shell, cx) = setup(cx);
        let start = cx.debug_bounds("right-surface-tab-0").unwrap().center();
        cx.simulate_click(start, gpui::Modifiers::default());
        shell.read_with(cx, |shell, cx| {
            assert_eq!(shell.resolved_right_active(cx), RightSurface::Subagent(1));
        });
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_move(
            start + gpui::point(px(8.), px(0.)),
            Some(MouseButton::Left),
            gpui::Modifiers::default(),
        );
        cx.update(|_, cx| assert!(cx.has_active_drag(), "tab drag did not start"));
        cx.simulate_mouse_up(start, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_down(start, MouseButton::Middle, gpui::Modifiers::default());
        cx.simulate_mouse_up(start, MouseButton::Middle, gpui::Modifiers::default());
        shell.read_with(cx, |shell, _| {
            assert!(!shell.subagent_tabs.contains_key(&1));
            assert!(shell.subagent_tabs.contains_key(&2));
        });
    }

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn subagent_tab_click_jitter_selects_without_starting_a_drag(cx: &mut TestAppContext) {
        let (shell, cx) = setup(cx);
        let start = cx.debug_bounds("right-surface-tab-0").unwrap().center();

        let end = start + gpui::point(px(3.), px(0.));

        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::default());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), gpui::Modifiers::default());
        cx.update(|_, cx| {
            assert!(
                !cx.has_active_drag(),
                "ordinary Windows click jitter started a tab drag"
            )
        });
        cx.simulate_mouse_up(end, MouseButton::Left, gpui::Modifiers::default());

        shell.read_with(cx, |shell, cx| {
            assert_eq!(shell.resolved_right_active(cx), RightSurface::Subagent(1));
        });
    }

    #[gpui::test]
    fn surface_tab_drag_reorders_the_strip(cx: &mut TestAppContext) {
        let (shell, cx) = setup(cx);
        let from = cx.debug_bounds("right-surface-tab-0").unwrap().center();
        let to = cx.debug_bounds("right-surface-tab-1").unwrap().center();

        cx.simulate_mouse_down(from, MouseButton::Left, gpui::Modifiers::default());

        cx.simulate_mouse_move(to, Some(MouseButton::Left), gpui::Modifiers::default());
        cx.update(|_, cx| {
            assert!(cx.has_active_drag(), "surface tab drag never started");
        });
        cx.simulate_mouse_move(to, Some(MouseButton::Left), gpui::Modifiers::default());
        cx.simulate_mouse_up(to, MouseButton::Left, gpui::Modifiers::default());

        shell.read_with(cx, |shell, cx| {
            let key = shell.panel_key(cx);
            let tabs = shell.right_tabs.get(&key).expect("panel has surface tabs");
            assert_eq!(
                tabs,
                &vec![RightSurface::Subagent(2), RightSurface::Subagent(1)],
                "tab drag did not reorder the strip"
            );
        });
    }
}

#[cfg(test)]
mod shortcut_focus_regressions {
    use super::*;
    use gpui::{AppContext, TestAppContext};

    struct ShortcutHost {
        root: FocusHandle,
        unfocused: FocusHandle,
        editor: FocusHandle,
        show_editor: bool,
        jumps: usize,
    }

    impl Render for ShortcutHost {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let root = self.root.clone();
            let unfocused = self.unfocused.clone();
            let preferred = self.editor.clone();
            window.defer(cx, move |window, cx| {
                restore_mounted_focus(&root, &preferred, &unfocused, window, cx);
            });
            div()
                .size_full()
                .track_focus(&self.root)
                .child(div().track_focus(&self.unfocused))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        this.show_editor = event.position.x < px(100.0);
                        if event.position.x < px(200.0) {
                            window.focus(&this.editor, cx);
                        } else {
                            window.blur();
                        }
                        cx.notify();
                    }),
                )
                .on_action(cx.listener(|this, _: &JumpSession, _, _| this.jumps += 1))
                .when(self.show_editor, |el| {
                    el.child(div().track_focus(&self.editor))
                })
        }
    }

    #[gpui::test]
    fn explicit_blur_does_not_refocus_a_mounted_input(cx: &mut TestAppContext) {
        let host = cx.add_window(|_, cx| ShortcutHost {
            root: cx.focus_handle(),
            unfocused: cx.focus_handle(),
            editor: cx.focus_handle(),
            show_editor: true,
            jumps: 0,
        });
        cx.run_until_parked();
        cx.update_window(host.into(), |_, window, cx| window.draw(cx).clear())
            .unwrap();
        host.update(cx, |host, window, cx| {
            window.focus(&host.editor, cx);
            window.blur();
            restore_mounted_focus(&host.root, &host.editor, &host.unfocused, window, cx);
            assert!(host.unfocused.is_focused(window));

            restore_mounted_focus(&host.root, &host.editor, &host.unfocused, window, cx);
            assert!(host.unfocused.is_focused(window));
        })
        .unwrap();
    }

    #[gpui::test]
    fn shortcuts_recover_from_retained_editor_focus(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.bind_keys([KeyBinding::new(
                &platform_combo("mod-2"),
                JumpSession(1),
                None,
            )]);
        });
        let host = cx.add_window(|_, cx| ShortcutHost {
            root: cx.focus_handle(),
            unfocused: cx.focus_handle(),
            editor: cx.focus_handle(),
            show_editor: true,
            jumps: 0,
        });
        for show_editor in [true, false, true, false] {
            host.update(cx, |host, window, cx| {
                host.show_editor = show_editor;

                window.focus(&host.editor, cx);
                cx.notify();
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(host.into(), |_, window, cx| window.draw(cx).clear())
                .unwrap();
            host.update(cx, |host, window, cx| {
                restore_mounted_focus(&host.root, &host.editor, &host.unfocused, window, cx);
                assert!(host.root.contains_focused(window, cx));
                assert_eq!(host.editor.is_focused(window), show_editor);
            })
            .unwrap();
            cx.simulate_keystrokes(host.into(), &platform_combo("mod-2"));
        }
        host.update(cx, |host, window, cx| {
            assert_eq!(host.jumps, 4);
            window.blur();
            restore_mounted_focus(&host.root, &host.editor, &host.unfocused, window, cx);
            assert!(host.unfocused.is_focused(window));
        })
        .unwrap();
    }

    #[gpui::test]
    fn shortcuts_work_after_mouse_focus_changes(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.bind_keys([KeyBinding::new(
                &platform_combo("mod-2"),
                JumpSession(1),
                None,
            )]);
        });
        let host = cx.add_window(|_, cx| ShortcutHost {
            root: cx.focus_handle(),
            unfocused: cx.focus_handle(),
            editor: cx.focus_handle(),
            show_editor: true,
            jumps: 0,
        });
        for (index, x) in [50.0, 150.0, 250.0, 50.0, 150.0, 250.0]
            .into_iter()
            .enumerate()
        {
            cx.update_window(host.into(), |_, window, cx| {
                window.draw(cx).clear();
                window.dispatch_event(
                    gpui::PlatformInput::MouseDown(MouseDownEvent {
                        position: gpui::point(px(x), px(20.0)),
                        button: MouseButton::Left,
                        modifiers: gpui::Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    }),
                    cx,
                );
            })
            .unwrap();

            cx.simulate_keystrokes(host.into(), &platform_combo("mod-2"));
            host.update(cx, |host, window, cx| {
                assert_eq!(
                    host.jumps,
                    index + 1,
                    "shortcut failed after mouse click at {x}"
                );
                assert!(host.root.contains_focused(window, cx));
                assert_eq!(host.editor.is_focused(window), x < 100.0);
            })
            .unwrap();
        }
    }
}

#[cfg(feature = "appshots-fixture")]
impl Shell {
    pub fn fixture_appshots_settings(&mut self, open: bool, cx: &mut Context<Self>) {
        if open {
            self.open_settings(SettingsSection::Appshots, cx);
        } else {
            self.close_settings(cx);
        }
    }
    pub fn fixture_appshots_composer(&self) -> Entity<Composer> {
        self.composer.clone()
    }
    pub fn fixture_appshots_sidebar(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        self.settings.sidebar_collapsed = collapsed;
        cx.notify();
    }
    pub fn fixture_appshots_transcript_start(&self, cx: &mut Context<Self>) {
        self.transcript
            .update(cx, |t, cx| t.fixture_appshots_start(cx));
    }
    pub fn fixture_transcript(&self) -> Entity<crate::transcript::Transcript> {
        self.transcript.clone()
    }

    pub fn fixture_open_chat(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        self.open_chat(chat_id.to_owned(), cx);
    }

    pub fn fixture_open_side_chat(&mut self, chat_id: &str, cx: &mut Context<Self>) {
        self.open_child_chat_tab(chat_id, cx);
    }

    pub fn fixture_fork_chat(&mut self, cx: &mut Context<Self>) {
        self.create_side_chat(cx);
    }
    pub fn fixture_open_browser(
        &mut self,
        url: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_surfaces_open(true, cx);
        self.add_browser_surface(Some(url), window, cx);
    }
}

#[cfg(test)]
mod settings_modal_regressions {
    use super::*;
    use gpui::{AppContext, TestAppContext};

    struct FocusHost {
        background: FocusHandle,
        start: FocusHandle,
        first: FocusHandle,
        last: FocusHandle,
        end: FocusHandle,
    }

    impl Render for FocusHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .child(
                    div()
                        .id("background")
                        .track_focus(&self.background)
                        .tab_index(0),
                )
                .child(
                    div()
                        .id("modal")
                        .track_focus(&self.start)
                        .tab_group()
                        .tab_stop(false)
                        .child(div().id("first").track_focus(&self.first).tab_index(0))
                        .child(div().id("last").track_focus(&self.last).tab_index(0))
                        .child(
                            div()
                                .id("end")
                                .track_focus(&self.end)
                                .tab_index(0)
                                .tab_stop(false),
                        ),
                )
        }
    }

    #[gpui::test]
    fn settings_tab_wraps_in_both_directions_without_entering_workspace(cx: &mut TestAppContext) {
        let host = cx.add_window(|_, cx| FocusHost {
            background: cx.focus_handle().tab_stop(true),
            start: cx.focus_handle(),
            first: cx.focus_handle().tab_stop(true),
            last: cx.focus_handle().tab_stop(true),
            end: cx.focus_handle(),
        });
        cx.update_window(host.into(), |_, window, cx| window.draw(cx).clear())
            .unwrap();
        host.update(cx, |host, window, cx| {
            window.focus(&host.start, cx);
            assert!(!host.first.is_focused(window));
            assert!(!host.last.is_focused(window));
            move_settings_focus(&host.start, &host.end, false, window, cx);
            assert!(host.first.is_focused(window));
            for reverse in [false, false, true, true, true, false] {
                let was_first = host.first.is_focused(window);
                move_settings_focus(&host.start, &host.end, reverse, window, cx);
                assert!(host.start.contains_focused(window, cx));
                assert_eq!(host.last.is_focused(window), was_first);
                assert!(!host.background.is_focused(window));
            }
        })
        .unwrap();
    }

    #[gpui::test]
    fn settings_visits_preserve_conversation_and_navigation_history(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            settings::init(settings::UiSettings::default(), dir.path(), cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
        });
        let window = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Shell::new(
                state,
                EngineBootConfig {
                    data_dir: dir.path().into(),
                    ipc_port: 0,

                    default_harness: space_proto::HarnessId::Mock,
                },
                cx,
            )
        });
        window
            .update(cx, |shell, _, cx| {
                shell.open_settings(SettingsSection::Harnesses, cx);
                assert_eq!(shell.route, Route::Settings(SettingsSection::Harnesses));
                shell.close_settings(cx);
                let history = shell.nav.current().clone();
                let selected = shell.state.read(cx).selected_chat.clone();
                for section in SettingsSection::ALL {
                    shell.open_settings(section, cx);
                    assert_eq!(shell.route, Route::Settings(section.canonical()));
                    assert_eq!(shell.nav.current().clone(), history);
                    assert_eq!(shell.state.read(cx).selected_chat, selected);
                    shell.toggle_settings(cx);
                    assert_eq!(shell.route, Route::Chat);
                    assert!(!shell.settings_focus_pending);
                    shell.toggle_settings(cx);
                    assert_eq!(shell.route, Route::Settings(section.reopenable()));
                }
                shell.open_settings(SettingsSection::Agents, cx);
                assert_eq!(shell.route, Route::Settings(SettingsSection::Harnesses));
                shell.close_settings(cx);
                assert_eq!(shell.route, Route::Chat);
                assert_eq!(shell.nav.current().clone(), history);
                assert!(shell.settings_restore_pending);
                shell.open_pull_requests(cx);
                shell.open_settings(SettingsSection::General, cx);
                shell.close_settings(cx);
                assert_eq!(shell.route, Route::PullRequests);
                assert_eq!(shell.nav.current(), &NavEntry::PullRequests);
            })
            .unwrap();
    }

    fn init_settings_test(
        saved: settings::UiSettings,
        dir: &std::path::Path,
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            settings::init(saved, dir, cx);
            crate::history::init(
                Default::default(),
                Default::default(),
                Default::default(),
                Default::default(),
                cx,
            );
            gpui_base::init(cx);
            cx.set_global(Theme::default());
            crate::app_menus::init(cx);
        });
    }

    fn test_shell(dir: &std::path::Path, cx: &mut Context<Shell>) -> Shell {
        let state = cx.new(|_| AppState::new());
        Shell::new(
            state,
            EngineBootConfig {
                data_dir: dir.into(),
                ipc_port: 0,

                default_harness: space_proto::HarnessId::Mock,
            },
            cx,
        )
    }

    #[test]
    fn remembered_sections_reopen_only_where_the_nav_can_show_them() {
        assert_eq!(
            SettingsSection::Shortcuts.reopenable(),
            SettingsSection::Shortcuts
        );

        assert_eq!(
            SettingsSection::Agents.reopenable(),
            SettingsSection::Harnesses
        );

        assert_eq!(
            SettingsSection::Appshots.reopenable(),
            if crate::appshots::is_desktop() {
                SettingsSection::Appshots
            } else {
                SettingsSection::General
            }
        );
        for section in SettingsSection::ALL {
            assert!(section.reopenable().visible_in_nav(), "{section:?}");
            assert_eq!(SettingsSection::from_slug(section.slug()), Some(section));
        }
    }

    #[test]
    fn open_route_names_a_section_or_reopens_the_remembered_one() {
        let remembered = SettingsSection::Notifications;
        assert_eq!(
            settings_open_route("settings", remembered),
            Some(SettingsSection::Notifications)
        );
        assert_eq!(
            settings_open_route("settings", SettingsSection::Agents),
            Some(SettingsSection::Harnesses)
        );
        for (route, section) in [
            ("settings/profile", SettingsSection::Profile),
            ("settings/providers", SettingsSection::Harnesses),
            ("settings/agents", SettingsSection::Harnesses),
            ("settings/harnesses", SettingsSection::Harnesses),
            ("settings/general", SettingsSection::General),
            ("settings/voice", SettingsSection::Voice),
            ("settings/conversations", SettingsSection::General),
            ("settings/files", SettingsSection::Files),
            ("settings/appshots", SettingsSection::Appshots),
            ("settings/archived", SettingsSection::Archived),
        ] {
            assert_eq!(
                settings_open_route(route, remembered),
                Some(section),
                "{route}"
            );
        }
        assert_eq!(settings_open_route("settings/payments", remembered), None);
        assert_eq!(settings_open_route("new", remembered), None);
    }

    #[gpui::test]
    fn navigation_shortcuts_work_from_settings(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        init_settings_test(settings::UiSettings::default(), dir.path(), cx);
        let keymap = KeymapConfig::default();
        cx.update(|cx| apply_keymap(cx, &keymap, ComposerSendBehavior::default()));
        let window = cx.add_window(|_, cx| {
            let mut shell = test_shell(dir.path(), cx);
            shell.settings.sidebar_organization = SidebarOrganization::InOneList;
            shell.state.update(cx, |state, _| {
                state.workspace_scope = Some(WorkspaceScope::Local);
                state.local_device_id = Some("local".into());
                state.chats = ["older", "newer"]
                    .into_iter()
                    .enumerate()
                    .map(|(ix, id)| {
                        serde_json::from_value(serde_json::json!({
                            "id": id, "title": id, "deviceId": "local", "archived": false,
                            "createdAt": Utc::now() - chrono::Duration::minutes(10 - ix as i64),
                        }))
                        .unwrap()
                    })
                    .collect();
                state.selected_chat = Some("older".into());
            });
            shell
        });
        let mut press = |combo: &str| {
            window
                .update(cx, |shell, _, cx| {
                    shell.open_settings(SettingsSection::Shortcuts, cx)
                })
                .unwrap();
            cx.run_until_parked();
            cx.simulate_keystrokes(window.into(), &platform_combo(combo));
            window
                .read_with(cx, |shell, cx| {
                    (shell.route, shell.state.read(cx).selected_chat.clone())
                })
                .unwrap()
        };
        assert_eq!(
            press(keymap.get(ShortcutId::JumpSession(0))),
            (Route::Chat, Some("newer".into()))
        );
        assert_eq!(
            press(&keymap.next_session),
            (Route::Chat, Some("older".into()))
        );
        assert_eq!(
            press(&keymap.prev_session),
            (Route::Chat, Some("newer".into()))
        );
        assert_eq!(press(&keymap.new_session), (Route::Chat, None));
    }

    #[gpui::test]
    fn azerty_jumps_from_the_key_appkit_reads_as_cmd_1(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        init_settings_test(settings::UiSettings::default(), dir.path(), cx);
        let window = cx.add_window(|_, cx| {
            let mut shell = test_shell(dir.path(), cx);
            shell.settings.sidebar_organization = SidebarOrganization::InOneList;
            shell.state.update(cx, |state, _| {
                state.workspace_scope = Some(WorkspaceScope::Local);
                state.local_device_id = Some("local".into());
                state.chats = ["older", "newer"]
                    .into_iter()
                    .enumerate()
                    .map(|(ix, id)| {
                        serde_json::from_value(serde_json::json!({
                            "id": id, "title": id, "deviceId": "local", "archived": false,
                            "createdAt": Utc::now() - chrono::Duration::minutes(10 - ix as i64),
                        }))
                        .unwrap()
                    })
                    .collect();
                state.selected_chat = Some("older".into());
            });
            shell
        });

        cx.run_until_parked();
        cx.update(|cx| localize_key_bindings(cx, &settings::azerty_key_equivalents()));
        let mut press = |combo: &str| {
            cx.simulate_keystrokes(window.into(), &platform_combo(combo));
            window
                .read_with(cx, |shell, cx| shell.state.read(cx).selected_chat.clone())
                .unwrap()
        };
        assert_eq!(press("mod-1"), Some("older".into()));
        assert_eq!(press("mod-&"), Some("newer".into()));
    }

    #[gpui::test]
    fn azerty_keymap_moves_only_relocated_keys(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        init_settings_test(settings::UiSettings::default(), dir.path(), cx);
        let keymap = KeymapConfig::default();
        cx.update(|cx| apply_keymap(cx, &keymap, ComposerSendBehavior::default()));
        let azerty = settings::azerty_key_equivalents();
        let sources = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                cx.key_bindings()
                    .borrow()
                    .bindings()
                    .map(|binding| {
                        let keys = binding
                            .keystrokes()
                            .iter()
                            .map(|keystroke| keystroke.inner().unparse())
                            .collect::<Vec<_>>()
                            .join(" ");
                        (binding.action().name(), keys)
                    })
                    .collect::<Vec<_>>()
            })
        };
        let before = sources(cx);
        cx.update(|cx| localize_key_bindings(cx, &azerty));
        let after = sources(cx);
        assert_eq!(before.len(), after.len());
        for ((action, us), (localized_action, localized)) in before.iter().zip(&after) {
            assert_eq!(action, localized_action, "binding order must hold");
            let expected = us
                .split(' ')
                .map(|keystroke| settings::localize_combo(keystroke, &azerty))
                .collect::<Vec<_>>()
                .join(" ");
            assert_eq!(localized, &expected, "{action}");
        }
        let bound = |action: &str| {
            after
                .iter()
                .filter(|(name, _)| *name == action)
                .map(|(_, keys)| keys.as_str())
                .collect::<Vec<_>>()
        };
        let primary = platform_combo("mod");

        let jumps = bound(JumpSession(0).name());
        assert!(jumps.contains(&format!("{primary}-&").as_str()));
        assert!(!jumps.contains(&format!("{primary}-1").as_str()));
        assert!(bound(OpenModelPicker.name()).contains(&format!("{primary}-:").as_str()));
        assert!(bound(crate::browser::Back.name()).contains(&format!("{primary}-^").as_str()));
        assert!(bound(ToggleSidebar.name()).contains(&format!("{primary}-b").as_str()));
    }

    #[gpui::test]
    fn settings_reopen_where_they_were_left(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        init_settings_test(settings::UiSettings::default(), dir.path(), cx);
        let window = cx.add_window(|_, cx| test_shell(dir.path(), cx));
        window
            .update(cx, |shell, _, cx| {
                shell.toggle_settings(cx);
                assert_eq!(shell.route, Route::Settings(SettingsSection::General));

                shell.open_settings(SettingsSection::Shortcuts, cx);
                assert_eq!(shell.settings.settings_section, SettingsSection::Shortcuts);
                assert_eq!(
                    settings::current(cx).settings_section,
                    SettingsSection::Shortcuts
                );
                shell.toggle_settings(cx);
                assert_eq!(shell.route, Route::Chat);

                shell.toggle_settings(cx);
                assert_eq!(shell.route, Route::Settings(SettingsSection::Shortcuts));
                shell.close_settings(cx);

                shell.open_last_settings(cx);
                assert_eq!(shell.route, Route::Settings(SettingsSection::Shortcuts));
                shell.close_settings(cx);

                shell.open_settings(SettingsSection::Appearance, cx);
                assert_eq!(shell.route, Route::Settings(SettingsSection::Appearance));
                shell.close_settings(cx);
                shell.toggle_settings(cx);
                assert_eq!(shell.route, Route::Settings(SettingsSection::Appearance));
                shell.close_settings(cx);

                shell.open_settings(SettingsSection::Agents, cx);
                assert_eq!(shell.settings.settings_section, SettingsSection::Harnesses);
                shell.close_settings(cx);
                shell.toggle_settings(cx);
                assert_eq!(shell.route, Route::Settings(SettingsSection::Harnesses));
                settings::flush(cx);
            })
            .unwrap();

        assert_eq!(
            settings::UiSettings::load(dir.path()).settings_section,
            SettingsSection::Harnesses
        );
    }

    #[gpui::test]
    fn unknown_or_hidden_remembered_sections_reopen_general(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            settings::UiSettings::path(dir.path()),
            r#"{"sidebarWidth": 300, "settingsSection": "billing"}"#,
        )
        .unwrap();
        let saved = settings::UiSettings::load(dir.path());
        assert_eq!(saved.sidebar_width, 300.0);
        init_settings_test(saved, dir.path(), cx);
        let window = cx.add_window(|_, cx| test_shell(dir.path(), cx));
        window
            .update(cx, |shell, _, cx| {
                shell.toggle_settings(cx);
                assert_eq!(shell.route, Route::Settings(SettingsSection::General));
                shell.close_settings(cx);

                shell.settings.settings_section = SettingsSection::Appshots;
                shell.toggle_settings(cx);
                assert_eq!(
                    shell.route,
                    Route::Settings(SettingsSection::Appshots.reopenable())
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_dragged_session_leaves_the_sidebar_and_drops_as_a_chat_mention(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        init_settings_test(settings::UiSettings::default(), dir.path(), cx);
        let (shell, cx) = cx.add_window_view(|_, cx| test_shell(dir.path(), cx));
        cx.simulate_resize(gpui::size(px(1200.0), px(800.0)));
        shell.update(cx, |shell, cx| {
            shell.debug_gate = Some(GatePhase::Ready);
            shell.splash = SplashPhase::Gone;
            shell.reduced_motion = true;
            shell.settings.sidebar_organization = SidebarOrganization::InOneList;
            shell.state.update(cx, |state, _| {
                state.workspace_scope = Some(WorkspaceScope::Local);
                state.local_device_id = Some("local".into());
                state.chats = ["older", "newer"]
                    .into_iter()
                    .enumerate()
                    .map(|(ix, id)| {
                        serde_json::from_value(serde_json::json!({
                            "id": id, "title": format!("Chat {id}"), "deviceId": "local",
                            "archived": false,
                            "createdAt": Utc::now() - chrono::Duration::minutes(10 - ix as i64),
                        }))
                        .unwrap()
                    })
                    .collect();
                state.selected_chat = Some("newer".into());
            });
            shell.active_chat = "newer".into();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let row = cx.debug_bounds("chat-older").expect("sidebar row");
        let from = row.center();
        cx.simulate_mouse_down(from, MouseButton::Left, gpui::Modifiers::default());

        for step in 1..=6 {
            let x = from.x + px(4.0 + 120.0 * step as f32);
            cx.simulate_mouse_move(
                gpui::point(x, from.y + px(40.0)),
                Some(MouseButton::Left),
                gpui::Modifiers::default(),
            );
            cx.update(|window, cx| window.draw(cx).clear());
        }

        let sidebar_width = shell.read_with(cx, |shell, _| shell.settings.sidebar_width);
        shell.read_with(cx, |shell, _| {
            let transfer = shell
                .sidebar_session_transfer
                .as_ref()
                .expect("still dragging");
            let left = transfer.slide_x.to;
            let expected = f32::from(transfer.pointer.x - transfer.cursor_offset.x);
            assert!(
                left > sidebar_width,
                "outside the sidebar the row follows the pointer"
            );
            assert!((left - expected).abs() < 0.5);
        });
        let drop = gpui::point(from.x + px(724.0), from.y + px(40.0));
        cx.simulate_mouse_up(drop, MouseButton::Left, gpui::Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        shell.read_with(cx, |shell, cx| {
            let text = shell.composer.read(cx).input.read(cx).text().to_owned();
            assert!(
                text.contains("[Chat older](space-chat:older)"),
                "the drop mentions the chat: {text:?}"
            );
            assert!(shell.sidebar_session_transfer.is_none());
        });
    }

    #[gpui::test]
    fn voice_stage_opens_over_settings(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        init_settings_test(settings::UiSettings::default(), dir.path(), cx);
        let (shell, cx) = cx.add_window_view(|_, cx| test_shell(dir.path(), cx));
        shell.update(cx, |shell, cx| {
            shell.debug_gate = Some(GatePhase::Ready);
            shell.reduced_motion = true;
            shell.open_settings(SettingsSection::Voice, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("voice-stage").is_none());

        shell.update(cx, |shell, cx| {
            shell.voice.update(cx, |voice, _| {
                voice.phase = space_proto::voice::VoicePhase::Active
            });
            shell.set_voice_stage_open(true, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let stage = cx
            .debug_bounds("voice-stage")
            .expect("stage renders in Settings");
        shell.read_with(cx, |shell, cx| {
            assert!(matches!(shell.route, Route::Settings(_)));
            assert!(shell.voice.read(cx).stage_open);

            assert_eq!(f32::from(stage.origin.x), shell.settings.sidebar_width);
        });
    }

    #[gpui::test]
    fn escape_closes_what_is_open_inside_settings_before_settings(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        init_settings_test(settings::UiSettings::default(), dir.path(), cx);
        let (shell, cx) = cx.add_window_view(|_, cx| test_shell(dir.path(), cx));
        shell.update(cx, |shell, cx| {
            shell.debug_gate = Some(GatePhase::Ready);
            shell.open_settings(SettingsSection::Archived, cx)
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());

        let archived = shell.read_with(cx, |shell, _| shell.archived_page.clone().unwrap());
        archived.update(cx, |page, cx| page.open_delete_all_confirm(cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_keystrokes("escape");
        assert!(!archived.update(cx, |page, cx| page.dismiss_on_escape(cx)));
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.route, Route::Settings(SettingsSection::Archived));
        });

        shell.update(cx, |shell, cx| {
            shell.user_menu.open(());
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_keystrokes("escape");
        shell.read_with(cx, |shell, _| {
            assert!(!shell.user_menu.is_open());
            assert_eq!(shell.route, Route::Settings(SettingsSection::Archived));
        });

        shell.update(cx, |shell, cx| {
            shell.user_menu = popover::Popup::default();
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());

        cx.simulate_keystrokes("escape");
        shell.read_with(cx, |shell, _| {
            assert_eq!(shell.route, Route::Chat);
            assert_eq!(shell.settings.settings_section, SettingsSection::Archived);
        });
    }

    #[gpui::test]
    fn the_sidebar_tone_ends_at_the_hairline(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        init_settings_test(settings::UiSettings::default(), dir.path(), cx);
        let window = cx.add_window(|_, cx| test_shell(dir.path(), cx));
        window
            .update(cx, |_, window, cx| {
                let border = Theme::default().border;
                assert!(
                    Shell::sidebar_tone(0.0, border, window).is_none(),
                    "a closed sidebar paints nothing at the window's edge"
                );
                assert!(
                    Shell::sidebar_tone(0.5, border, window).is_none(),
                    "sub-hairline widths paint nothing either"
                );
                assert!(Shell::sidebar_tone(1.0, border, window).is_some());
            })
            .unwrap();
    }

    #[gpui::test]
    fn the_sidebar_closing_off_chat_keeps_its_slot(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        init_settings_test(settings::UiSettings::default(), dir.path(), cx);
        let (shell, cx) = cx.add_window_view(|_, cx| test_shell(dir.path(), cx));
        shell.update(cx, |shell, cx| {
            shell.debug_gate = Some(GatePhase::Ready);
            shell.open_pull_requests(cx);
            assert!(matches!(shell.route, Route::PullRequests));
            shell.settings.sidebar_width = 360.0;
            assert!(
                shell.sidebar_now() > 350.0,
                "the sidebar paints open off Chat"
            );
            shell.toggle_sidebar(cx);
            assert!(shell.settings.sidebar_collapsed);
            let tween = shell.sidebar_tween.expect("a close tween");
            assert_eq!(tween.to, 0.0);
            assert!(
                shell.sidebar_now() > 0.5,
                "the close eases, it does not snap shut"
            );
            shell.render_time = Some(tween.started + tween.duration);
            assert_eq!(shell.sidebar_now(), 0.0, "the close lands exactly at zero");
            assert!(
                !shell.horizontal_fit().sidebar,
                "the slot frees once the close lands"
            );
            shell.render_time = None;
        });
    }

    #[gpui::test]
    fn settings_back_uses_equal_gutters_over_a_full_titlebar_drag_region(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        init_settings_test(settings::UiSettings::default(), dir.path(), cx);
        let (shell, cx) = cx.add_window_view(|_, cx| test_shell(dir.path(), cx));
        shell.update(cx, |shell, cx| {
            shell.debug_gate = Some(GatePhase::Ready);
            shell.open_settings(SettingsSection::General, cx)
        });
        cx.run_until_parked();
        cx.simulate_resize(gpui::size(px(1400.0), px(900.0)));
        cx.update(|window, cx| window.draw(cx).clear());

        let sidebar_width = shell.read_with(cx, |shell, _| shell.settings.sidebar_width);
        let back = cx
            .debug_bounds("settings-back")
            .expect("the Back button renders");
        let drag = cx
            .debug_bounds("settings-titlebar")
            .expect("the settings drag strip renders");
        let back_left = f32::from(back.origin.x);
        let back_top = f32::from(back.origin.y);

        let page_left = f32::from(drag.origin.x);
        let page_top = f32::from(drag.origin.y);
        if cfg!(target_os = "macos") {
            assert!(
                back_top >= Theme::TITLEBAR_HEIGHT - 0.5,
                "macOS keeps Back below the traffic lights: {back:?}"
            );
            assert!(
                (f32::from(drag.size.height) - Theme::TITLEBAR_HEIGHT).abs() < 0.5,
                "macOS keeps the full titlebar draggable: {drag:?}"
            );
        } else {
            assert!(
                (back_left - page_left - Theme::SPACE_SM).abs() < 0.5,
                "Back uses the sidebar's left gutter: {back:?}"
            );
            assert!(
                (back_top - page_top - Theme::SPACE_SM).abs() < 0.5,
                "Back uses the same top gutter: {back:?}"
            );
            assert!(
                f32::from(back.size.height) >= 31.5,
                "Back keeps its full control height: {back:?}"
            );
            let back_right = back_left + f32::from(back.size.width);
            assert!(
                (sidebar_width - back_right - Theme::SPACE_SM).abs() < 0.5,
                "Back uses the sidebar's right gutter: {back:?}"
            );
            assert!(
                f32::from(drag.origin.x) <= 0.5
                    && f32::from(drag.origin.x) + f32::from(drag.size.width) >= back_right,
                "the drag surface spans the full titlebar behind Back: back {back:?} drag {drag:?}"
            );
            assert!(
                f32::from(drag.size.height) >= Theme::TITLEBAR_HEIGHT - 0.5,
                "the full titlebar remains draggable: {drag:?}"
            );
        }

        let search = cx
            .debug_bounds("settings-search")
            .expect("the settings search renders");
        assert!(
            (f32::from(search.origin.y)
                - f32::from(back.origin.y)
                - f32::from(back.size.height)
                - Theme::SPACE_SM)
                .abs()
                < 0.5,
            "Search keeps the same SPACE_SM gap below Back: back {back:?} search {search:?}"
        );

        let center = back.center();
        cx.simulate_mouse_down(center, MouseButton::Left, gpui::Modifiers::default());
        shell.read_with(cx, |shell, _| {
            assert!(
                !shell.titlebar_should_move,
                "pressing Back must not arm a window move"
            );
        });
        cx.simulate_mouse_up(center, MouseButton::Left, gpui::Modifiers::default());
    }
}

#[cfg(feature = "pull-request-fixture")]
impl Shell {
    pub fn fixture_pull_request_detail(
        &self,
    ) -> Option<Entity<crate::pull_request_detail::PullRequestDetailPage>> {
        self.active_pull_request_page()
    }

    pub fn fixture_pull_request_pane_width(&mut self, width: f32, cx: &mut Context<Self>) {
        self.settings.pull_request_pane_width = width;
        self.pull_request_pane.tween = None;
        cx.notify();
    }

    pub fn fixture_toggle_pull_request_pane_expand(&mut self, cx: &mut Context<Self>) {
        self.toggle_pull_request_pane_expand(cx);
        self.pull_request_pane.tween = None;
    }

    pub fn fixture_pull_request_settings(&mut self, open: bool, cx: &mut Context<Self>) {
        if open {
            self.open_settings(SettingsSection::General, cx);
        } else {
            self.close_settings(cx);
        }
    }
}
