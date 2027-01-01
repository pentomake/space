mod compact;

use crate::roll_text::{roll_text, rolling};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable as _, KeyDownEvent, SharedString,
    Subscription, Task, Window, div, prelude::*, px,
};

use space_engine::registry::{HarnessDescriptor, TitleSettings};
use space_proto::{
    AccessMode, ChatConfig, FolderListing, HarnessId, Model, ReasoningLevel, RepoRef, SandboxLevel,
    Space,
};
use space_rpc::methods;

const MAX_REF_ROWS: usize = 300;

const FOOTER_CHIP_RADIUS: f32 = 6.0;

fn workspace_footer_row() -> gpui::Div {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
}

use crate::composer::{ComposerInput, ComposerInputEvent};
use crate::motion;
use crate::popover::{self, Loadable, MenuKey};
use crate::settings::composer::ComposerDefaults;
use crate::state::{AppState, EngineHandle};
use crate::theme::Theme;

fn slow_catalog_delay() -> Option<std::time::Duration> {
    std::env::var("SPACE_SLOW_CATALOG_MS")
        .ok()
        .and_then(|ms| ms.parse::<u64>().ok())
        .map(std::time::Duration::from_millis)
}

#[derive(Default)]
pub struct HarnessCatalogChanged;

impl gpui::Global for HarnessCatalogChanged {}

pub fn bump_harness_catalog(cx: &mut App) {
    cx.default_global::<HarnessCatalogChanged>();
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DraftConfig {
    pub harness: Option<HarnessId>,
    pub model: Option<String>,
    pub reasoning: Option<ReasoningLevel>,

    pub branch: Option<String>,

    pub checkout: CheckoutKind,

    pub access: Option<AccessMode>,
    pub plan: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CheckoutKind {
    #[default]
    Local,

    NewWorktree,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CheckoutPlan {
    CurrentCheckout { branch: Option<String> },

    ReuseWorktree { path: String, branch: String },

    NewWorktree { base: Option<String> },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResolvedRunConfig {
    pub harness: Option<HarnessId>,
    pub model: Option<String>,
    pub reasoning: Option<ReasoningLevel>,
    pub model_options: serde_json::Map<String, serde_json::Value>,

    pub access: AccessMode,
    pub plan: bool,
}

impl ResolvedRunConfig {
    pub fn chat_config(&self) -> Option<ChatConfig> {
        Some(ChatConfig {
            harness: self.harness?,
            model: self.model.clone(),
            reasoning: self.reasoning,
            model_options: self.model_options.clone(),
            sandbox: SandboxLevel::WorkspaceWrite,
            access: self.access,
            plan: self.plan,
        })
    }
}

pub fn resolve_access(wanted: AccessMode, offered: &[AccessMode]) -> AccessMode {
    if offered.is_empty() {
        return AccessMode::FullAccess;
    }
    if offered.contains(&wanted) {
        return wanted;
    }
    let rank = |mode: AccessMode| AccessMode::ALL.iter().position(|m| *m == mode);
    offered
        .iter()
        .copied()
        .filter(|mode| rank(*mode) <= rank(wanted))
        .max_by_key(|mode| rank(*mode))
        .unwrap_or(offered[0])
}

pub fn default_model(models: &[Model]) -> Option<&Model> {
    models.first()
}

fn selected_catalog_model<'a>(models: &'a [Model], selected: Option<&str>) -> Option<&'a Model> {
    match selected {
        Some(id) => models.iter().find(|model| model.id == id),
        None => default_model(models),
    }
}

pub fn default_reasoning(ladder: &[ReasoningLevel]) -> Option<ReasoningLevel> {
    if ladder.contains(&ReasoningLevel::High) {
        return Some(ReasoningLevel::High);
    }
    if ladder.contains(&ReasoningLevel::Medium) {
        return Some(ReasoningLevel::Medium);
    }
    ladder.first().copied()
}

pub fn clamp_reasoning(
    level: Option<ReasoningLevel>,
    ladder: &[ReasoningLevel],
) -> Option<ReasoningLevel> {
    match level {
        Some(level) if ladder.contains(&level) => Some(level),
        _ => default_reasoning(ladder),
    }
}

pub fn reasoning_label(level: ReasoningLevel) -> &'static str {
    match level {
        ReasoningLevel::Minimal => "Minimal",
        ReasoningLevel::Low => "Low",
        ReasoningLevel::Medium => "Medium",
        ReasoningLevel::High => "High",
        ReasoningLevel::XHigh => "X-High",
        ReasoningLevel::Max => "Max",
        ReasoningLevel::Ultra => "Ultra",
        ReasoningLevel::Persistent => "Persistent",
        ReasoningLevel::Ultracode => "Ultracode",
        ReasoningLevel::Ultrathink => "Ultrathink",
    }
}

pub fn offered_options(
    model: &Model,
    mut selections: serde_json::Map<String, serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    selections.retain(|id, choice| {
        model.options.iter().any(|option| {
            option.id == *id
                && choice
                    .as_str()
                    .is_some_and(|choice| option.choices.iter().any(|c| c.id == choice))
        })
    });
    selections
}

struct WindowsBrowserPath<'a> {
    root: &'a str,
    rest: &'a str,
    extended: bool,
}

impl WindowsBrowserPath<'_> {
    fn is_separator(&self, ch: char) -> bool {
        ch == '\\' || (!self.extended && ch == '/')
    }

    fn root_path(&self) -> String {
        let root = if self.extended {
            self.root.to_owned()
        } else {
            self.root.replace('/', "\\")
        };
        format!("{root}\\")
    }

    fn normalized_rest(&self) -> String {
        let rest = self.rest.trim_matches(|ch| self.is_separator(ch));
        if self.extended {
            rest.to_owned()
        } else {
            rest.replace('/', "\\")
        }
    }
}

fn windows_browser_path(path: &str) -> Option<WindowsBrowserPath<'_>> {
    let extended = path.starts_with(r"\\?\");
    let start = if extended { 4 } else { 0 };
    let tail = &path[start..];
    let bytes = tail.as_bytes();
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes
            .get(2)
            .is_none_or(|b| *b == b'\\' || (!extended && *b == b'/'))
    {
        return Some(WindowsBrowserPath {
            root: &path[..start + 2],
            rest: &path[start + 2..],
            extended,
        });
    }
    let unc_start = if extended {
        tail.get(..4)
            .filter(|prefix| prefix.eq_ignore_ascii_case("UNC\\"))?;
        8
    } else if path.starts_with(r"\\") && !path.starts_with(r"\\.\") {
        2
    } else {
        return None;
    };
    let is_separator = |ch| ch == '\\' || (!extended && ch == '/');
    let server_end = unc_start + path[unc_start..].find(is_separator)?;
    if server_end == unc_start {
        return None;
    }
    let share_start = server_end + 1;
    let share_end = path[share_start..]
        .find(is_separator)
        .map_or(path.len(), |at| share_start + at);
    if share_end == share_start {
        return None;
    }
    Some(WindowsBrowserPath {
        root: &path[..share_end],
        rest: &path[share_end..],
        extended,
    })
}

pub fn is_windows_path(path: &str) -> bool {
    windows_browser_path(path).is_some()
}

pub fn folder_path_key(path: &str) -> String {
    let Some(windows) = windows_browser_path(path) else {
        return path.to_owned();
    };
    let rest = windows.normalized_rest();
    let ordinary_name = |name: &str| {
        let stem = name.split('.').next().unwrap_or_default();
        let reserved = matches!(
            stem.to_ascii_uppercase().as_str(),
            "CON" | "PRN" | "AUX" | "NUL"
        ) || stem.get(..3).is_some_and(|prefix| {
            (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
                && matches!(
                    &stem[3..],
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
        });
        !name.ends_with(['.', ' '])
            && !name.contains(['/', ':', '*', '?', '"', '<', '>', '|'])
            && !name.chars().any(char::is_control)
            && !reserved
    };
    let unc_root = windows.extended
        && windows
            .root
            .get(4..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("UNC\\"));
    let ordinary_names = rest.split('\\').all(ordinary_name)
        && (!unc_root || windows.root[8..].split('\\').all(ordinary_name));
    let root = if windows.extended && ordinary_names {
        let tail = &windows.root[4..];
        if tail
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("UNC\\"))
        {
            format!(r"\\{}", &tail[4..])
        } else {
            tail.to_owned()
        }
    } else if windows.extended {
        windows.root.to_owned()
    } else {
        windows.root.replace('/', "\\")
    };

    let root = uppercase_drive_letter(root);
    if rest.is_empty() {
        format!("{root}\\")
    } else {
        format!("{root}\\{rest}")
    }
}

fn uppercase_drive_letter(mut root: String) -> String {
    let drive = root.strip_prefix(r"\\?\").unwrap_or(&root);
    let bytes = drive.as_bytes();
    if bytes.len() == 2 && bytes[1] == b':' && bytes[0].is_ascii_lowercase() {
        let at = root.len() - 2;
        root[at..at + 1].make_ascii_uppercase();
    }
    root
}

pub fn same_folder_path(left: &str, right: &str) -> bool {
    folder_path_key(left) == folder_path_key(right)
}

pub fn parent_path(path: &str) -> Option<String> {
    if let Some(windows) = windows_browser_path(path) {
        let rest = windows.normalized_rest();
        if rest.is_empty() {
            return None;
        }
        let parent = rest.rfind('\\').map_or("", |at| &rest[..at]);
        return Some(format!("{}{parent}", windows.root_path()));
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.rfind('/') {
        Some(0) => Some("/".to_string()),
        Some(at) => Some(trimmed[..at].to_string()),
        None => None,
    }
}

pub fn child_path(base: &str, name: &str) -> String {
    if base.ends_with(['/', '\\']) {
        format!("{base}{name}")
    } else if windows_browser_path(base).is_some() {
        format!("{base}\\{name}")
    } else {
        format!("{base}/{name}")
    }
}

pub fn completion_prefix_len(name: &str, query: &str) -> Option<usize> {
    let mut len = 0;
    let mut name_chars = name.chars();
    for qc in query.chars() {
        let nc = name_chars.next()?;
        if !nc.to_lowercase().eq(qc.to_lowercase()) {
            return None;
        }
        len += nc.len_utf8();
    }
    Some(len)
}

pub fn segment_target(names: &[&str], query: &str) -> Option<usize> {
    if let Some(ix) = names.iter().position(|n| *n == query) {
        return Some(ix);
    }
    if let Some(ix) = names
        .iter()
        .position(|n| completion_prefix_len(n, query) == Some(n.len()))
    {
        return Some(ix);
    }
    let mut hits = names
        .iter()
        .enumerate()
        .filter(|(_, n)| completion_prefix_len(n, query).is_some());
    let (ix, _) = hits.next()?;
    hits.next().is_none().then_some(ix)
}

pub fn is_typed_path(query: &str) -> bool {
    query.starts_with(['/', '~']) || is_windows_path(query)
}

pub fn typed_path_target(query: &str, home: Option<&str>) -> Option<String> {
    let query = query.trim();
    if let Some(windows) = windows_browser_path(query) {
        let rest = windows.normalized_rest();
        return Some(if rest.is_empty() {
            windows.root_path()
        } else {
            format!("{}{rest}", windows.root_path())
        });
    }
    if let Some(rest) = query.strip_prefix('~') {
        if is_windows_path(home?) {
            let home = typed_path_target(home?, None)?;
            if rest.is_empty() {
                return Some(home);
            }
            let rest = rest
                .strip_prefix(['/', '\\'])?
                .trim_end_matches(['/', '\\']);
            return Some(if rest.is_empty() {
                home
            } else {
                child_path(&home, &rest.replace('/', "\\"))
            });
        }
        let home = home?.trim_end_matches('/');
        if rest.is_empty() {
            return Some(home.to_string());
        }
        let rest = rest.strip_prefix('/')?.trim_end_matches('/');
        return Some(if rest.is_empty() {
            home.to_string()
        } else {
            format!("{home}/{rest}")
        });
    }
    if query.starts_with('/') {
        let trimmed = query.trim_end_matches('/');
        return Some(if trimmed.is_empty() {
            "/".to_string()
        } else {
            trimmed.to_string()
        });
    }
    None
}

pub fn clean_typed_path(text: &str, windows: bool) -> String {
    let text = text.trim();
    let text = ['"', '\'']
        .iter()
        .find_map(|quote| text.strip_prefix(*quote)?.strip_suffix(*quote))
        .unwrap_or(text);
    unescape_typed_path(text, windows)
}

pub fn unescape_typed_path(text: &str, windows: bool) -> String {
    if windows || is_windows_path(text) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => out.push(chars.next().unwrap_or('\\')),
            ch => out.push(ch),
        }
    }
    out
}

pub fn escape_typed_path(text: &str, windows: bool) -> String {
    if windows || is_windows_path(text) {
        text.to_owned()
    } else {
        text.replace('\\', r"\\")
    }
}

pub fn is_home_relative(text: &str) -> bool {
    text == "~" || text.starts_with("~/") || text.starts_with(r"~\")
}

pub fn normalize_browser_path(path: &str) -> String {
    fn segments<'a>(rest: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
        let mut kept = Vec::new();
        for segment in rest {
            match segment {
                "" | "." => {}
                ".." => {
                    kept.pop();
                }
                segment => kept.push(segment),
            }
        }
        kept
    }
    if let Some(windows) = windows_browser_path(path) {
        if windows.extended {
            return path.to_owned();
        }
        let rest = segments(windows.rest.split(|ch| windows.is_separator(ch)));
        return format!("{}{}", windows.root_path(), rest.join("\\"));
    }
    format!("/{}", segments(path.split('/')).join("/"))
}

pub fn resolve_typed_path(
    text: &str,
    base: Option<&str>,
    home: Option<&str>,
    windows: bool,
) -> Option<String> {
    let windows = windows || base.or(home).is_some_and(is_windows_path);
    let mut text = clean_typed_path(text, windows);
    if windows {
        text = text.replace('/', r"\");
    }
    if text.is_empty() {
        return None;
    }
    let drive_relative = |text: &str| {
        let bytes = text.as_bytes();
        bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
    };
    let target = match typed_path_target(&text, home) {
        Some(target) => target,
        None if is_home_relative(&text) => return None,
        None if windows && text.starts_with('\\') => {
            let root = windows_browser_path(base?)?.root_path();
            child_path(&root, text.trim_start_matches('\\'))
        }
        None if windows && drive_relative(&text) => format!(r"{}\{}", &text[..2], &text[2..]),
        None => child_path(base?, &text),
    };
    Some(normalize_browser_path(&target))
}

pub fn split_typed_leaf(text: &str, windows: bool) -> (&str, &str) {
    let windows = windows || is_windows_path(text);
    let at = if windows {
        text.rfind(['/', '\\'])
    } else {
        text.rfind('/')
    };
    match at {
        Some(at) => (&text[..=at], &text[at + 1..]),
        None => ("", text),
    }
}

pub fn breadcrumbs(path: &str) -> Vec<(String, String)> {
    if let Some(windows) = windows_browser_path(path) {
        let root = windows.root_path();
        let mut out = vec![(root.clone(), root.clone())];
        let mut acc = root;
        for segment in windows
            .rest
            .split(|ch| windows.is_separator(ch))
            .filter(|s| !s.is_empty())
        {
            acc = child_path(&acc, segment);
            out.push((segment.to_owned(), acc.clone()));
        }
        return out;
    }
    let root = "/".to_string();
    let mut out = vec![(root.clone(), root)];
    let mut acc = String::new();
    for segment in path.split('/').filter(|s| !s.is_empty()) {
        acc.push('/');
        acc.push_str(segment);
        out.push((segment.to_string(), acc.clone()));
    }
    out
}

pub fn browser_rows(listing: &FolderListing) -> Vec<&space_proto::FolderEntry> {
    listing.entries.iter().filter(|e| e.is_dir).collect()
}

const NO_ACTIVE_ROW: usize = usize::MAX;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProjectRow {
    key: String,
    name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ModelName {
    Named(SharedString),

    Loading,

    None { no_agents: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ModelRail {
    All,
    Favorites,
    #[default]
    Harness,
}

#[derive(Clone, PartialEq, Eq)]
struct ModelRowsKey {
    query: String,
    rail: ModelRail,
    effective: Option<HarnessId>,
    locked: bool,
    catalog_rev: u64,
    selected: Option<String>,
}

#[derive(Debug, Clone)]
struct ModelRowData {
    harness: HarnessId,
    harness_name: SharedString,
    model: Model,
    selected_only: bool,

    ambiguous: bool,
}

fn mark_ambiguous(rows: &mut [ModelRowData]) {
    let mut labels: HashMap<(HarnessId, String), usize> = HashMap::new();
    for row in rows.iter() {
        *labels
            .entry((row.harness, row.model.label.clone()))
            .or_default() += 1;
    }
    for row in rows.iter_mut() {
        row.ambiguous = labels[&(row.harness, row.model.label.clone())] > 1;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PickerKind {
    Branch,

    Checkout,

    Access,

    HarnessModel,

    Space,
}

pub(crate) struct ReturnComposerFocus;

impl gpui::EventEmitter<ReturnComposerFocus> for Pickers {}

pub struct TitleModelPicked(pub TitleSettings);

impl gpui::EventEmitter<TitleModelPicked> for Pickers {}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ModelSetting {
    Reasoning,
    Option(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingScope {
    Tray,
    Card,
}

fn configured_in_place(model: &Model) -> bool {
    model.options.iter().any(|o| o.id == "lead")
}

fn card_order(mut groups: Vec<SettingGroup>) -> Vec<SettingGroup> {
    if let Some(at) = groups
        .iter()
        .position(|g| g.id == ModelSetting::Option("lead".into()))
    {
        let lead = groups.remove(at);
        groups.insert(0, lead);
    }
    for group in &mut groups {
        if group.id == ModelSetting::Reasoning {
            group.label = "Effort".into();
        }
    }
    groups
}

const CONFIG_CARD_WIDTH: f32 = 252.0;

fn is_toggle(group: &SettingGroup) -> bool {
    matches!(group.id, ModelSetting::Option(_)) && group.choices.len() == 2
}

#[derive(Clone)]
struct SettingChoice {
    label: String,
    reasoning: Option<ReasoningLevel>,
    value: String,
    selected: bool,
    default: bool,
}

#[derive(Clone)]
struct SettingGroup {
    id: ModelSetting,
    label: String,
    choices: Vec<SettingChoice>,
}

pub struct Pickers {
    state: Entity<AppState>,
    config: DraftConfig,

    title: Option<TitleSettings>,

    defaults: ComposerDefaults,

    data_dir: Option<PathBuf>,

    draft_owner: Option<String>,

    space_owner: Option<String>,

    checkout_by_space: HashMap<String, CheckoutKind>,

    catalog_owner: Option<String>,
    target_generation: u64,
    menu_geometry: HashMap<PickerKind, popover::MenuGeometry>,
    model_trigger_bounds: Option<gpui::Bounds<gpui::Pixels>>,

    chip_width: Option<compact::ScalarTransition>,
    chip_resizing: bool,

    access_chip_width: Option<compact::ScalarTransition>,
    access_chip_resizing: bool,
    open_model_height: f32,
    compact_model_list: bool,

    compact_strip_scroll: gpui::ScrollHandle,
    compact_strip_viewed: Option<usize>,
    effort_dragging: bool,
    compact_motion: compact::CompactMotion,
    compact_keyboard: bool,
    effort_bounds: Option<gpui::Bounds<gpui::Pixels>>,
    open: popover::Popup<PickerKind>,

    model_rail: ModelRail,
    setting_menu: Option<ModelSetting>,
    setting_active: usize,
    setting_on_left: bool,
    setting_hover: popover::HoverIntent<ModelSetting>,
    setting_bounds: Option<gpui::Bounds<gpui::Pixels>>,
    setting_scroll: gpui::ScrollHandle,
    setting_scope: SettingScope,

    config_row: Option<usize>,
    config_hover: popover::HoverIntent<usize>,
    config_bounds: Option<gpui::Bounds<gpui::Pixels>>,
    config_on_left: bool,

    config_grace: Option<gpui::Bounds<gpui::Pixels>>,
    harnesses: Loadable<Vec<HarnessDescriptor>>,
    models: HashMap<HarnessId, Loadable<Vec<Model>>>,
    model_refresh_errors: HashMap<HarnessId, String>,

    harnesses_stale: bool,

    harnesses_revalidating: bool,

    stale_models: HashSet<HarnessId>,

    revalidating: HashSet<HarnessId>,
    refs: Loadable<Vec<RepoRef>>,

    refs_space: Option<String>,

    held_ref: Option<RepoRef>,

    active: usize,

    model_scroll: gpui::UniformListScrollHandle,

    model_rows_cache: std::cell::RefCell<Option<(ModelRowsKey, std::sync::Arc<Vec<ModelRowData>>)>>,

    catalog_rev: u64,

    menu_bar: popover::MenuScrollbarState,

    menu_scroll: gpui::ScrollHandle,

    project_icons: crate::shell::project_icon::ProjectIcons,

    search: Entity<ComposerInput>,

    search_reset_muted: bool,
    focus: FocusHandle,

    boot_focus_pending: bool,

    focus_on_mount: bool,
    load_task: Option<Task<()>>,

    refs_task: Option<Task<()>>,

    switching: Option<String>,
    switch_task: Option<Task<()>>,

    switch_error: Option<String>,
    mutate_task: Option<Task<()>>,
    _search_events: Subscription,
    _state_observe: Subscription,
    _catalog_observe: Subscription,
}

impl Pickers {
    pub fn new(state: Entity<AppState>, cx: &mut Context<Self>) -> Self {
        Self::build(state, None, cx)
    }

    pub fn new_for_titles(
        state: Entity<AppState>,
        settings: TitleSettings,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(state, Some(settings), cx)
    }

    pub fn set_title_settings(&mut self, settings: TitleSettings, cx: &mut Context<Self>) {
        self.config.harness = None;
        self.title = Some(settings);
        self.catalog_rev += 1;
        cx.notify();
    }

    fn build(
        state: Entity<AppState>,
        title: Option<TitleSettings>,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            ComposerInput::with_context("Search…", "PaletteSearch", cx)
                .with_accessibility_role(gpui::Role::SearchInput)
        });
        let search_events = cx.subscribe(&search, |this: &mut Self, _, event, cx| match event {
            ComposerInputEvent::Edited => {
                if !std::mem::take(&mut this.search_reset_muted) {
                    if matches!(
                        this.open_kind(),
                        Some(PickerKind::Branch | PickerKind::Space)
                    ) {
                        this.active = 0;
                    }
                    if this.open_kind() == Some(PickerKind::HarnessModel) {
                        this.setting_menu = None;
                        this.setting_bounds = None;
                        this.active = 0;
                        this.model_scroll_base().set_offset(gpui::Point::default());
                    }
                }
                cx.notify();
            }
            ComposerInputEvent::Submitted | ComposerInputEvent::ModifiedSubmitted => {
                this.on_search_submit(cx)
            }

            ComposerInputEvent::PastedImages(_)
            | ComposerInputEvent::PastedPaths(_)
            | ComposerInputEvent::PastedText { .. }
            | ComposerInputEvent::OpenAttachment(_)
            | ComposerInputEvent::AnnotationHovered(_)
            | ComposerInputEvent::CursorMoved
            | ComposerInputEvent::ViewportChanged
            | ComposerInputEvent::MentionNavigate(_)
            | ComposerInputEvent::MentionAccept
            | ComposerInputEvent::MentionDismiss => {}
        });

        let state_observe = cx.observe(&state, |this: &mut Self, state, cx| {
            let selected = state.read(cx).selected_chat.clone();
            if selected != this.draft_owner {
                this.draft_owner = selected;
                this.config.harness = None;
                this.config.model = None;
                this.config.reasoning = None;
                this.switch_error = None;
            }

            let space = state.read(cx).selected_space.clone();
            if space != this.space_owner {
                if let Some(left) = this.space_owner.take() {
                    this.checkout_by_space.insert(left, this.config.checkout);
                }
                this.space_owner = space;
                this.setting_menu = None;
                this.setting_bounds = None;
                this.held_ref = this.selected_ref().cloned().or(this.held_ref.take());
                this.refs_task = None;
                this.config.branch = None;
                this.config.checkout = match state.read(cx).selected_space_row() {
                    Some(space) if space.git_detected => this
                        .checkout_by_space
                        .get(&space.id)
                        .copied()
                        .unwrap_or_default(),
                    _ => CheckoutKind::default(),
                };
                this.refs = Loadable::Idle;
                this.refs_space = None;
            }

            let catalog = Self::catalog_device(state.read(cx));
            if catalog != this.catalog_owner {
                this.catalog_owner = catalog;
                this.target_generation = this.target_generation.wrapping_add(1);
                this.load_task = None;
                this.harnesses_revalidating = false;
                if matches!(this.harnesses, Loadable::Ready(_)) {
                    this.harnesses_stale = true;
                } else {
                    this.harnesses = Loadable::Idle;
                }
                this.models
                    .retain(|_, slot| matches!(slot, Loadable::Ready(_)));
                this.stale_models = this.models.keys().copied().collect();
                this.revalidating.clear();
                this.model_refresh_errors.clear();
                this.catalog_rev += 1;
            }
            cx.notify();
        });

        let catalog_observe = cx.observe_global::<HarnessCatalogChanged>(|this: &mut Self, cx| {
            this.ensure_harnesses(true, cx);
            cx.notify();
        });

        let boot_open = match std::env::var("SPACE_OPEN_PICKER").ok().as_deref() {
            _ if title.is_some() => None,
            Some("model") => Some(PickerKind::HarnessModel),
            Some("traits") => Some(PickerKind::HarnessModel),
            Some("branch") => Some(PickerKind::Branch),
            Some("checkout") => Some(PickerKind::Checkout),
            Some("access") => Some(PickerKind::Access),
            Some("project") => Some(PickerKind::Space),
            _ => None,
        };
        let mut open = popover::Popup::default();
        if let Some(kind) = boot_open {
            open.open(kind);
        }

        let data_dir = state.read(cx).data_dir.clone();
        let defaults = data_dir
            .as_deref()
            .map(ComposerDefaults::load)
            .unwrap_or_default();

        if title.is_none() {
            state.update(cx, |s, _| s.restore_composer_target(&defaults));
        }
        let draft_owner = state.read(cx).selected_chat.clone();
        let space_owner = state.read(cx).selected_space.clone();
        let catalog_owner = Self::catalog_device(state.read(cx));
        Self {
            state,
            space_owner,
            checkout_by_space: HashMap::new(),
            catalog_owner,
            target_generation: 0,
            menu_geometry: HashMap::new(),
            model_trigger_bounds: None,
            chip_width: None,
            chip_resizing: false,
            access_chip_width: None,
            access_chip_resizing: false,
            open_model_height: model_menu_height(0),
            compact_model_list: false,
            compact_strip_scroll: gpui::ScrollHandle::new(),
            compact_strip_viewed: None,
            effort_dragging: false,
            compact_motion: compact::CompactMotion::default(),
            compact_keyboard: false,
            effort_bounds: None,
            config: DraftConfig {
                checkout: CheckoutKind::default(),
                ..DraftConfig::default()
            },
            title,
            defaults,
            data_dir,
            draft_owner,
            open,
            model_rail: ModelRail::default(),
            setting_menu: None,
            setting_active: 0,
            setting_on_left: false,
            setting_hover: popover::HoverIntent::default(),
            setting_bounds: None,
            setting_scroll: gpui::ScrollHandle::new(),
            setting_scope: SettingScope::Tray,
            config_row: None,
            config_hover: popover::HoverIntent::default(),
            config_bounds: None,
            config_on_left: false,
            config_grace: None,
            harnesses: Loadable::Idle,
            models: HashMap::new(),
            model_refresh_errors: HashMap::new(),
            harnesses_stale: false,
            harnesses_revalidating: false,
            stale_models: HashSet::new(),
            revalidating: HashSet::new(),
            refs: Loadable::Idle,
            refs_space: None,
            held_ref: None,
            active: 0,
            model_scroll: gpui::UniformListScrollHandle::new(),
            model_rows_cache: std::cell::RefCell::new(None),
            catalog_rev: 0,
            menu_bar: popover::MenuScrollbarState::default(),
            menu_scroll: gpui::ScrollHandle::new(),
            project_icons: Default::default(),
            search,
            search_reset_muted: false,
            focus: cx.focus_handle(),
            boot_focus_pending: boot_open.is_some(),
            focus_on_mount: false,
            load_task: None,
            refs_task: None,
            switching: None,
            switch_task: None,
            switch_error: None,
            mutate_task: None,
            _search_events: search_events,
            _state_observe: state_observe,
            _catalog_observe: catalog_observe,
        }
    }

    fn save_defaults(&self) {
        if self.title.is_some() {
            return;
        }
        self.persist_defaults();
    }

    fn reload_defaults(&mut self) {
        if let Some(dir) = self.data_dir.as_deref() {
            self.defaults = ComposerDefaults::load(dir);
            self.catalog_rev += 1;
        }
    }

    fn persist_defaults(&self) {
        if let Some(dir) = self.data_dir.as_deref()
            && let Err(err) = self.defaults.save(dir)
        {
            tracing::warn!(error = %err, "composer-defaults save failed");
        }
    }

    pub fn draft(&self) -> &DraftConfig {
        &self.config
    }

    fn harness_locked(&self, cx: &App) -> bool {
        let state = self.state.read(cx);
        self.title.is_none() && state.selected_chat.is_some() && !state.harness_switchable()
    }

    fn offered(&self, list: &[HarnessDescriptor]) -> Vec<HarnessDescriptor> {
        let mut offered = offered_harnesses(list);
        if self.title.is_some() {
            offered.retain(|d| space_harness::supports_titles(d.id) && d.id != HarnessId::Mock);
        }
        offered
    }

    fn engine(&self, cx: &App) -> Option<EngineHandle> {
        self.state.read(cx).engine().cloned()
    }

    fn space_target(&self, cx: &App) -> Option<String> {
        if self.title.is_some() {
            return None;
        }
        let state = self.state.read(cx);
        let device = Self::catalog_device(state)?;
        (state.local_device_id.as_deref() != Some(device.as_str())).then_some(device)
    }

    fn catalog_device(state: &AppState) -> Option<String> {
        state
            .selected_chat_row()
            .map(|chat| chat.device_id.clone())
            .filter(|device| !device.is_empty())
            .or_else(|| state.effective_device_id())
    }

    fn effective_harness(&self, cx: &App) -> Option<HarnessId> {
        if let Some(harness) = self.config.harness {
            return Some(harness);
        }
        if let Some(title) = &self.title {
            return title.harness.or_else(|| {
                self.harnesses
                    .ready()
                    .and_then(|list| self.offered(list).first().map(|d| d.id))
            });
        }
        if let Some(config) = self
            .state
            .read(cx)
            .selected_chat_row()
            .and_then(|c| c.config.as_ref())
        {
            return Some(config.harness);
        }

        let fresh = self.harnesses.ready().filter(|_| !self.harnesses_stale);
        if let Some(harness) = self.defaults.harness {
            let offered = match fresh {
                Some(list) => offered_harnesses(list).iter().any(|d| d.id == harness),
                None => true,
            };
            if offered {
                return Some(harness);
            }
        }

        fresh.and_then(|list| offered_harnesses(list).first().map(|d| d.id))
    }

    fn effective_model_id<'a>(&'a self, cx: &'a App) -> Option<&'a str> {
        if let Some(title) = &self.title {
            return title.model.as_deref().filter(|_| {
                title.harness.is_some() && title.harness == self.effective_harness(cx)
            });
        }
        if let Some(id) = self.config.model.as_deref() {
            return Some(id);
        }
        if let Some(chat) = self.state.read(cx).selected_chat_row() {
            return chat.config.as_ref().and_then(|c| c.model.as_deref());
        }
        let harness = self.effective_harness(cx)?;
        self.defaults.model_for(harness).map(|m| m.id.as_str())
    }

    fn explicit_reasoning(&self, cx: &App) -> Option<ReasoningLevel> {
        self.config
            .reasoning
            .or_else(|| match self.state.read(cx).selected_chat_row() {
                Some(chat) => chat.config.as_ref().and_then(|c| c.reasoning),

                None => self
                    .effective_harness(cx)
                    .and_then(|h| self.defaults.reasoning_for(h, self.effective_model_id(cx)))
                    .or(self.defaults.reasoning),
            })
    }

    fn effective_reasoning(&self, cx: &App) -> Option<ReasoningLevel> {
        let explicit = self.explicit_reasoning(cx);

        let stale = self
            .effective_harness(cx)
            .is_some_and(|h| self.stale_models.contains(&h));
        if stale || self.selected_model(cx).is_none() {
            return explicit;
        }
        clamp_reasoning(explicit, &self.trait_ladder(cx))
    }

    fn selected_model<'a>(&'a self, cx: &'a App) -> Option<&'a Model> {
        let harness = self.effective_harness(cx)?;
        let models = self.models.get(&harness)?.ready()?;
        let selected = self.effective_model_id(cx);

        if self.title.is_some() && selected.is_none() {
            return None;
        }
        selected_catalog_model(models, selected)
    }

    fn model_name(&self, cx: &App) -> ModelName {
        if self.no_agents_available() && self.effective_harness(cx).is_none() {
            return ModelName::None { no_agents: true };
        }
        if let Some(label) = self.selected_model_label(cx) {
            return ModelName::Named(label.into());
        }

        let catalog_loading =
            self.harnesses_stale || matches!(self.harnesses, Loadable::Idle | Loadable::Loading);
        let models_loading = self.effective_harness(cx).is_some_and(|harness| {
            !matches!(
                self.models.get(&harness),
                Some(Loadable::Ready(_)) | Some(Loadable::Error(_))
            )
        });
        if catalog_loading || models_loading {
            ModelName::Loading
        } else {
            ModelName::None { no_agents: false }
        }
    }

    fn selected_model_label(&self, cx: &App) -> Option<String> {
        self.selected_model(cx)
            .map(|model| model.label.clone())
            .or_else(|| {
                let remembered = self
                    .effective_harness(cx)
                    .and_then(|h| self.defaults.model_for(h));
                match self.effective_model_id(cx) {
                    Some(id) => Some(
                        remembered
                            .filter(|m| m.id == id)
                            .map(|m| m.label.clone())
                            .or_else(|| self.defaults.label_for(id).map(str::to_owned))
                            .unwrap_or_else(|| id.to_owned()),
                    ),
                    None => remembered.map(|m| m.label.clone()),
                }
            })
    }

    fn explicit_options(&self, cx: &App) -> serde_json::Map<String, serde_json::Value> {
        if let Some(chat) = self.state.read(cx).selected_chat_row() {
            return chat
                .config
                .as_ref()
                .map(|c| c.model_options.clone())
                .unwrap_or_default();
        }
        let Some(harness) = self.effective_harness(cx) else {
            return Default::default();
        };
        match self.selected_model(cx) {
            Some(model) => offered_options(
                model,
                self.defaults
                    .model_options_for(harness, &model.id)
                    .cloned()
                    .unwrap_or_default(),
            ),

            None => self
                .effective_model_id(cx)
                .and_then(|id| self.defaults.model_options_for(harness, id))
                .cloned()
                .unwrap_or_default(),
        }
    }

    pub fn no_agents_available(&self) -> bool {
        self.harnesses
            .ready()
            .filter(|_| !self.harnesses_stale)
            .is_some_and(|list| self.offered(list).is_empty())
    }

    pub(crate) fn steers_mid_turn(&self, cx: &App) -> bool {
        self.harnesses
            .ready()
            .and_then(|list| {
                let selected = self.effective_harness(cx)?;
                list.iter().find(|h| h.id == selected)
            })
            .is_some_and(|h| {
                h.supports_steering && h.steering_mode == space_proto::SteeringMode::StepBoundary
            })
    }

    pub fn resolved(&self, cx: &App) -> ResolvedRunConfig {
        let harness = self.effective_harness(cx);

        if harness.is_some_and(|h| self.stale_models.contains(&h)) {
            return ResolvedRunConfig {
                harness,
                model: self.effective_model_id(cx).map(str::to_string),
                reasoning: self.explicit_reasoning(cx),
                model_options: self.explicit_options(cx),
                access: self.effective_access(cx),
                plan: self.effective_plan(cx),
            };
        }
        ResolvedRunConfig {
            harness,
            model: self
                .selected_model(cx)
                .map(|m| m.id.clone())
                .or_else(|| self.effective_model_id(cx).map(str::to_string)),
            reasoning: self.effective_reasoning(cx),
            model_options: self.explicit_options(cx),
            access: self.effective_access(cx),
            plan: self.effective_plan(cx),
        }
    }

    fn effective_descriptor<'a>(&'a self, cx: &App) -> Option<&'a HarnessDescriptor> {
        let harness = self.effective_harness(cx)?;
        self.harnesses
            .ready()
            .and_then(|list| list.iter().find(|d| d.id == harness))
    }

    fn offered_access(&self, cx: &App) -> Vec<AccessMode> {
        self.effective_descriptor(cx)
            .map(|d| d.access_modes.clone())
            .unwrap_or_default()
    }

    fn plan_offered(&self, cx: &App) -> bool {
        self.effective_descriptor(cx)
            .is_some_and(|d| d.supports_plan)
    }

    fn effective_access(&self, cx: &App) -> AccessMode {
        let wanted = match self.state.read(cx).selected_chat_row() {
            Some(chat) => chat.config.as_ref().map(|c| c.access).unwrap_or_default(),
            None => self
                .config
                .access
                .or(self.defaults.access)
                .unwrap_or_default(),
        };
        if self.effective_descriptor(cx).is_none() {
            return wanted;
        }
        resolve_access(wanted, &self.offered_access(cx))
    }

    fn effective_plan(&self, cx: &App) -> bool {
        let wanted = match self.state.read(cx).selected_chat_row() {
            Some(chat) => chat.config.as_ref().is_some_and(|c| c.plan),
            None => self.config.plan,
        };
        wanted && (self.effective_descriptor(cx).is_none() || self.plan_offered(cx))
    }

    fn pick_access(&mut self, mode: AccessMode, cx: &mut Context<Self>) {
        if self.state.read(cx).selected_chat.is_some() {
            self.update_chat_config(cx, move |config| config.access = mode);
        } else {
            self.config.access = Some(mode);
            self.defaults.access = Some(mode);
            self.save_defaults();
        }
        self.animate_close(cx);
        cx.notify();
    }

    fn toggle_plan(&mut self, cx: &mut Context<Self>) {
        let plan = !self.effective_plan(cx);
        if self.state.read(cx).selected_chat.is_some() {
            self.update_chat_config(cx, move |config| config.plan = plan);
        } else {
            self.config.plan = plan;
        }
        cx.notify();
    }

    fn open_kind(&self) -> Option<PickerKind> {
        self.open.as_open().copied()
    }

    pub fn is_open(&self) -> bool {
        self.open.as_open().is_some()
    }

    fn mounted_kind(&self) -> Option<PickerKind> {
        self.open.get().copied()
    }

    fn animate_close(&mut self, cx: &mut Context<Self>) {
        if self.is_open() {
            cx.emit(ReturnComposerFocus);
        }
        self.dismiss(cx);
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.focus_on_mount = false;
        self.effort_dragging = false;
        self.cancel_setting_hover();
        self.setting_menu = None;
        self.setting_bounds = None;
        self.close_config();
        self.menu_bar = popover::MenuScrollbarState::default();
        if self.open.begin_close() {
            popover::reap_popup(cx, |pickers: &mut Self| &mut pickers.open);
        }
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.animate_close(cx);
        cx.notify();
    }

    pub fn jump_model_slot(&mut self, slot: usize, cx: &mut Context<Self>) -> bool {
        if self.open_kind() != Some(PickerKind::HarnessModel) {
            return false;
        }
        self.activate_model_index(slot, cx);
        cx.notify();
        true
    }

    pub fn open_model_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_kind() != Some(PickerKind::HarnessModel) {
            self.toggle(PickerKind::HarnessModel, window, cx);
        }
    }

    fn toggle(&mut self, kind: PickerKind, window: &mut Window, cx: &mut Context<Self>) {
        let pressed_open = self.open.take_press_was_open();
        if self.open_kind() == Some(kind) || pressed_open {
            self.animate_close(cx);
            if pressed_open {
                cx.emit(ReturnComposerFocus);
            }
            cx.notify();
            return;
        }
        if kind == PickerKind::HarnessModel {
            self.open_model_height = model_menu_height(self.setting_groups(cx).len());
            self.compact_model_list = false;
            self.compact_strip_viewed = None;
            self.effort_dragging = false;
            self.compact_keyboard = false;
            self.compact_motion = compact::CompactMotion::default();
        }
        self.open.open(kind);
        self.focus_on_mount = true;

        if kind != PickerKind::HarnessModel {
            popover::reset_menu_scroll(&self.menu_scroll, &mut self.menu_bar);
        }

        self.search_reset_muted = !self.search.read(cx).text().is_empty();
        self.search.update(cx, |input, cx| {
            input.set_placeholder("Search…", cx);
            if !input.text().is_empty() {
                input.set_text("", cx);
            }
        });

        if kind == PickerKind::HarnessModel {
            self.reload_defaults();
        }
        if kind == PickerKind::HarnessModel && self.title.is_some() {
            self.config.harness = None;
            self.model_rail = ModelRail::Harness;
        } else if kind == PickerKind::HarnessModel {
            self.model_rail = if self.compact_model_picker(cx) {
                ModelRail::All
            } else if !self.harness_locked(cx) && !self.defaults.favorites.is_empty() {
                ModelRail::Favorites
            } else {
                ModelRail::Harness
            };
        }

        self.active = match kind {
            PickerKind::Checkout => self
                .checkout_options(cx)
                .iter()
                .position(|(kind, _, _)| *kind == self.config.checkout)
                .unwrap_or(0),
            PickerKind::Access => {
                let current = self.effective_access(cx);
                self.offered_access(cx)
                    .iter()
                    .position(|mode| *mode == current)
                    .unwrap_or(0)
            }
            PickerKind::Branch => self.selected_ref_index(cx),
            PickerKind::HarnessModel => self.selected_model_index(cx),
            PickerKind::Space => self.selected_project_index(cx),
        };
        if kind == PickerKind::HarnessModel {
            popover::reset_menu_scroll(&self.model_scroll_base(), &mut self.menu_bar);
            self.model_scroll
                .scroll_to_item(self.active, gpui::ScrollStrategy::Nearest);
        }

        match kind {
            PickerKind::Branch => {
                self.switch_error = None;
                let handle = self.search.read(cx).focus_handle(cx);
                self.search.update(cx, |input, cx| {
                    input.set_placeholder("Search refs…", cx);
                });
                window.focus(&handle, cx);
            }
            PickerKind::Space => {
                let handle = self.search.read(cx).focus_handle(cx);
                self.search.update(cx, |input, cx| {
                    input.set_placeholder("Search projects…", cx);
                });
                window.focus(&handle, cx);
            }
            PickerKind::HarnessModel => {
                let handle = self.search.read(cx).focus_handle(cx);
                self.search.update(cx, |input, cx| {
                    input.set_placeholder("Search models…", cx);
                });
                window.focus(&handle, cx);
            }
            _ => window.focus(&self.focus, cx),
        }
        match kind {
            PickerKind::Branch | PickerKind::Checkout => self.ensure_refs(true, cx),
            PickerKind::HarnessModel => {
                self.ensure_harnesses(true, cx);

                self.prefetch_models(true, cx);
            }

            PickerKind::Space | PickerKind::Access => {}
        }
        cx.notify();
    }

    fn ensure_harnesses(&mut self, force: bool, cx: &mut Context<Self>) {
        let reload = match self.harnesses {
            Loadable::Idle => true,
            Loadable::Loading => false,
            Loadable::Ready(_) | Loadable::Error(_) => {
                force || (self.harnesses_stale && !self.harnesses_revalidating)
            }
        };
        if !reload {
            return;
        }
        let Some(engine) = self.engine(cx) else {
            return;
        };
        if self.harnesses_stale {
            self.harnesses_revalidating = true;
        }
        let target = self.space_target(cx);
        let generation = self.target_generation;
        if !matches!(self.harnesses, Loadable::Ready(_)) {
            self.harnesses = Loadable::Loading;
            self.catalog_rev += 1;
        }
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let result = engine
                .client()
                .call(methods::LIST_HARNESSES, serde_json::json!({}))
                .await;
            if let Some(delay) = slow_catalog_delay() {
                cx.background_executor().timer(delay).await;
            }
            this.update(cx, |pickers, cx| {
                if pickers.target_generation != generation {
                    return;
                }
                pickers.harnesses_stale = false;
                pickers.harnesses_revalidating = false;
                pickers.catalog_rev += 1;
                pickers.harnesses = match result {
                    Ok(value) => match serde_json::from_value::<Vec<HarnessDescriptor>>(value) {
                        Ok(list) => Loadable::Ready(list),
                        Err(err) => Loadable::Error(err.to_string()),
                    },
                    Err(err) => Loadable::Error(err.to_string()),
                };
                pickers.prefetch_models(false, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn prefetch_models(&mut self, force: bool, cx: &mut Context<Self>) {
        let mut targets: Vec<HarnessId> = match self.harnesses.ready() {
            Some(list) => self.offered(list).iter().map(|d| d.id).collect(),
            None => Vec::new(),
        };

        if let Some(effective) = self.effective_harness(cx)
            && !targets.contains(&effective)
        {
            targets.push(effective);
        }
        for harness in targets {
            self.ensure_models(harness, force, cx);
        }
    }

    fn ensure_models(&mut self, harness: HarnessId, force: bool, cx: &mut Context<Self>) {
        let reload = match self.models.get(&harness) {
            None | Some(Loadable::Idle) => true,
            Some(Loadable::Loading) => false,
            Some(Loadable::Ready(_)) | Some(Loadable::Error(_)) => {
                force
                    || (self.stale_models.contains(&harness)
                        && !self.revalidating.contains(&harness))
            }
        };
        if !reload {
            return;
        }
        let Some(engine) = self.engine(cx) else {
            return;
        };
        if self.stale_models.contains(&harness) {
            self.revalidating.insert(harness);
        }
        let target = self.space_target(cx);
        let generation = self.target_generation;
        if !matches!(self.models.get(&harness), Some(Loadable::Ready(_))) {
            self.models.insert(harness, Loadable::Loading);
            self.catalog_rev += 1;
        }
        cx.spawn(async move |this, cx| {
            let params = serde_json::json!({ "harness": harness, "force": force });

            let mut attempt = 1_u64;
            let result = loop {
                let result = engine
                    .client()
                    .call(methods::LIST_MODELS, params.clone())
                    .await;
                if result.is_ok() || harness != HarnessId::Opencode || attempt >= 3 {
                    break result;
                }
                if let Err(error) = &result {
                    tracing::warn!(
                        %error,
                        attempt,
                        "OpenCode model discovery failed; retrying automatically"
                    );
                }
                if this.update(cx, |_, _| {}).is_err() {
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_secs(attempt * 2))
                    .await;
                attempt += 1;
            };
            if let Some(delay) = slow_catalog_delay() {
                cx.background_executor().timer(delay).await;
            }
            this.update(cx, |pickers, cx| {
                if pickers.target_generation != generation {
                    return;
                }
                let loaded = match result {
                    Ok(value) => match serde_json::from_value::<Vec<Model>>(value) {
                        Ok(models) => Loadable::Ready(normalize_model_rows(harness, models)),
                        Err(err) => Loadable::Error(err.to_string()),
                    },
                    Err(err) => Loadable::Error(err.to_string()),
                };
                pickers.land_model_reload(harness, loaded, cx);
            })
            .ok();
        })
        .detach();
    }

    fn land_model_reload(
        &mut self,
        harness: HarnessId,
        loaded: Loadable<Vec<Model>>,
        cx: &mut Context<Self>,
    ) {
        self.revalidating.remove(&harness);
        if self.stale_models.remove(&harness) && matches!(loaded, Loadable::Error(_)) {
            self.models.remove(&harness);
        }
        self.apply_model_catalog(harness, loaded, cx);
    }

    fn apply_model_catalog(
        &mut self,
        harness: HarnessId,
        loaded: Loadable<Vec<Model>>,
        cx: &mut Context<Self>,
    ) {
        if let Loadable::Error(error) = &loaded {
            self.model_refresh_errors.insert(harness, error.clone());
        } else {
            self.model_refresh_errors.remove(&harness);
        }
        if let Loadable::Error(error) = &loaded
            && matches!(self.models.get(&harness), Some(Loadable::Ready(_)))
        {
            tracing::warn!(%error, ?harness, "Model refresh failed; retaining visible rows");
            cx.notify();
            return;
        }
        if let Loadable::Ready(models) = &loaded {
            let fresh = self
                .defaults
                .remember_labels(models.iter().map(|m| (m.id.as_str(), m.label.as_str())));
            if fresh {
                self.save_defaults();
            }
        }
        self.models.insert(harness, loaded);
        self.catalog_rev += 1;

        if self.open_kind() == Some(PickerKind::HarnessModel)
            && self.effective_harness(cx) == Some(harness)
        {
            self.active = self.selected_model_index(cx);
        }
        cx.notify();
    }

    fn ensure_refs(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(space) = self.state.read(cx).selected_space_row().cloned() else {
            return;
        };
        if !space.git_detected {
            return;
        }
        let key = space.id.clone();
        let fresh = self.refs_space.as_deref() == Some(key.as_str());
        if fresh && matches!(self.refs, Loadable::Loading) {
            return;
        }

        if !force && fresh && !matches!(self.refs, Loadable::Idle) {
            return;
        }
        let Some(engine) = self.engine(cx) else {
            return;
        };
        let local = self.state.read(cx).local_device_id.clone();

        if !(force && fresh && matches!(self.refs, Loadable::Ready(_))) {
            self.refs = Loadable::Loading;
        }
        self.refs_space = Some(key);
        self.refs_task = Some(cx.spawn(async move |this, cx| {
            let mut params = serde_json::Map::new();
            params.insert(
                "repoPath".into(),
                serde_json::Value::String(space.path.clone()),
            );
            let result = engine
                .client()
                .call(methods::LIST_REFS, serde_json::Value::Object(params))
                .await;
            this.update(cx, |pickers, cx| {
                pickers.held_ref = None;
                pickers.refs = match result {
                    Ok(value) => match serde_json::from_value::<Vec<RepoRef>>(value) {
                        Ok(refs) => Loadable::Ready(refs),
                        Err(err) => Loadable::Error(err.to_string()),
                    },
                    Err(err) => Loadable::Error(err.to_string()),
                };

                if pickers.open_kind() == Some(PickerKind::Branch)
                    && pickers.search.read(cx).text().is_empty()
                {
                    pickers.active = pickers.selected_ref_index(cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn pick_ref(&mut self, row: RepoRef, cx: &mut Context<Self>) {
        if self.state.read(cx).selected_chat_row().is_some() {
            return;
        }
        if row.worktree_path.is_some() {
            self.config.branch = Some(row.name.clone());
            self.config.checkout = CheckoutKind::Local;
        } else if self.config.checkout == CheckoutKind::NewWorktree || row.current {
            self.config.branch = Some(row.name.clone());
        } else {
            self.switch_draft_ref(row, cx);
            return;
        }
        self.animate_close(cx);
        cx.notify();
    }

    fn switch_draft_ref(&mut self, row: RepoRef, cx: &mut Context<Self>) {
        if self.switching.is_some() {
            return;
        }
        let Some(space) = self.state.read(cx).selected_space_row().cloned() else {
            return;
        };
        let Some(engine) = self.engine(cx) else {
            return;
        };
        let local = self.state.read(cx).local_device_id.clone();
        self.switch_error = None;
        self.switching = Some(row.name.clone());
        let ref_name = row.name.clone();
        self.switch_task = Some(cx.spawn(async move |this, cx| {
            let mut params = serde_json::Map::new();
            params.insert(
                "repoPath".into(),
                serde_json::Value::String(space.path.clone()),
            );
            params.insert(
                "refName".into(),
                serde_json::Value::String(ref_name.clone()),
            );
            let result = engine
                .client()
                .call(methods::SWITCH_REF, serde_json::Value::Object(params))
                .await;
            this.update(cx, |pickers, cx| {
                pickers.switching = None;
                match result {
                    Ok(_) => {
                        pickers.config.branch = Some(ref_name);
                        pickers.animate_close(cx);
                        pickers.ensure_refs(true, cx);
                    }
                    Err(err) => pickers.switch_error = Some(err.to_string()),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn pick_checkout(&mut self, kind: CheckoutKind, cx: &mut Context<Self>) {
        if kind == CheckoutKind::Local
            && self.config.checkout == CheckoutKind::NewWorktree
            && self.selected_ref_worktree().is_none()
            && self.selected_ref().is_some_and(|r| !r.current)
        {
            self.config.branch = None;
        }
        self.config.checkout = kind;
        self.animate_close(cx);
        cx.notify();
    }

    fn pick_harness(&mut self, harness: HarnessId, cx: &mut Context<Self>) {
        if self.harness_locked(cx) {
            return;
        }
        if self.title.is_none()
            && self.state.read(cx).selected_chat.is_some()
            && self.effective_harness(cx) != Some(harness)
        {
            let model = self.defaults.model_for(harness).map(|m| m.id.clone());
            let reasoning = self.defaults.reasoning_for(harness, model.as_deref());
            let options = model
                .as_deref()
                .and_then(|model| self.defaults.model_options_for(harness, model))
                .cloned()
                .unwrap_or_default();
            self.update_chat_config(cx, move |config| {
                config.harness = harness;
                config.model = model;
                config.reasoning = reasoning;
                config.model_options = options;
            });
        }
        if self.config.harness != Some(harness) {
            self.config.model = None;
            self.config.reasoning = None;
        }
        self.config.harness = Some(harness);
        if self.title.is_none() {
            self.defaults.harness = Some(harness);
            self.save_defaults();
        }
        self.model_scroll_base().set_offset(gpui::Point::default());
        self.ensure_models(harness, false, cx);

        self.active = self.selected_model_index(cx);
        cx.notify();
    }

    fn pick_model(&mut self, model_id: String, cx: &mut Context<Self>) {
        self.setting_menu = None;
        if self.title.is_some() {
            let settings = TitleSettings {
                harness: self.effective_harness(cx),
                model: Some(model_id),
            };
            self.title = Some(settings.clone());
            self.catalog_rev += 1;
            cx.emit(TitleModelPicked(settings));
            self.close(cx);
            return;
        }

        if self.state.read(cx).selected_chat.is_some() {
            self.update_chat_config(cx, move |config| config.model = Some(model_id));
        } else {
            self.config.model = Some(model_id.clone());
            self.config.reasoning = None;
            if let Some(harness) = self.effective_harness(cx) {
                let label = self
                    .models
                    .get(&harness)
                    .and_then(|l| l.ready())
                    .and_then(|models| models.iter().find(|m| m.id == model_id))
                    .map(|m| m.label.clone())
                    .unwrap_or_else(|| model_id.clone());
                self.defaults.remember_model(harness, model_id, label);
                self.save_defaults();
            }
        }
        cx.notify();
    }

    fn pick_reasoning(&mut self, level: ReasoningLevel, cx: &mut Context<Self>) {
        if self.state.read(cx).selected_chat.is_some() {
            self.update_chat_config(cx, move |config| config.reasoning = Some(level));
        } else {
            self.config.reasoning = Some(level);
            if let Some(harness) = self.effective_harness(cx) {
                let model = self.effective_model_id(cx).map(str::to_owned);
                self.defaults
                    .remember_reasoning(harness, model.as_deref(), level);
            } else {
                self.defaults.reasoning = Some(level);
            }
            self.save_defaults();
        }
        cx.notify();
    }

    fn pick_option(
        &mut self,
        option_id: String,
        choice_id: String,
        default: bool,
        cx: &mut Context<Self>,
    ) {
        if self.state.read(cx).selected_chat.is_some() {
            self.update_chat_config(cx, move |config| {
                if default {
                    config.model_options.remove(&option_id);
                } else {
                    config
                        .model_options
                        .insert(option_id, serde_json::Value::String(choice_id));
                }
            });
        } else if let Some(harness) = self.effective_harness(cx)
            && let Some(model) = self
                .selected_model(cx)
                .filter(|m| m.options.iter().any(|o| o.id == option_id))
                .map(|m| m.id.clone())
        {
            let options = self.defaults.model_options_mut(harness, &model);
            if default {
                options.remove(&option_id);
            } else {
                options.insert(option_id, serde_json::Value::String(choice_id));
            }
            self.save_defaults();
        }
        cx.notify();
    }

    fn update_chat_config(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut ChatConfig)) {
        let Some(chat_id) = self.state.read(cx).selected_chat.clone() else {
            return;
        };
        let resolved = self.resolved(cx);
        let Some(mut config) = resolved.chat_config() else {
            return;
        };

        if let Some(existing) = self
            .state
            .read(cx)
            .selected_chat_row()
            .and_then(|c| c.config.as_ref())
        {
            config.sandbox = existing.sandbox;
        }
        change(&mut config);

        if let Some(models) = self.models.get(&config.harness).and_then(|l| l.ready()) {
            let mut ladder = config
                .model
                .as_deref()
                .and_then(|id| models.iter().find(|m| m.id == id))
                .map(|m| m.reasoning_levels.clone())
                .unwrap_or_default();
            if ladder.is_empty()
                && let Some(descriptor) = self
                    .harnesses
                    .ready()
                    .and_then(|list| list.iter().find(|d| d.id == config.harness))
            {
                ladder = descriptor.reasoning_levels.clone();
            }
            if !ladder.is_empty() {
                config.reasoning = clamp_reasoning(config.reasoning, &ladder);
            }

            if let Some(model) = config
                .model
                .as_deref()
                .and_then(|id| models.iter().find(|m| m.id == id))
            {
                config.model_options =
                    offered_options(model, std::mem::take(&mut config.model_options));
            }
        }
        self.state.update(cx, |state, cx| {
            state.apply_chat_config(&chat_id, config.clone());
            cx.notify();
        });

        if self.state.read(cx).side_chat_unsaved() {
            return;
        }
        let Some(engine) = self.engine(cx) else {
            return;
        };
        self.mutate_task = Some(cx.spawn(async move |_, _| {
            let params = serde_json::json!({
                "op": "setChatConfig",
                "chatId": chat_id,
                "config": config,
            });
            if let Err(err) = engine.client().call(methods::MUTATE, params).await {
                tracing::warn!(error = %err, "setChatConfig mutate failed");
            }
        }));
    }

    fn trait_ladder(&self, cx: &App) -> Vec<ReasoningLevel> {
        let Some(model) = self.selected_model(cx) else {
            return Vec::new();
        };
        if !model.reasoning_levels.is_empty() {
            return model.reasoning_levels.clone();
        }
        self.effective_harness(cx)
            .and_then(|h| {
                self.harnesses
                    .ready()
                    .and_then(|list| list.iter().find(|d| d.id == h))
                    .map(|d| d.reasoning_levels.clone())
            })
            .unwrap_or_default()
    }

    fn rail_descriptors(&self, cx: &App) -> Vec<HarnessDescriptor> {
        let Some(list) = self.harnesses.ready() else {
            return Vec::new();
        };
        let mut descriptors = self.offered(list);
        if let Some(effective) = self.effective_harness(cx)
            && !descriptors.iter().any(|d| d.id == effective)
            && let Some(descriptor) = list.iter().find(|d| d.id == effective && d.installed)
        {
            descriptors.insert(0, descriptor.clone());
        }
        if self.harness_locked(cx) {
            let effective = self.effective_harness(cx);
            descriptors.retain(|d| Some(d.id) == effective);
        }
        descriptors
    }

    fn model_rows(&self, cx: &App) -> std::sync::Arc<Vec<ModelRowData>> {
        let key = ModelRowsKey {
            query: self.search.read(cx).text().trim().to_string(),
            rail: self.model_rail,
            effective: self.effective_harness(cx),
            locked: self.harness_locked(cx),
            catalog_rev: self.catalog_rev,
            selected: self.effective_model_id(cx).map(str::to_owned),
        };
        if let Some((cached_key, rows)) = self.model_rows_cache.borrow().as_ref()
            && *cached_key == key
        {
            return rows.clone();
        }
        let rows = std::sync::Arc::new(self.visible_model_rows(cx));
        *self.model_rows_cache.borrow_mut() = Some((key, rows.clone()));
        rows
    }

    fn visible_model_rows(&self, cx: &App) -> Vec<ModelRowData> {
        let effective = self.effective_harness(cx);
        let descriptors = self.rail_descriptors(cx);

        let favorites: std::collections::HashSet<(HarnessId, &str)> = self
            .defaults
            .favorites
            .iter()
            .map(|f| (f.harness, f.model.as_str()))
            .collect();
        let query = self.search.read(cx).text().trim().to_string();
        let mut rows = scoped_model_rows(
            &query,
            self.model_rail,
            effective,
            &descriptors,
            |harness| {
                self.models
                    .get(&harness)
                    .and_then(|l| l.ready())
                    .map(|models| models.as_slice())
            },
            |harness, model| favorites.contains(&(harness, model)),
        );

        if self.model_rail == ModelRail::Harness
            && let Some(harness) = effective
            && let Some(id) = self.effective_model_id(cx)
            && self
                .models
                .get(&harness)
                .and_then(Loadable::ready)
                .is_some_and(|models| !models.iter().any(|m| m.id == id))
            && let Some(descriptor) = descriptors.iter().find(|d| d.id == harness)
        {
            let label = self
                .selected_model_label(cx)
                .unwrap_or_else(|| id.to_owned());
            let query = query.to_lowercase();
            if query.is_empty()
                || id.to_lowercase().contains(&query)
                || label.to_lowercase().contains(&query)
            {
                rows.insert(
                    0,
                    ModelRowData {
                        harness,
                        harness_name: descriptor.name.clone().into(),
                        selected_only: true,
                        ambiguous: false,
                        model: Model {
                            id: id.into(),
                            label,
                            description: Some(
                                "Selected in this chat; absent from the current model list".into(),
                            ),
                            reasoning_levels: vec![],
                            options: vec![],
                        },
                    },
                );
            }
        }
        mark_ambiguous(&mut rows);
        rows
    }

    fn selected_model_index(&self, cx: &App) -> usize {
        let selected = self
            .effective_model_id(cx)
            .or_else(|| self.selected_model(cx).map(|m| m.id.as_str()));
        let effective = self.effective_harness(cx);
        self.model_rows(cx)
            .iter()
            .position(|row| {
                Some(row.harness) == effective && selected == Some(row.model.id.as_str())
            })
            .unwrap_or(0)
    }

    fn model_rows_len(&self, cx: &App) -> usize {
        self.model_rows(cx).len()
    }

    fn activate_model_row(&mut self, cx: &mut Context<Self>) {
        if self.setting_menu.is_some() {
            self.activate_setting_choice(cx);
        } else if self.compact_model_picker(cx) && self.compact_model_list {
            self.activate_model_index(self.active, cx);
        } else if let Some(index) = self.active.checked_sub(self.model_rows_len(cx)) {
            if let Some(group) = self.setting_groups(cx).get(index) {
                self.open_setting(SettingScope::Tray, group.id.clone(), cx);
            }
        } else {
            self.activate_model_index(self.active, cx);
        }
    }

    fn activate_model_index(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(row) = self.model_rows(cx).get(ix).cloned() else {
            return;
        };
        if row.selected_only {
            return;
        }
        if self.effective_harness(cx) != Some(row.harness) {
            if self.harness_locked(cx) {
                return;
            }
            self.pick_harness(row.harness, cx);
        }
        self.pick_model(row.model.id, cx);
        if self.compact_model_picker(cx) {
            self.compact_model_list = false;
            self.focus_on_mount = true;
        }
    }

    fn toggle_model_favorite(&mut self, harness: HarnessId, model: &str, cx: &mut Context<Self>) {
        self.reload_defaults();
        let keyboard_row = (self.compact_model_picker(cx) && self.compact_keyboard)
            .then(|| self.model_rows(cx).get(self.active).cloned())
            .flatten();
        self.defaults.toggle_favorite(harness, model);
        self.persist_defaults();
        self.catalog_rev += 1;

        self.active = self.selected_model_index(cx);

        if let Some(row) = keyboard_row {
            self.active = self
                .model_rows(cx)
                .iter()
                .position(|candidate| {
                    candidate.harness == row.harness && candidate.model.id == row.model.id
                })
                .unwrap_or(self.active);
            self.model_scroll
                .scroll_to_item(self.active, gpui::ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn filtered_ref_rows(&self, cx: &App) -> Vec<RepoRef> {
        let Some(refs) = self.refs.ready() else {
            return Vec::new();
        };
        let names: Vec<String> = refs.iter().map(|r| r.name.clone()).collect();
        let query = self.search.read(cx).text().to_string();
        popover::filter_indices(&query, &names)
            .into_iter()
            .map(|ix| refs[ix].clone())
            .collect()
    }

    fn selected_ref_index(&self, cx: &App) -> usize {
        let rows = self.filtered_ref_rows(cx);
        let selected = self
            .state
            .read(cx)
            .selected_chat_row()
            .and_then(|c| c.branch.clone())
            .or_else(|| self.config.branch.clone());
        let index = match selected {
            Some(name) => rows.iter().position(|r| r.name == name).unwrap_or(0),
            None => rows.iter().position(|r| r.current).unwrap_or(0),
        };
        index.min(MAX_REF_ROWS.saturating_sub(1))
    }

    fn selected_ref(&self) -> Option<&RepoRef> {
        let refs = self.refs.ready()?;
        match self.config.branch.as_deref() {
            Some(name) => refs.iter().find(|r| r.name == name),
            None => refs.iter().find(|r| r.current),
        }
    }

    fn effective_ref_name(&self) -> Option<String> {
        self.config
            .branch
            .clone()
            .or_else(|| self.selected_ref().map(|r| r.name.clone()))
    }

    fn display_ref(&self) -> Option<&RepoRef> {
        match self.refs {
            Loadable::Idle | Loadable::Loading => self.selected_ref().or(self.held_ref.as_ref()),
            _ => self.selected_ref(),
        }
    }

    fn display_ref_is_worktree(&self) -> bool {
        self.display_ref()
            .is_some_and(|row| row.worktree_path.is_some())
    }

    fn selected_ref_worktree(&self) -> Option<String> {
        self.selected_ref().and_then(|r| r.worktree_path.clone())
    }

    fn checkout_options(&self, _cx: &App) -> Vec<(CheckoutKind, &'static str, &'static str)> {
        let (local_label, local_icon) = if self.selected_ref_worktree().is_some() {
            ("Current worktree", crate::icons::WORKTREE)
        } else {
            ("Current checkout", crate::icons::FOLDER)
        };
        vec![
            (CheckoutKind::Local, local_label, local_icon),
            (
                CheckoutKind::NewWorktree,
                "New worktree",
                crate::icons::WORKTREE,
            ),
        ]
    }

    pub fn session_checkout_plan(&self, _cx: &App) -> CheckoutPlan {
        self.checkout_plan()
    }

    pub fn checkout_plan(&self) -> CheckoutPlan {
        match self.config.checkout {
            CheckoutKind::NewWorktree => CheckoutPlan::NewWorktree {
                base: self.effective_ref_name(),
            },
            CheckoutKind::Local => match self.selected_ref_worktree() {
                Some(path) => CheckoutPlan::ReuseWorktree {
                    path,
                    branch: self.effective_ref_name().unwrap_or_default(),
                },
                None => CheckoutPlan::CurrentCheckout {
                    branch: self.effective_ref_name(),
                },
            },
        }
    }

    fn checkout_label(&self) -> &'static str {
        match self.config.checkout {
            CheckoutKind::NewWorktree => "New worktree",
            CheckoutKind::Local => {
                if self.display_ref_is_worktree() {
                    "Current worktree"
                } else {
                    "Current checkout"
                }
            }
        }
    }

    fn ref_label(&self) -> SharedString {
        let name = self
            .config
            .branch
            .clone()
            .or_else(|| self.display_ref().map(|row| row.name.clone()));
        match (self.config.checkout, name) {
            (_, None) => SharedString::from("Select ref"),
            (CheckoutKind::NewWorktree, Some(name)) => SharedString::from(format!("From {name}")),
            (CheckoutKind::Local, Some(name)) => SharedString::from(name),
        }
    }

    fn project_rows(&self, cx: &App) -> Vec<ProjectRow> {
        let state = self.state.read(cx);
        let mut rows: Vec<ProjectRow> = Vec::new();
        for space in &state.spaces {
            let key = space_proto::view::project_key(space);
            if rows.iter().any(|row| row.key == key) {
                continue;
            }
            rows.push(ProjectRow {
                key,
                name: state.representative_space(space).display_name().to_string(),
            });
        }
        rows.sort_by_key(|row| (row.name.to_lowercase(), row.key.clone()));
        rows
    }

    fn filtered_project_rows(&self, cx: &App) -> Vec<ProjectRow> {
        let query = self.search.read(cx).text().to_string();
        let rows = self.project_rows(cx);
        let names: Vec<String> = rows.iter().map(|row| row.name.clone()).collect();
        popover::filter_indices(&query, &names)
            .into_iter()
            .map(|ix| rows[ix].clone())
            .collect()
    }

    fn selected_project_index(&self, cx: &App) -> usize {
        if self.state.read(cx).no_project {
            return self.project_rows(cx).len();
        }
        let selected = self
            .state
            .read(cx)
            .selected_space_row()
            .map(space_proto::view::project_key);
        selected
            .and_then(|key| self.project_rows(cx).iter().position(|row| row.key == key))
            .unwrap_or(NO_ACTIVE_ROW)
    }

    fn pick_project(&mut self, key: String, cx: &mut Context<Self>) {
        let space_id = {
            let state = self.state.read(cx);
            let Some(member) = state
                .spaces
                .iter()
                .find(|s| space_proto::view::project_key(s) == key)
            else {
                return;
            };
            let members = state.project_members(member);
            let selected = state.selected_space_row().map(|s| s.id.clone());
            let device = state.effective_device_id();
            members
                .iter()
                .find(|s| selected.as_deref() == Some(s.id.as_str()))
                .or_else(|| {
                    members
                        .iter()
                        .find(|s| device.as_deref() == Some(s.device_id.as_str()))
                })
                .or(members.first())
                .map(|s| s.id.clone())
        };
        if let Some(space_id) = space_id {
            self.pick_space(space_id, cx);
        }
    }

    fn pick_space(&mut self, space_id: String, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            s.auto_selected = true;
            s.select_space(Some(space_id), cx);
        });
        self.remember_project(cx);
        self.close(cx);
    }

    fn pick_no_project(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            s.auto_selected = true;
            s.select_space(None, cx);
        });
        self.remember_project(cx);
        self.close(cx);
    }

    fn remember_project(&mut self, cx: &App) {
        {
            let state = self.state.read(cx);
            self.defaults.project = state.selected_space.clone();
            self.defaults.no_project = state.no_project;
        }
        if let Some(dir) = &self.data_dir {
            if let Err(err) = self.defaults.save(dir) {
                tracing::warn!(error = %err, "composer-defaults save failed");
            }
        }
    }

    fn render_space_popover(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).for_popup();
        let rows = self.filtered_project_rows(cx);
        let selected = self
            .state
            .read(cx)
            .selected_space_row()
            .map(space_proto::view::project_key);
        let active = self.active;
        let no_project_index = rows.len();
        let scrollbar = popover::rail(self, "space-scrollbar", &theme, cx);
        let (spaces, profile): (Vec<Option<space_proto::Space>>, Option<String>) = {
            let state = self.state.read(cx);
            (
                rows.iter()
                    .map(|row| {
                        state
                            .spaces
                            .iter()
                            .find(|space| space_proto::view::project_key(space) == row.key)
                            .cloned()
                    })
                    .collect(),
                None,
            )
        };
        let icons: Vec<AnyElement> = rows
            .iter()
            .zip(&spaces)
            .map(|(row, space)| {
                self.project_icons.render(
                    &self.state,
                    space.as_ref(),
                    profile.clone(),
                    selected.as_deref() == Some(row.key.as_str()),
                    cx,
                )
            })
            .collect();
        let body: AnyElement = if rows.is_empty() {
            let empty: &str = if self.search.read(cx).text().is_empty() {
                "No projects yet."
            } else {
                "No projects match."
            };
            div()
                .p(px(Theme::SPACE_SM))
                .text_size(crate::typography::ui_rems(12.0))
                .text_color(theme.text_faint)
                .child(SharedString::from(empty.to_string()))
                .into_any_element()
        } else {
            popover::menu_scroll_host("space-list-host")
                .on_hover(cx.listener(Self::on_menu_list_hover))
                .child(popover::faded_menu_list(
                    &self.menu_scroll,
                    popover::menu_scroll_list("space-list", &self.menu_scroll)
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .max_h(px(self.list_budget(152.0)))
                        .children(rows.into_iter().zip(icons).enumerate().map(
                            |(ix, (row, art))| {
                                let label: SharedString = row.name.into();
                                let is_selected = selected.as_deref() == Some(row.key.as_str());
                                let key = row.key;
                                popover::picker_row(
                                    &theme,
                                    is_selected,
                                    ix == active,
                                    format!("space-row-{ix}"),
                                )
                                .id(("space-row", ix))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.pick_project(key.clone(), cx);
                                }))
                                .child(popover::picker_icon_slot(art))
                                .child(div().flex_1().min_w_0().truncate().child(label))
                            },
                        )),
                ))
                .children(scrollbar)
                .into_any_element()
        };
        let no_project = popover::picker_row(
            &theme,
            self.state.read(cx).no_project,
            active == no_project_index,
            "project-none".to_string(),
        )
        .id("project-none")
        .on_click(cx.listener(|this, _, _, cx| this.pick_no_project(cx)))
        .child(popover::picker_icon_slot(
            crate::icons::icon(crate::icons::CLOSE)
                .size(px(12.0))
                .text_color(theme.text_muted)
                .into_any_element(),
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child("Don't work in a project"),
        );

        let new_project = popover::picker_row(&theme, false, false, "project-new".to_string())
            .id("project-new")
            .on_click(cx.listener(|this, _, window, cx| {
                this.dismiss(cx);
                window.dispatch_action(Box::new(crate::shell::AddSpacePalette), cx);
            }))
            .child(popover::picker_icon_slot(
                crate::icons::icon(crate::icons::PLUS)
                    .size(px(12.0))
                    .text_color(theme.text_muted)
                    .into_any_element(),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(SharedString::from("New project")),
            );
        div()
            .flex()
            .flex_col()
            .child(self.search_box(&theme))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(body)
                    .child(popover::picker_divider())
                    .child(new_project)
                    .child(no_project),
            )
            .into_any_element()
    }

    fn on_search_submit(&mut self, cx: &mut Context<Self>) {
        if self.open_kind() == Some(PickerKind::Branch)
            && let Some(row) = self.filtered_ref_rows(cx).into_iter().nth(self.active)
        {
            self.pick_ref(row, cx);
        }
        if self.open_kind() == Some(PickerKind::Space) {
            let rows = self.filtered_project_rows(cx);
            if let Some(row) = rows.get(self.active) {
                self.pick_project(row.key.clone(), cx);
            } else if self.active == rows.len() {
                self.pick_no_project(cx);
            }
        }

        if self.open_kind() == Some(PickerKind::HarnessModel) {
            self.activate_model_row(cx);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &Window, cx: &mut Context<Self>) {
        self.cancel_setting_hover();

        if !self.open.is_open() {
            return;
        }
        if self.open_kind() == Some(PickerKind::HarnessModel) && self.compact_model_picker(cx) {
            self.compact_keyboard = event.keystroke.key != "escape";
            if self.compact_model_list
                && event.keystroke.modifiers.platform
                && event.keystroke.modifiers.shift
                && event.keystroke.key.eq_ignore_ascii_case("f")
            {
                if let Some(row) = self.model_rows(cx).get(self.active).cloned() {
                    self.toggle_model_favorite(row.harness, &row.model.id, cx);
                }
                cx.stop_propagation();
                return;
            }
        }
        if self.setting_menu.is_some() {
            match event.keystroke.key.as_str() {
                "escape" | "left" => {
                    self.setting_menu = None;
                    self.setting_bounds = None;
                }
                "up" | "down" => {
                    let count = self
                        .scope_groups(self.setting_scope, cx)
                        .into_iter()
                        .find(|g| Some(&g.id) == self.setting_menu.as_ref())
                        .map(|g| g.choices.len())
                        .unwrap_or(0);
                    self.setting_active = popover::menu_step(
                        Some(self.setting_active),
                        count,
                        if event.keystroke.key == "up" { -1 } else { 1 },
                    )
                    .unwrap_or(0);
                    self.setting_scroll.scroll_to_item(self.setting_active);
                }
                "enter" => self.activate_setting_choice(cx),
                _ => return,
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.open_kind() == Some(PickerKind::HarnessModel) && self.compact_model_picker(cx) {
            if !self.compact_model_list {
                self.compact_panel_key(event, cx);
                return;
            }
            if event.keystroke.key == "escape" {
                self.show_compact_panel(cx);
                cx.stop_propagation();
                return;
            }
        }
        if event.keystroke.key == "right"
            && !self.compact_model_picker(cx)
            && self.open_kind() == Some(PickerKind::HarnessModel)
            && self.active >= self.model_rows_len(cx)
        {
            self.activate_model_row(cx);
            cx.stop_propagation();
            return;
        }

        if self.open_kind() == Some(PickerKind::HarnessModel)
            && event.keystroke.modifiers.platform
            && let Some(n) = crate::settings::canonical_key(
                &event.keystroke.key,
                &crate::settings::key_equivalents(cx),
            )
            .and_then(|key| key.parse::<usize>().ok())
            && (1..=9).contains(&n)
        {
            self.activate_model_index(n - 1, cx);
            cx.notify();
            return;
        }
        let key = popover::classify_key(
            event.keystroke.key.as_str(),
            event.keystroke.modifiers.platform,
            event.keystroke.modifiers.control,
        );

        match key {
            MenuKey::Escape => {
                self.animate_close(cx);
                cx.notify();
                cx.stop_propagation();
            }
            MenuKey::Up | MenuKey::Down => {
                let delta = if key == MenuKey::Up { -1 } else { 1 };
                let count = match self.open_kind() {
                    Some(PickerKind::Branch) => self.filtered_ref_rows(cx).len().min(MAX_REF_ROWS),
                    Some(PickerKind::Checkout) => self.checkout_options(cx).len(),
                    Some(PickerKind::Access) => {
                        self.offered_access(cx).len() + usize::from(self.plan_offered(cx))
                    }

                    Some(PickerKind::HarnessModel) => {
                        self.model_rows_len(cx)
                            + if self.compact_model_picker(cx) {
                                0
                            } else {
                                self.setting_groups(cx).len()
                            }
                    }
                    Some(PickerKind::Space) => self.filtered_project_rows(cx).len() + 1,
                    None => 0,
                };
                let current = (self.active != NO_ACTIVE_ROW).then_some(self.active);
                self.active = popover::menu_step(current, count, delta).unwrap_or(0);

                if self.open_kind() == Some(PickerKind::HarnessModel)
                    && self.active < self.model_rows_len(cx)
                {
                    self.model_scroll
                        .scroll_to_item(self.active, gpui::ScrollStrategy::Nearest);
                }
                cx.notify();
                cx.stop_propagation();
            }
            MenuKey::Enter | MenuKey::ModEnter => {
                if self.open_kind() == Some(PickerKind::HarnessModel) {
                    self.activate_model_row(cx);
                } else if self.open_kind() == Some(PickerKind::Checkout) {
                    let kind = self
                        .checkout_options(cx)
                        .get(self.active)
                        .map_or(CheckoutKind::Local, |(kind, _, _)| *kind);
                    self.pick_checkout(kind, cx);
                } else if self.open_kind() == Some(PickerKind::Access) {
                    match self.offered_access(cx).get(self.active).copied() {
                        Some(mode) => self.pick_access(mode, cx),
                        None => self.toggle_plan(cx),
                    }
                } else {
                    self.on_search_submit(cx);
                }
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn menu_geometry(&self) -> popover::MenuGeometry {
        self.mounted_kind()
            .and_then(|kind| self.menu_geometry.get(&kind).copied())
            .unwrap_or(popover::MenuGeometry {
                height: 320.0,
                below: false,
            })
    }

    fn list_budget(&self, chrome: f32) -> f32 {
        (self.menu_geometry().height - chrome).clamp(0.0, 224.0)
    }

    fn measure_trigger(&self, kind: PickerKind, cx: &Context<Self>) -> impl IntoElement {
        let entity = cx.entity().downgrade();
        let compact = kind == PickerKind::HarnessModel && self.compact_model_picker(cx);

        let below = (self.title.is_some() || self.state.read(cx).selected_chat.is_none())
            && matches!(
                kind,
                PickerKind::HarnessModel
                    | PickerKind::Branch
                    | PickerKind::Checkout
                    | PickerKind::Access
            );
        gpui::canvas(
            move |bounds, window, cx| {
                let mut geometry = popover::menu_geometry(
                    f32::from(bounds.top()),
                    f32::from(bounds.bottom()),
                    f32::from(window.viewport_size().height),
                );
                let space_below = (f32::from(window.viewport_size().height - bounds.bottom())
                    - 14.0)
                    .clamp(0.0, 640.0);

                let prefer_below = below && space_below >= 180.0;
                if prefer_below {
                    geometry = popover::MenuGeometry {
                        height: space_below,
                        below: true,
                    };
                }

                if compact && !prefer_below {
                    geometry = popover::MenuGeometry {
                        height: (f32::from(bounds.top()) - 14.0).clamp(0.0, 640.0),
                        below: false,
                    };
                }
                entity
                    .update(cx, |this, cx| {
                        if kind == PickerKind::HarnessModel {
                            this.model_trigger_bounds = Some(bounds);
                        }
                        if this.menu_geometry.get(&kind) != Some(&geometry) {
                            this.menu_geometry.insert(kind, geometry);
                            cx.notify();
                        }
                    })
                    .ok();
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    #[allow(clippy::too_many_arguments)]
    fn model_chip_width(
        &mut self,
        window: &mut Window,
        label: &SharedString,
        suffix: Option<&SharedString>,
        label_loading: bool,
        fast: bool,
        cx: &App,
    ) -> f32 {
        const GAP: f32 = 6.0;
        let label_width = if label_loading {
            56.0
        } else {
            measure_chip_text(window, label)
        };
        let mut width = 2.0 * 6.0 + 16.0 + GAP + label_width;
        if let Some(suffix) = suffix {
            width += GAP + measure_chip_text(window, suffix);
        }
        if fast {
            width += GAP + 13.0;
        }
        let target = width.min(248.0);
        let (value, moving) = compact::ScalarTransition::sample(
            &mut self.chip_width,
            target,
            std::time::Instant::now(),
            cx.reduce_motion(),
        );
        self.chip_resizing = moving;
        if moving {
            window.request_animation_frame();
        }
        value
    }

    fn access_chip_width(
        &mut self,
        window: &mut Window,
        label: &SharedString,
        suffix: Option<&SharedString>,
        cx: &App,
    ) -> f32 {
        const GAP: f32 = 6.0;
        let label_width = measure_chip_text(window, label);
        let mut width = 2.0 * 10.0 + label_width;
        if let Some(suffix) = suffix {
            width += GAP + measure_chip_text(window, suffix);
        }
        let target = width.min(248.0);
        let (value, moving) = compact::ScalarTransition::sample(
            &mut self.access_chip_width,
            target,
            std::time::Instant::now(),
            cx.reduce_motion(),
        );
        self.access_chip_resizing = moving;
        if moving {
            window.request_animation_frame();
        }
        value
    }

    #[allow(clippy::too_many_arguments)]
    fn trigger_chip(
        &self,
        kind: PickerKind,
        label: SharedString,
        set: bool,
        chip_icon: Option<(&'static str, Option<gpui::Hsla>)>,

        icon_loading: bool,
        label_loading: bool,
        suffix: Option<(SharedString, Option<gpui::Hsla>)>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let base = match kind {
            PickerKind::Branch => "picker-branch",
            PickerKind::Checkout => "picker-checkout",
            PickerKind::Access => "picker-access",
            PickerKind::HarnessModel => "picker-model",
            PickerKind::Space => "picker-space",
        };

        let id: SharedString = format!("{base}-{}", cx.entity_id()).into();
        let open = self.open_kind() == Some(kind);
        let resizing = match kind {
            PickerKind::HarnessModel => self.chip_resizing,
            PickerKind::Access => self.access_chip_resizing,
            _ => false,
        };

        div()
            .relative()
            .child(self.measure_trigger(kind, cx))
            .id(id.clone())
            .h(px(32.0))
            .max_w(px(248.0))
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .px(px(if kind == PickerKind::HarnessModel {
                6.0
            } else {
                10.0
            }))
            .rounded(px(8.0))
            .text_size(crate::typography::ui_rems(12.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(motion::hover_blend(
                &id,
                if set {
                    theme.text.opacity(0.9)
                } else {
                    theme.text_muted
                },
                theme.text,
            ))
            .bg(if open {
                theme.element_hover
            } else {
                motion::hover_blend(&id, gpui::transparent_black(), theme.element_hover)
            })
            .on_hover(motion::hover_listener(id.clone()))
            .cursor_pointer()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _, _, _| {
                    this.open.note_trigger_press_matching(|open| *open == kind)
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.toggle(kind, window, cx)))
            .when(icon_loading, |el| {
                el.child(div().flex_none().child(crate::loaders::ring_spinner(
                    "picker-chip-loader",
                    14.0,
                    theme.text_muted,
                )))
            })
            .when_some(
                (!icon_loading).then_some(chip_icon).flatten(),
                |el, (path, tint)| {
                    el.child(
                        crate::icons::icon(path)
                            .size(px(16.0))
                            .text_color(tint.unwrap_or(theme.text_muted)),
                    )
                },
            )
            .when(label_loading, |el| {
                rolling(format!("{id}-label"), SharedString::default(), true);
                el.child(popover::skeleton_bar(56.0, cx.entity_id(), cx))
            })
            .when(!label_loading, |el| {
                let rolling = rolling(format!("{id}-label"), label.clone(), cx.reduce_motion());
                el.child(match rolling {
                    Some(rolling) => rolling,
                    None if resizing => {
                        resizing_chip_text(format!("{id}-label").into(), 1.0, None, label)
                    }
                    None => div().min_w_0().truncate().child(label).into_any_element(),
                })
            })
            .when_some(suffix, |el, (suffix_text, suffix_tint)| {
                let color = suffix_tint.unwrap_or(theme.text_muted.opacity(0.7));
                let rolling = rolling(
                    format!("{id}-suffix"),
                    suffix_text.clone(),
                    cx.reduce_motion(),
                );
                el.child(if let Some(rolling) = rolling {
                    div()
                        .flex()
                        .flex_shrink(1000.0)
                        .min_w_0()
                        .text_color(color)
                        .child(rolling)
                        .into_any_element()
                } else if resizing {
                    resizing_chip_text(
                        format!("{id}-suffix").into(),
                        1000.0,
                        Some(color),
                        suffix_text,
                    )
                } else {
                    div()
                        .flex_shrink(1000.0)
                        .min_w_0()
                        .text_color(color)
                        .truncate()
                        .child(suffix_text)
                        .into_any_element()
                })
            })
    }

    fn footer_chip(
        &self,
        kind: PickerKind,
        id: &'static str,
        icon_path: &'static str,
        label: SharedString,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let open = self.open_kind() == Some(kind);

        let id: SharedString = format!("{id}-{}", cx.entity_id()).into();
        div()
            .relative()
            .child(self.measure_trigger(kind, cx))
            .id(id.clone())
            .h(px(20.0))
            .max_w(px(280.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .px(px(8.0))
            .rounded(px(FOOTER_CHIP_RADIUS))
            .text_size(crate::typography::ui_rems(12.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(motion::hover_blend(
                &id,
                theme.text_muted.opacity(0.7),
                theme.text.opacity(0.8),
            ))
            .bg(if open {
                theme.element_hover
            } else {
                motion::hover_blend(&id, gpui::transparent_black(), theme.element_hover)
            })
            .on_hover(motion::hover_listener(id.clone()))
            .cursor_pointer()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _, _, _| {
                    this.open.note_trigger_press_matching(|open| *open == kind)
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.toggle(kind, window, cx)))
            .child(
                crate::icons::icon(icon_path)
                    .size(px(12.0))
                    .flex_none()
                    .text_color(theme.text_muted.opacity(0.7)),
            )
            .child(roll_text(format!("{id}-label"), label, cx.reduce_motion()))
            .child(
                crate::icons::icon(crate::icons::ALT_ARROW_DOWN)
                    .size(px(12.0))
                    .flex_none()
                    .text_color(theme.text_muted.opacity(0.5)),
            )
    }

    fn footer_label(icon_path: &'static str, label: SharedString, theme: &Theme) -> gpui::Div {
        Self::footer_label_shell(icon_path, theme)
            .max_w(px(160.0))
            .child(div().min_w_0().truncate().child(label))
    }

    fn footer_faded_label(
        id: &'static str,
        icon_path: &'static str,
        label: SharedString,
        theme: &Theme,
    ) -> gpui::Div {
        Self::footer_label_shell(icon_path, theme).child(crate::shell::sidebar_faded_label(
            id.into(),
            false,
            label,
        ))
    }

    fn footer_label_shell(icon_path: &'static str, theme: &Theme) -> gpui::Div {
        div()
            .h(px(20.0))
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .px(px(8.0))
            .text_size(crate::typography::ui_rems(12.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(theme.text_muted.opacity(0.6))
            .child(
                crate::icons::icon(icon_path)
                    .size(px(12.0))
                    .flex_none()
                    .text_color(theme.text_muted.opacity(0.6)),
            )
    }

    pub fn render_new_thread_target_selectors(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).clone();
        let closing = (self.open.closing_since(), self.menu_geometry().below);
        let mut overlay: Option<(PickerKind, AnyElement)> = match self.mounted_kind() {
            Some(PickerKind::Space) => {
                let content = self.render_space_popover(cx);
                Some((PickerKind::Space, self.popover_frame(280.0, content, cx)))
            }
            _ => None,
        };
        let project_label: SharedString = self
            .state
            .read(cx)
            .selected_space_row()
            .map(|s| s.display_name().to_string())
            .unwrap_or_else(|| "No project".to_string())
            .into();
        let project_chip = self.footer_chip(
            PickerKind::Space,
            "picker-project",
            crate::icons::FOLDER,
            project_label,
            &theme,
            cx,
        );
        div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .child(attach_overlay_end(
                project_chip,
                &mut overlay,
                PickerKind::Space,
                "project-popover",
                closing,
            ))
            .into_any_element()
    }

    pub fn render_new_thread_git_selectors(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let git = self
            .state
            .read(cx)
            .selected_space_row()
            .is_some_and(|space| space.git_detected);
        if !git {
            return None;
        }
        self.ensure_refs(false, cx);
        let theme = Theme::of(cx).clone();
        let closing = (self.open.closing_since(), self.menu_geometry().below);
        let mut overlay: Option<(PickerKind, AnyElement)> = match self.mounted_kind() {
            Some(PickerKind::Branch) => {
                let content = self.render_branch_popover(cx);
                Some((PickerKind::Branch, self.popover_frame(320.0, content, cx)))
            }
            Some(PickerKind::Checkout) => {
                let content = self.render_checkout_popover(cx);
                Some((PickerKind::Checkout, self.popover_frame(224.0, content, cx)))
            }
            _ => None,
        };
        let kind_icon = match (self.config.checkout, self.display_ref_is_worktree()) {
            (CheckoutKind::Local, false) => crate::icons::FOLDER,
            _ => crate::icons::WORKTREE,
        };
        let checkout_chip = self.footer_chip(
            PickerKind::Checkout,
            "picker-checkout",
            kind_icon,
            SharedString::from(self.checkout_label()),
            &theme,
            cx,
        );
        let branch_chip = self.footer_chip(
            PickerKind::Branch,
            "picker-branch",
            crate::icons::GIT_BRANCH,
            self.ref_label(),
            &theme,
            cx,
        );
        Some(
            workspace_footer_row()
                .child(attach_overlay_below(
                    branch_chip,
                    &mut overlay,
                    PickerKind::Branch,
                    "branch-popover",
                    closing,
                ))
                .child(attach_overlay_below(
                    checkout_chip,
                    &mut overlay,
                    PickerKind::Checkout,
                    "checkout-popover",
                    closing,
                ))
                .into_any_element(),
        )
    }

    pub fn render_footer(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = Theme::of(cx).clone();

        let (space, session, change_request) = {
            let state = self.state.read(cx);
            let space = state.selected_space_row().cloned();
            let session = state
                .selected_chat
                .as_ref()
                .and_then(|_| state.selected_chat_row().cloned());
            let change_request = session
                .as_ref()
                .and_then(|chat| state.change_request_for_chat(chat).cloned());
            (space, session, change_request)
        };
        let row = || workspace_footer_row().px(px(10.0));

        if let Some(chat) = &session {
            let Some(space) = space.as_ref().filter(|s| s.git_detected) else {
                return None;
            };
            let is_worktree = chat.cwd.as_deref().is_some_and(|cwd| cwd != space.path);
            let (icon_path, label) = if is_worktree {
                (crate::icons::WORKTREE, "Worktree")
            } else {
                (crate::icons::FOLDER, "Local checkout")
            };

            let left = div()
                .flex()
                .flex_row()
                .items_center()
                .min_w_0()
                .child(Self::footer_label(
                    icon_path,
                    SharedString::from(label),
                    &theme,
                ));
            let right = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .min_w_0()
                .child(Self::footer_faded_label(
                    "composer-session-branch",
                    crate::icons::GIT_BRANCH,
                    chat.branch
                        .clone()
                        .map(SharedString::from)
                        .unwrap_or_else(|| SharedString::from("No ref")),
                    &theme,
                ));

            return Some(
                row()
                    .pr_0()
                    .child(left)
                    .child(right)
                    .child(div().flex_1().min_w_0())
                    .when_some(change_request, |el, summary| {
                        el.child(div().flex_none().child(
                            crate::change_requests::pull_request_badge(
                                "composer-pull-request".into(),
                                summary,
                                crate::change_requests::ChangeRequestBadgeSurface::Composer,
                                Some(chat.device_id.clone()),
                                &theme,
                            ),
                        ))
                    })
                    .into_any_element(),
            );
        }

        let git = space.as_ref().is_some_and(|s| s.git_detected);
        if !git {
            return None;
        }

        self.ensure_refs(false, cx);
        let closing = (self.open.closing_since(), self.menu_geometry().below);
        let mut overlay: Option<(PickerKind, AnyElement)> = match self.mounted_kind() {
            Some(PickerKind::Branch) => {
                let content = self.render_branch_popover(cx);
                Some((PickerKind::Branch, self.popover_frame(320.0, content, cx)))
            }
            Some(PickerKind::Checkout) => {
                let content = self.render_checkout_popover(cx);
                Some((PickerKind::Checkout, self.popover_frame(224.0, content, cx)))
            }

            _ => None,
        };

        let ref_label = self.ref_label();
        let ref_chip = self.footer_chip(
            PickerKind::Branch,
            "picker-branch",
            crate::icons::GIT_BRANCH,
            ref_label,
            &theme,
            cx,
        );
        let kind_icon = match (self.config.checkout, self.display_ref_is_worktree()) {
            (CheckoutKind::Local, false) => crate::icons::FOLDER,
            _ => crate::icons::WORKTREE,
        };
        let kind_chip = self.footer_chip(
            PickerKind::Checkout,
            "picker-checkout",
            kind_icon,
            SharedString::from(self.checkout_label()),
            &theme,
            cx,
        );

        let left = div()
            .flex()
            .flex_row()
            .items_center()
            .min_w_0()
            .child(attach_overlay(
                kind_chip,
                &mut overlay,
                PickerKind::Checkout,
                "checkout-popover",
                closing,
            ));
        let right = div()
            .flex()
            .flex_row()
            .items_center()
            .min_w_0()
            .child(attach_overlay(
                ref_chip,
                &mut overlay,
                PickerKind::Branch,
                "branch-popover",
                closing,
            ));
        Some(row().child(left).child(right).into_any_element())
    }

    fn popover_frame(&self, width: f32, content: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).for_popup();
        popover::popover_card(&theme)
            .w(px(width))
            .max_h(px(self.menu_geometry().height))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.on_key_down(event, window, cx)
            }))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if this.is_open() && !this.focus.contains_focused(window, cx) {
                        window.focus(&this.focus, cx);
                    }
                }),
            )
            .on_mouse_down_out(
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    if this.setting_menu.is_some()
                        && this
                            .setting_bounds
                            .is_some_and(|bounds| bounds.contains(&event.position))
                    {
                        return;
                    }
                    this.dismiss(cx);
                    if this.focus.contains_focused(window, cx) {
                        window.blur();
                    }
                }),
            )
            .flex()
            .flex_col()
            .child(content)
            .into_any_element()
    }

    fn popover_frame_flush(
        &self,
        width: f32,
        content: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = Theme::of(cx).for_popup();
        popover::popover_card_flush(&theme)
            .w(px(width))
            .h(px(self.menu_geometry().height.min(self.open_model_height)))
            .when(self.compact_model_picker(cx), |el| {
                el.h(px(self.compact_motion.frame_height))
            })
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.on_key_down(event, window, cx)
            }))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if this.is_open() && !this.focus.contains_focused(window, cx) {
                        window.focus(&this.focus, cx);
                    }
                }),
            )
            .on_mouse_down_out(
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    if this.setting_menu.is_some()
                        && this
                            .setting_bounds
                            .is_some_and(|bounds| bounds.contains(&event.position))
                    {
                        return;
                    }
                    this.dismiss(cx);
                    if this.focus.contains_focused(window, cx) {
                        window.blur();
                    }
                }),
            )
            .flex()
            .flex_col()
            .child(content)
            .into_any_element()
    }

    fn search_box(&self, theme: &Theme) -> AnyElement {
        popover::search_input_frame(theme, self.search.clone().into_any_element())
            .into_any_element()
    }

    fn retry_row(
        &self,
        id: &'static str,
        message: &str,
        kind: PickerKind,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        popover::error_row(theme, message)
            .child(
                div()
                    .id(id)
                    .px(px(Theme::SPACE_SM))
                    .py(px(3.0))
                    .rounded(px(Theme::CONTROL_RADIUS))
                    .border_1()
                    .border_color(theme.border)
                    .text_color(theme.text)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.element_hover))
                    .on_click(cx.listener(move |this, _, _, cx| match kind {
                        PickerKind::Branch | PickerKind::Checkout => this.ensure_refs(true, cx),
                        PickerKind::HarnessModel => {
                            this.harnesses = Loadable::Idle;
                            this.models.clear();
                            this.model_refresh_errors.clear();
                            this.catalog_rev += 1;
                            this.ensure_harnesses(false, cx);
                        }

                        PickerKind::Space | PickerKind::Access => {}
                    }))
                    .child(SharedString::from("Retry")),
            )
            .into_any_element()
    }

    fn model_scroll_base(&self) -> gpui::ScrollHandle {
        self.model_scroll.0.borrow().base_handle.clone()
    }

    fn active_menu_scroll(&self) -> gpui::ScrollHandle {
        if self.mounted_kind() == Some(PickerKind::HarnessModel)
            && (self.model_rail != ModelRail::All || self.compact_model_list)
        {
            self.model_scroll_base()
        } else {
            self.menu_scroll.clone()
        }
    }

    fn on_menu_list_hover(
        &mut self,
        hovered: &bool,
        _window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.menu_bar.set_list_hovered(*hovered) {
            cx.notify();
        }
    }

    fn render_branch_popover(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).for_popup();
        if self.state.read(cx).selected_space_row().is_none() {
            return div()
                .p(px(Theme::SPACE_SM))
                .text_size(crate::typography::ui_rems(12.0))
                .text_color(theme.text_faint)
                .child(SharedString::from("No project selected"))
                .into_any_element();
        }
        let rows = self.filtered_ref_rows(cx);
        let total = rows.len();
        let shown = total.min(MAX_REF_ROWS);

        let session_branch = self
            .state
            .read(cx)
            .selected_chat_row()
            .and_then(|c| c.branch.clone());
        let switching = self.switching.clone();
        let scrollbar = popover::rail(self, "branch-scrollbar", &theme, cx);
        let body: AnyElement = match &self.refs {
            Loadable::Loading | Loadable::Idle => {
                popover::skeleton_rows("branch-skeleton", &theme, 4, cx.entity_id(), cx)
            }
            Loadable::Error(message) => {
                let message = message.clone();
                self.retry_row("branch-retry", &message, PickerKind::Branch, &theme, cx)
            }
            Loadable::Ready(_) if rows.is_empty() => div()
                .p(px(Theme::SPACE_SM))
                .text_size(crate::typography::ui_rems(12.0))
                .text_color(theme.text_faint)
                .child(SharedString::from("No refs found."))
                .into_any_element(),
            Loadable::Ready(_) => {
                let active = self.active;
                let selected = session_branch.or_else(|| self.config.branch.clone());
                popover::menu_scroll_host("branch-list-host")
                    .on_hover(cx.listener(Self::on_menu_list_hover))
                    .child(popover::faded_menu_list(
                        &self.menu_scroll,
                        popover::menu_scroll_list("branch-list", &self.menu_scroll)
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .max_h(px(self.list_budget(144.0)))
                            .children(rows.into_iter().take(MAX_REF_ROWS).enumerate().map(
                                |(ix, row)| {
                                    let label: SharedString = row.name.clone().into();
                                    let is_selected =
                                        selected.as_deref() == Some(row.name.as_str());

                                    let tag: Option<&'static str> = if row.current {
                                        Some("current")
                                    } else if row.worktree_path.is_some() {
                                        Some("worktree")
                                    } else {
                                        None
                                    };
                                    let is_switching =
                                        switching.as_deref() == Some(row.name.as_str());
                                    popover::picker_row(
                                        &theme,
                                        is_selected,
                                        ix == active,
                                        format!("branch-row-{ix}"),
                                    )
                                    .id(("branch-row", ix))
                                    .when(switching.is_some(), |el| el.opacity(0.55))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.pick_ref(row.clone(), cx);
                                    }))
                                    .child(div().flex_1().min_w_0().truncate().child(label))
                                    .when(is_switching, |el| {
                                        el.child(
                                            div()
                                                .flex_none()
                                                .text_size(crate::typography::ui_rems(10.0))
                                                .text_color(theme.text_muted)
                                                .child(SharedString::from("switching…")),
                                        )
                                    })
                                    .when_some(
                                        tag,
                                        |el, tag| {
                                            el.child(
                                                div()
                                                    .flex_none()
                                                    .text_size(crate::typography::ui_rems(10.0))
                                                    .text_color(theme.text_muted)
                                                    .child(SharedString::from(tag)),
                                            )
                                        },
                                    )
                                },
                            )),
                    ))
                    .children(scrollbar)
                    .into_any_element()
            }
        };
        let mut popover = div()
            .flex()
            .flex_col()
            .child(self.search_box(&theme))
            .child(body);

        if let Some(error) = &self.switch_error {
            popover = popover.child(
                popover::menu_section().child(
                    div()
                        .px(px(Theme::SPACE_SM))
                        .py(px(4.0))
                        .text_size(crate::typography::ui_rems(11.0))
                        .text_color(theme.danger.opacity(0.9))
                        .child(SharedString::from(error.clone())),
                ),
            );
        }
        if total > shown {
            popover = popover.child(
                popover::menu_section().child(
                    div()
                        .px(px(Theme::SPACE_SM))
                        .py(px(4.0))
                        .text_size(crate::typography::ui_rems(11.0))
                        .text_color(theme.text_faint)
                        .child(SharedString::from(format!(
                            "Showing {shown} of {total} refs"
                        ))),
                ),
            );
        }
        popover.into_any_element()
    }

    fn render_checkout_popover(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).for_popup();
        let options = self.checkout_options(cx);
        let active = self.active;
        let current = self.config.checkout;
        div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .children(
                options
                    .into_iter()
                    .enumerate()
                    .map(|(ix, (kind, label, icon_path))| {
                        let is_selected = current == kind;
                        popover::menu_row_nav(
                            &theme,
                            is_selected,
                            ix == active,
                            format!("checkout-row-{ix}"),
                        )
                        .id(("checkout-row", ix))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.pick_checkout(kind, cx);
                        }))
                        .child(
                            crate::icons::icon(icon_path)
                                .size(px(14.0))
                                .text_color(theme.text_muted),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(SharedString::from(label)),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_access_popover(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).for_popup();
        let modes = self.offered_access(cx);
        let current = self.effective_access(cx);
        let plan = self.plan_offered(cx).then(|| self.effective_plan(cx));

        let only = (modes.len() == 1)
            .then(|| self.effective_descriptor(cx).map(|d| d.name.clone()))
            .flatten()
            .map(|name| {
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .text_size(crate::typography::ui_rems(11.0))
                    .text_color(theme.text_muted)
                    .child(SharedString::from(format!(
                        "{name} can't ask before acting, so it always runs with {}.",
                        modes[0].label().to_lowercase()
                    )))
            });
        let active = self.active;
        let plan_row = plan.map(|on| {
            let ix = modes.len();
            popover::menu_row_nav(&theme, false, ix == active, "access-row-plan")
                .id("access-row-plan")
                .on_click(cx.listener(|this, _, _, cx| this.toggle_plan(cx)))
                .child(access_row_text(
                    "Plan mode",
                    "Explore and propose a plan before changing anything.",
                    &theme,
                ))
                .child(crate::settings::widgets::toggle_switch(
                    &theme,
                    on,
                    "access-plan-switch",
                ))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .children(modes.into_iter().enumerate().map(|(ix, mode)| {
                let selected = mode == current;
                popover::menu_row_nav(&theme, selected, ix == active, format!("access-row-{ix}"))
                    .id(("access-row", ix))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_access(mode, cx)))
                    .child(access_row_text(mode.label(), mode.description(), &theme))
                    .when(selected, |row| {
                        row.child(
                            crate::icons::icon(crate::icons::CHECK)
                                .size(px(14.0))
                                .flex_none()
                                .text_color(theme.text_muted),
                        )
                    })
            }))
            .when_some(only, |menu, note| menu.child(note))
            .when_some(plan_row, |menu, row| {
                menu.child(popover::menu_separator()).child(row)
            })
            .into_any_element()
    }

    fn access_chip(
        &mut self,
        theme: &Theme,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        if self.title.is_some() {
            return None;
        }
        if self.offered_access(cx).is_empty() {
            return None;
        }
        let mode = self.effective_access(cx);
        let plan = self
            .effective_plan(cx)
            .then(|| (SharedString::from("Plan"), Some(theme.accent)));
        let label: SharedString = mode.label().into();
        let chip_width =
            self.access_chip_width(window, &label, plan.as_ref().map(|(text, _)| text), cx);
        Some(
            self.trigger_chip(
                PickerKind::Access,
                label,
                false,
                None,
                false,
                false,
                plan,
                theme,
                cx,
            )
            .w(px(chip_width))
            .flex_none(),
        )
    }

    fn render_harness_model_popover(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let compact = self.compact_model_picker(cx);
        let height = self.menu_geometry().height.min(self.open_model_height);
        let (list_height, tray_height) = model_menu_budgets(height, self.setting_groups(cx).len());
        let list_height = if compact {
            compact::compact_list_height(self.model_rows_len(cx))
                .min((height - compact::LIST_HEADER - 2.0).max(0.0))
        } else {
            list_height
        };

        let theme = Theme::of(cx).for_popup();

        match &self.harnesses {
            Loadable::Loading | Loadable::Idle => {
                return div()
                    .h(px(list_height))
                    .p(px(8.0))
                    .child(popover::skeleton_menu_rows(
                        "harness-skeleton",
                        &theme,
                        5,
                        cx.entity_id(),
                        cx,
                    ))
                    .into_any_element();
            }
            Loadable::Error(message) => {
                let message = message.clone();
                return div()
                    .h(px(list_height))
                    .p(px(8.0))
                    .child(self.retry_row(
                        "harness-retry",
                        &message,
                        PickerKind::HarnessModel,
                        &theme,
                        cx,
                    ))
                    .into_any_element();
            }
            Loadable::Ready(_) => {}
        }

        let effective = self.effective_harness(cx);
        let model_scroll = self.model_scroll.clone();
        let query = self.search.read(cx).text().trim().to_string();
        let searching = !query.is_empty();
        let favorites_view = self.model_rail == ModelRail::Favorites;
        let descriptors = self.rail_descriptors(cx);

        if descriptors.is_empty() {
            return div()
                .p(px(16.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.0))
                .child(
                    crate::icons::icon(crate::icons::TERMINAL)
                        .size(px(20.0))
                        .text_color(theme.text_muted),
                )
                .child(
                    div()
                        .text_size(crate::typography::ui_rems(13.0))
                        .text_color(theme.text)
                        .child(SharedString::from("No agents available")),
                )
                .child(
                    div()
                        .text_size(crate::typography::ui_rems(12.0))
                        .text_color(theme.text_muted)
                        .text_center()
                        .child(SharedString::from(
                            "Enable an installed agent in Settings → Providers, \
                             or install an agent CLI.",
                        )),
                )
                .into_any_element();
        }
        let rows = self.model_rows(cx);

        let mut tabs = div()
            .flex_none()
            .h(px(40.0))
            .px(px(popover::CARD_INSET))
            .border_b_1()
            .border_color(crate::theme::hairline(0.08))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0));
        tabs = tabs.child(
            div()
                .id("model-tab-favorites")
                .role(gpui::Role::Tab)
                .aria_label("Starred")
                .aria_selected(favorites_view)
                .relative()
                .w(px(32.0))
                .h(px(32.0))
                .rounded(px(popover::MENU_ITEM_RADIUS))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(!favorites_view, |el| {
                    el.hover(|s| s.bg(crate::theme::ink(0.06)))
                })
                .tooltip(crate::settings::widgets::text_tooltip("Starred"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.setting_menu = None;
                    this.model_rail = ModelRail::Favorites;

                    this.active = this.selected_model_index(cx);
                    this.model_scroll_base().set_offset(gpui::Point::default());
                    this.model_scroll
                        .scroll_to_item(this.active, gpui::ScrollStrategy::Nearest);
                    cx.notify();
                }))
                .child(
                    crate::icons::icon(crate::icons::STAR_BOLD)
                        .size(px(15.0))
                        .text_color(if favorites_view {
                            theme.text
                        } else {
                            theme.text_muted
                        }),
                )
                .when(favorites_view, |el| el.child(tab_indicator(theme.accent))),
        );
        for (ix, descriptor) in descriptors.iter().enumerate() {
            let harness = descriptor.id;
            let is_viewed = !favorites_view && effective == Some(harness);
            let (icon_path, tint) = harness_brand_icon(harness);
            let name: SharedString = descriptor.name.clone().into();
            tabs =
                tabs.child(
                    div()
                        .id(("harness-tab", ix))
                        .role(gpui::Role::Tab)
                        .aria_label(name.clone())
                        .aria_selected(is_viewed)
                        .relative()
                        .w(px(32.0))
                        .h(px(32.0))
                        .rounded(px(popover::MENU_ITEM_RADIUS))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .when(!is_viewed, |el| el.hover(|s| s.bg(crate::theme::ink(0.06))))
                        .tooltip(crate::settings::widgets::text_tooltip(name.clone()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.setting_menu = None;
                            this.model_rail = ModelRail::Harness;
                            this.pick_harness(harness, cx);
                            cx.notify();
                        }))
                        .child(crate::icons::icon(icon_path).size(px(16.0)).text_color(
                            tint.unwrap_or(if is_viewed {
                                theme.text
                            } else {
                                theme.text_muted
                            }),
                        ))
                        .when(is_viewed, |el| el.child(tab_indicator(theme.accent))),
                );
        }

        if compact {
            tabs = self.compact_model_back_header(cx);
        }

        let search_row = div()
            .flex_none()
            .h(px(40.0))
            .px(px(10.0))
            .border_b_1()
            .border_color(crate::theme::hairline(0.08))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(
                crate::icons::icon(crate::icons::MAGNIFER)
                    .size(px(14.0))
                    .flex_none()
                    .text_color(theme.text_muted),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(crate::typography::ui_rems(13.0))
                    .child(self.search.clone()),
            );

        let effective_models = effective.and_then(|h| self.models.get(&h));
        let model_list: Option<AnyElement> = if !rows.is_empty() {
            let entity = cx.entity();
            let row_data = rows.clone();
            Some(
                gpui::uniform_list(
                    "model-menu-scroll",
                    rows.len(),
                    move |range, _window, app| {
                        entity.update(app, |this, cx| {
                            range
                                .filter_map(|ix| {
                                    row_data
                                        .get(ix)
                                        .map(|row| this.render_model_row(ix, row, cx))
                                })
                                .collect::<Vec<AnyElement>>()
                        })
                    },
                )
                .size_full()
                .px(px(popover::CARD_INSET))
                .track_scroll(&model_scroll)
                .into_any_element(),
            )
        } else {
            None
        };
        let list_children: Vec<AnyElement> = if !rows.is_empty() {
            Vec::new()
        } else if searching {
            vec![empty_list_note(&theme, "No models found")]
        } else if favorites_view {
            vec![empty_list_note(
                &theme,
                "No starred models yet — hit a row's star",
            )]
        } else {
            match effective_models {
                Some(Loadable::Error(message)) => {
                    let message = message.clone();
                    vec![self.retry_row(
                        "model-retry",
                        &message,
                        PickerKind::HarnessModel,
                        &theme,
                        cx,
                    )]
                }
                _ => vec![popover::skeleton_menu_rows(
                    "model-skeleton",
                    &theme,
                    5,
                    cx.entity_id(),
                    cx,
                )],
            }
        };

        let refresh_error = effective
            .and_then(|harness| self.model_refresh_errors.get(&harness))
            .filter(|_| !rows.is_empty())
            .cloned()
            .map(|message| {
                self.retry_row(
                    "model-refresh-retry",
                    &message,
                    PickerKind::HarnessModel,
                    &theme,
                    cx,
                )
            });

        let model_scrollbar = popover::rail(self, "model-scrollbar", &theme, cx);
        let list_host = div()
            .id("model-list-scroll-host")
            .relative()
            .flex_none()
            .h(px(list_height))
            .py(px(popover::CARD_INSET))
            .bg(crate::theme::ink(0.02))
            .on_hover(cx.listener(Self::on_menu_list_hover))
            .child(match model_list {
                Some(list) => {
                    popover::faded_menu_list(&self.model_scroll_base(), list).into_any_element()
                }

                None => div()
                    .id("model-menu-scroll")
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .px(px(popover::CARD_INSET))
                    .children(list_children)
                    .into_any_element(),
            })
            .children(model_scrollbar);

        let has_tray = !compact
            && self.title.is_none()
            && (!self.trait_ladder(cx).is_empty()
                || self
                    .selected_model(cx)
                    .is_some_and(|m| !m.options.is_empty()));
        let tray: Option<AnyElement> = has_tray.then(|| {
            let sections = self.render_traits_sections(cx);
            div()
                .id("model-traits-tray")
                .flex_none()
                .border_t_1()
                .border_color(crate::theme::hairline(0.08))
                .h(px(tray_height))
                .overflow_y_scroll()
                .px(px(popover::CARD_INSET))
                .child(sections)
                .into_any_element()
        });

        div()
            .flex()
            .flex_col()
            .child(tabs)
            .child(search_row)
            .children(refresh_error)
            .child(list_host)
            .children(tray)
            .into_any_element()
    }

    fn render_model_row(
        &mut self,
        ix: usize,
        row: &ModelRowData,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.compact_model_picker(cx) {
            return self.render_compact_model_row(ix, row, cx);
        }
        let theme = Theme::of(cx).for_popup();
        let effective = self.effective_harness(cx);
        let is_selected = Some(row.harness) == effective
            && self
                .effective_model_id(cx)
                .or_else(|| self.selected_model(cx).map(|m| m.id.as_str()))
                == Some(row.model.id.as_str());
        let is_active = ix == self.active;
        let is_fav = self.defaults.is_favorite(row.harness, &row.model.id);
        let (icon_path, tint) = harness_brand_icon(row.harness);
        let label: SharedString = row.model.label.clone().into();
        let harness_name = row.harness_name.clone();
        let harness = row.harness;
        let star_model = row.model.id.clone();

        let attribution: Option<SharedString> = row
            .model
            .description
            .as_deref()
            .map(str::trim)
            .filter(|d| {
                row.ambiguous && !d.is_empty() && !d.eq_ignore_ascii_case(harness_name.as_ref())
            })
            .map(|d| SharedString::from(d.to_owned()));
        let compact = self.model_rail == ModelRail::Harness;
        let mut el = div()
            .id(("model-row", ix))
            .px(px(8.0))
            .py(px(if compact { 5.0 } else { 6.0 }))
            .rounded(px(popover::MENU_ITEM_RADIUS))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .cursor_pointer();

        if is_selected {
            el = el
                .bg(crate::theme::card_selected_bg())
                .shadow(crate::theme::card_selected_shadows());
        } else if is_active {
            el = el.bg(crate::theme::ink(0.05));
        }
        el = el.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            if *hovered && this.active != ix {
                this.active = ix;
                cx.notify();
            }
        }));

        let body: AnyElement = if compact {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_none()
                        .max_w_full()
                        .truncate()
                        .text_size(crate::typography::ui_rems(12.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(label),
                )
                .when_some(attribution, |el, attribution| {
                    el.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(crate::typography::ui_rems(11.0))
                            .text_color(theme.text_muted)
                            .child(attribution),
                    )
                })
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(crate::typography::ui_rems(12.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(label),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            crate::icons::icon(icon_path)
                                .size(px(11.0))
                                .flex_none()
                                .text_color(tint.unwrap_or(theme.text_muted)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(crate::typography::ui_rems(11.0))
                                .text_color(theme.text_muted)
                                .child(harness_name),
                        )
                        .when_some(attribution, |el, attribution| {
                            el.child(
                                div()
                                    .flex_none()
                                    .text_size(crate::typography::ui_rems(11.0))
                                    .text_color(theme.text_muted)
                                    .child(SharedString::from("·")),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(crate::typography::ui_rems(11.0))
                                    .text_color(theme.text_muted)
                                    .child(attribution),
                            )
                        }),
                )
                .into_any_element()
        };
        el = el
            .on_click(cx.listener(move |this, _, _, cx| {
                this.activate_model_index(ix, cx);
            }))
            .child(body);
        if ix < 9 {
            let key = crate::settings::bound_key(&(ix + 1).to_string());
            el = el.child(popover::kbd_hint(&theme, &format!("⌘{key}")));
        }

        let configurable =
            self.title.is_none() && configured_in_place(&row.model) && !row.selected_only;
        let card_open = configurable && self.config_row == Some(ix);
        if configurable {
            let entity = cx.entity().downgrade();
            let exit_entity = cx.entity().downgrade();
            el = el.relative().child(
                gpui::canvas(
                    move |bounds, window, cx| {
                        let left = bounds.right() + px(CONFIG_CARD_WIDTH + 12.0)
                            > window.viewport_size().width;
                        let _ = entity.update(cx, |this, cx| {
                            if this.config_on_left != left {
                                this.config_on_left = left;
                                cx.notify();
                            }
                        });
                    },
                    move |trigger, _, window, _| {
                        if !card_open {
                            return;
                        }
                        window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _, cx| {
                            if phase != gpui::DispatchPhase::Bubble {
                                return;
                            }
                            let _ = exit_entity.update(cx, |this, cx| {
                                if this.config_row != Some(ix) {
                                    return;
                                }
                                let pointer = event.position;

                                let in_choices = this.setting_scope == SettingScope::Card
                                    && this.setting_menu.is_some()
                                    && this.setting_hover.contains_pointer(
                                        gpui::Bounds::default(),
                                        this.setting_bounds,
                                        pointer,
                                        this.setting_on_left,
                                    );
                                if this.config_bounds.is_some_and(|b| b.contains(&pointer)) {
                                    this.config_grace = None;
                                }
                                let in_grace =
                                    this.config_grace.is_some_and(|b| b.contains(&pointer));
                                if in_choices
                                    || in_grace
                                    || this.config_hover.contains_pointer(
                                        trigger,
                                        this.config_bounds,
                                        pointer,
                                        this.config_on_left,
                                    )
                                {
                                    return;
                                }
                                this.close_config();
                                cx.notify();
                            });
                        });
                    },
                )
                .absolute()
                .inset_0(),
            );
            if card_open {
                let card = self.render_config_card(cx);
                el = el.child(popover::nested_menu(
                    format!("model-config-{ix}"),
                    card,
                    self.config_on_left,
                ));
            }
        }

        let star_hint: SharedString = if is_fav {
            format!("Remove {} from favorites", row.model.label)
        } else {
            format!("Add {} to favorites", row.model.label)
        }
        .into();
        el = el.child(
            div()
                .id(("model-star", ix))
                .flex_none()
                .w(px(22.0))
                .h(px(22.0))
                .rounded(px(popover::MENU_ITEM_RADIUS))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(crate::theme::ink(0.08)))
                .role(gpui::Role::Button)
                .aria_label(star_hint.clone())
                .aria_toggled(if is_fav {
                    gpui::Toggled::True
                } else {
                    gpui::Toggled::False
                })
                .tooltip(crate::settings::widgets::text_tooltip(star_hint.clone()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_model_favorite(harness, &star_model, cx);
                }))
                .child(
                    crate::icons::icon(if is_fav {
                        crate::icons::STAR_BOLD
                    } else {
                        crate::icons::STAR
                    })
                    .size(px(13.0))
                    .text_color(if is_fav {
                        theme.warning
                    } else {
                        theme.text_muted
                    }),
                ),
        );
        if !configurable {
            return div().pb(px(2.0)).child(el).into_any_element();
        }

        div()
            .id(("model-config-hover", ix))
            .pb(px(2.0))
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                if *hovered {
                    let pointer = window.mouse_position();
                    let action = this.config_hover.enter(
                        this.config_row.as_ref(),
                        &ix,
                        pointer,
                        this.config_bounds,
                        this.config_on_left,
                    );
                    this.apply_config_hover(action, ix, pointer, cx);
                } else {
                    this.config_hover.leave(&ix);
                }
            }))
            .on_mouse_move(
                cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    let action = this.config_hover.moved(
                        this.config_row.as_ref(),
                        &ix,
                        event.position,
                        this.config_bounds,
                        this.config_on_left,
                    );
                    this.apply_config_hover(action, ix, event.position, cx);
                }),
            )
            .child(el)
            .into_any_element()
    }

    fn render_config_card(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).for_popup();
        let Some(row) = self.card_row(cx) else {
            return div().into_any_element();
        };
        let settings = self.render_setting_rows(SettingScope::Card, cx);
        let toggles: Vec<AnyElement> = self
            .card_groups(cx)
            .into_iter()
            .filter(is_toggle)
            .enumerate()
            .map(|(i, group)| {
                let on = group.choices.iter().any(|c| c.selected && !c.default);
                let label = SharedString::from(group.label.clone());
                popover::menu_row_nav(&theme, false, false, format!("card-toggle-{i}"))
                    .id(("card-toggle", i))
                    .h(px(30.0))
                    .py(px(0.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_card_option(group.clone(), cx);
                        cx.stop_propagation();
                    }))
                    .child(div().flex_1().child(label))
                    .child(crate::settings::widgets::toggle_switch(
                        &theme,
                        on,
                        format!("model-card-{i}"),
                    ))
                    .into_any_element()
            })
            .collect();
        let entity = cx.entity().downgrade();
        popover::popover_card(&theme)
            .w(px(CONFIG_CARD_WIDTH))
            .relative()
            .child(
                div()
                    .px(px(8.0))
                    .pt(px(6.0))
                    .text_size(crate::typography::ui_rems(12.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.text)
                    .child(SharedString::from(row.model.label.clone())),
            )
            .child(settings)
            .when(!toggles.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .pb(px(popover::CARD_INSET))
                        .children(toggles),
                )
            })
            .child(
                gpui::canvas(
                    move |bounds, _, cx| {
                        let _ = entity.update(cx, |this, _| this.config_bounds = Some(bounds));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }

    fn setting_groups(&self, cx: &App) -> Vec<SettingGroup> {
        if self.title.is_some() {
            return Vec::new();
        }
        if self.selected_model(cx).is_some_and(configured_in_place) {
            return if self.compact_model_picker(cx) {
                card_order(self.live_groups(cx))
            } else {
                Vec::new()
            };
        }
        self.live_groups(cx)
    }

    fn live_groups(&self, cx: &App) -> Vec<SettingGroup> {
        build_setting_groups(
            self.trait_ladder(cx),
            self.effective_reasoning(cx),
            self.selected_model(cx),
            &self.explicit_options(cx),
        )
    }

    fn scope_groups(&self, scope: SettingScope, cx: &App) -> Vec<SettingGroup> {
        match scope {
            SettingScope::Tray => self.setting_groups(cx),
            SettingScope::Card => self.card_groups(cx),
        }
    }

    fn card_row(&self, cx: &App) -> Option<ModelRowData> {
        self.config_row
            .and_then(|ix| self.model_rows(cx).get(ix).cloned())
            .filter(|row| {
                self.title.is_none() && !row.selected_only && configured_in_place(&row.model)
            })
    }

    fn row_is_selected(&self, row: &ModelRowData, cx: &App) -> bool {
        Some(row.harness) == self.effective_harness(cx)
            && self
                .effective_model_id(cx)
                .or_else(|| self.selected_model(cx).map(|m| m.id.as_str()))
                == Some(row.model.id.as_str())
    }

    fn card_groups(&self, cx: &App) -> Vec<SettingGroup> {
        let Some(row) = self.card_row(cx) else {
            return Vec::new();
        };
        if self.row_is_selected(&row, cx) {
            return card_order(self.live_groups(cx));
        }
        let levels = if row.model.reasoning_levels.is_empty() {
            self.harnesses
                .ready()
                .and_then(|list| list.iter().find(|d| d.id == row.harness))
                .map(|d| d.reasoning_levels.clone())
                .unwrap_or_default()
        } else {
            row.model.reasoning_levels.clone()
        };
        let reasoning = clamp_reasoning(self.effective_reasoning(cx), &levels);
        let selections = offered_options(
            &row.model,
            self.defaults
                .model_options_for(row.harness, &row.model.id)
                .cloned()
                .unwrap_or_default(),
        );
        card_order(build_setting_groups(
            levels,
            reasoning,
            Some(&row.model),
            &selections,
        ))
    }

    fn select_card_model(&mut self, cx: &mut Context<Self>) {
        if let Some(ix) = self.config_row
            && let Some(row) = self.card_row(cx)
            && !self.row_is_selected(&row, cx)
        {
            self.activate_model_index(ix, cx);
        }
    }

    fn open_config(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.config_hover.cancel();
        self.config_hover.reset();
        if self.setting_scope == SettingScope::Card {
            self.setting_menu = None;
            self.setting_bounds = None;
        }
        self.config_row = Some(ix);
        self.config_bounds = None;
        cx.notify();
    }

    fn close_config(&mut self) {
        self.config_hover.cancel();
        self.config_hover.reset();
        self.config_row = None;
        self.config_bounds = None;
        self.config_grace = None;
        if self.setting_scope == SettingScope::Card {
            self.setting_menu = None;
            self.setting_bounds = None;
        }
    }

    fn apply_config_hover(
        &mut self,
        action: popover::HoverAction,
        ix: usize,
        pointer: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        match action {
            popover::HoverAction::None => {}
            popover::HoverAction::Open => {
                self.open_config(ix, cx);
                self.config_hover.record_origin(pointer);
            }
            popover::HoverAction::Defer => {
                let source = self.config_row;
                self.config_hover.defer(cx, move |this, cx| {
                    if this.is_open()
                        && this.config_row == source
                        && this.config_hover.pending() == Some(&ix)
                    {
                        this.open_config(ix, cx);
                        this.config_hover.record_origin(pointer);
                    }
                });
            }
        }
    }

    fn cancel_setting_hover(&mut self) {
        self.setting_hover.cancel();
    }

    fn hover_setting(
        &mut self,
        scope: SettingScope,
        id: ModelSetting,
        index: usize,
        pointer: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .setting_menu
            .as_ref()
            .filter(|_| self.setting_scope == scope);
        let action = self.setting_hover.enter(
            current,
            &id,
            pointer,
            self.setting_bounds,
            self.setting_on_left,
        );
        self.apply_setting_hover(scope, action, id, index, pointer, cx);
    }

    fn apply_setting_hover(
        &mut self,
        scope: SettingScope,
        action: popover::HoverAction,
        id: ModelSetting,
        index: usize,
        pointer: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        match action {
            popover::HoverAction::None => {}
            popover::HoverAction::Open => {
                if scope == SettingScope::Tray {
                    self.active = index;
                }
                self.open_setting(scope, id, cx);
                self.setting_hover.record_origin(pointer);
            }
            popover::HoverAction::Defer => {
                let source = self.setting_menu.clone();
                self.setting_hover.defer(cx, move |this, cx| {
                    if this.is_open()
                        && this.setting_menu == source
                        && this.setting_hover.pending() == Some(&id)
                    {
                        if scope == SettingScope::Tray {
                            this.active = index;
                        }
                        this.open_setting(scope, id, cx);
                        this.setting_hover.record_origin(pointer);
                    }
                });
            }
        }
    }

    fn open_setting(&mut self, scope: SettingScope, id: ModelSetting, cx: &mut Context<Self>) {
        self.cancel_setting_hover();
        self.setting_hover.reset();
        self.setting_active = self
            .scope_groups(scope, cx)
            .iter()
            .find(|g| g.id == id)
            .and_then(|g| g.choices.iter().position(|c| c.selected))
            .unwrap_or(0);
        self.setting_scope = scope;
        self.setting_menu = Some(id);
        self.setting_bounds = None;
        self.setting_scroll = gpui::ScrollHandle::new();
        self.setting_scroll.scroll_to_item(self.setting_active);
        cx.notify();
    }

    fn activate_setting_choice(&mut self, cx: &mut Context<Self>) {
        let scope = self.setting_scope;
        let Some(group) = self
            .scope_groups(scope, cx)
            .into_iter()
            .find(|g| Some(&g.id) == self.setting_menu.as_ref())
        else {
            return;
        };
        let Some(choice) = group.choices.get(self.setting_active) else {
            return;
        };
        if scope == SettingScope::Card {
            self.config_grace = self.setting_bounds;
            self.select_card_model(cx);
        }
        match group.id {
            ModelSetting::Reasoning => {
                if let Some(level) = choice.reasoning {
                    self.pick_reasoning(level, cx);
                }
            }
            ModelSetting::Option(id) => {
                self.pick_option(id, choice.value.clone(), choice.default, cx)
            }
        }
        self.setting_menu = None;
        self.setting_bounds = None;
        cx.notify();
    }

    fn toggle_card_option(&mut self, group: SettingGroup, cx: &mut Context<Self>) {
        let ModelSetting::Option(id) = group.id else {
            return;
        };
        let Some(next) = group.choices.into_iter().find(|c| !c.selected) else {
            return;
        };
        self.select_card_model(cx);
        self.pick_option(id, next.value, next.default, cx);
    }

    fn render_traits_sections(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.render_setting_rows(SettingScope::Tray, cx)
    }

    fn render_setting_rows(&mut self, scope: SettingScope, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::of(cx).for_popup();
        let tray = scope == SettingScope::Tray;
        let base_index = if tray {
            self.model_rows_len(cx)
        } else {
            NO_ACTIVE_ROW / 2
        };
        let (row_id, hover_id, choice_id, key) = if tray {
            (
                "model-setting",
                "model-setting-hover",
                "setting-choice",
                "model",
            )
        } else {
            (
                "card-setting",
                "card-setting-hover",
                "card-setting-choice",
                "card",
            )
        };
        let mut rows = Vec::new();
        let groups = self
            .scope_groups(scope, cx)
            .into_iter()
            .filter(|g| tray || !is_toggle(g));
        for (ix, group) in groups.enumerate() {
            if tray
                && self.compact_model_picker(cx)
                && !Self::compact_option_visible(&group.id, &self.compact_hidden_options(cx))
            {
                continue;
            }
            let open = self.setting_scope == scope && self.setting_menu.as_ref() == Some(&group.id);
            let value = group
                .choices
                .iter()
                .find(|c| c.selected)
                .map(|c| c.label.clone())
                .unwrap_or_default();
            let id = group.id.clone();
            let outside_id = id.clone();
            let move_id = id.clone();
            let exit_id = id.clone();
            let exit_entity = cx.entity().downgrade();
            let entity = cx.entity().downgrade();
            let mut row = popover::menu_row(
                &theme,
                open || (tray && self.active == base_index + ix),
                format!("{key}-setting-{ix}"),
            )
            .id((row_id, ix))
            .relative()
            .h(px(if self.compact_model_picker(cx) {
                26.0
            } else {
                30.0
            }))
            .py(px(0.0))
            .on_click(cx.listener(move |this, _, window, cx| {
                if tray {
                    this.active = base_index + ix;
                }
                this.cancel_setting_hover();
                this.setting_menu = None;
                this.setting_bounds = None;
                window.focus(&this.focus, cx);
                cx.stop_propagation();
                cx.notify();
            }))
            .on_mouse_down_out(
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    if this.setting_scope == scope
                        && this.setting_menu.as_ref() == Some(&outside_id)
                        && !this
                            .setting_bounds
                            .is_some_and(|bounds| bounds.contains(&event.position))
                    {
                        this.cancel_setting_hover();
                        this.setting_menu = None;
                        this.setting_bounds = None;
                        cx.notify();
                    }
                }),
            )
            .child(
                gpui::canvas(
                    move |bounds, window, cx| {
                        let left = bounds.right() + px(244.0) > window.viewport_size().width;
                        let _ = entity.update(cx, |this, cx| {
                            if this.setting_on_left != left {
                                this.setting_on_left = left;
                                cx.notify();
                            }
                        });
                    },
                    move |trigger, _, window, _| {
                        if !open {
                            return;
                        }
                        window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _, cx| {
                            if phase != gpui::DispatchPhase::Bubble {
                                return;
                            }
                            let _ = exit_entity.update(cx, |this, cx| {
                                if this.setting_scope != scope
                                    || this.setting_menu.as_ref() != Some(&exit_id)
                                {
                                    return;
                                }
                                if this.setting_hover.contains_pointer(
                                    trigger,
                                    this.setting_bounds,
                                    event.position,
                                    this.setting_on_left,
                                ) {
                                    return;
                                }
                                this.cancel_setting_hover();
                                this.setting_menu = None;
                                this.setting_bounds = None;
                                this.setting_hover.reset();

                                if tray {
                                    this.active = 0;
                                }
                                cx.notify();
                            });
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(SharedString::from(group.label.clone())),
            )
            .child(
                div()
                    .max_w(px(100.0))
                    .truncate()
                    .text_color(theme.text_muted)
                    .child(SharedString::from(value)),
            )
            .child(
                crate::icons::icon(crate::icons::ALT_ARROW_RIGHT)
                    .size(px(12.0))
                    .text_color(theme.text_muted),
            );
            if open {
                let entity = cx.entity().downgrade();
                let menu = popover::popover_card(&theme)
                    .w(px(232.0))
                    .relative()
                    .child(
                        div()
                            .id("model-setting-choices")
                            .max_h(px(240.0))
                            .overflow_y_scroll()
                            .track_scroll(&self.setting_scroll)
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .children(group.choices.into_iter().enumerate().map(
                                |(choice_ix, choice)| {
                                    popover::menu_row(
                                        &theme,
                                        choice_ix == self.setting_active,
                                        format!("{key}-setting-choice-{ix}-{choice_ix}"),
                                    )
                                    .id((choice_id, choice_ix))
                                    .h(px(30.0))
                                    .py(px(0.0))
                                    .flex_none()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.setting_active = choice_ix;
                                        this.activate_setting_choice(cx);
                                        cx.stop_propagation();
                                    }))
                                    .child(SharedString::from(choice.label))
                                    .child(div().flex_1())
                                    .when(choice.default, |el| el.child(default_badge(&theme)))
                                    .when(
                                        choice.selected,
                                        |el| {
                                            el.child(
                                                crate::icons::icon(crate::icons::CHECK)
                                                    .size(px(14.0))
                                                    .text_color(theme.text),
                                            )
                                        },
                                    )
                                },
                            )),
                    )
                    .child(
                        gpui::canvas(
                            move |bounds, _, cx| {
                                let _ =
                                    entity.update(cx, |this, _| this.setting_bounds = Some(bounds));
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    );
                row = row.child(popover::nested_menu(
                    format!("{key}-setting-menu-{ix}"),
                    menu.into_any_element(),
                    self.setting_on_left,
                ));
            }

            rows.push(
                div()
                    .id((hover_id, ix))
                    .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                        if *hovered {
                            this.hover_setting(
                                scope,
                                id.clone(),
                                base_index + ix,
                                window.mouse_position(),
                                cx,
                            );
                        } else {
                            this.setting_hover.leave(&id);
                        }
                    }))
                    .on_mouse_move(
                        cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                            let current = this
                                .setting_menu
                                .as_ref()
                                .filter(|_| this.setting_scope == scope);
                            let action = this.setting_hover.moved(
                                current,
                                &move_id,
                                event.position,
                                this.setting_bounds,
                                this.setting_on_left,
                            );
                            this.apply_setting_hover(
                                scope,
                                action,
                                move_id.clone(),
                                base_index + ix,
                                event.position,
                                cx,
                            );
                        }),
                    )
                    .child(row),
            );
        }

        let compact = tray && self.compact_model_picker(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .pt(px(popover::CARD_INSET))
            .when(!compact, |el| el.pb(px(popover::CARD_INSET)))
            .children(rows)
            .into_any_element()
    }
}

#[cfg(feature = "compact-picker-fixture")]
pub struct CompactPickerFixtureState {
    pub model_list: bool,
    pub explicit_reasoning: Option<ReasoningLevel>,
    pub reasoning: Option<ReasoningLevel>,
    pub fast: bool,
    pub focused_model: Option<String>,
    pub focused_model_favorite: bool,
}

#[cfg(feature = "compact-picker-fixture")]
impl Pickers {
    pub fn fixture_compact_catalog(&mut self, cx: &mut Context<Self>) {
        self.config.harness = Some(HarnessId::Codex);
        self.config.model = Some("gpt-5.4".into());
        self.config.reasoning = None;
        self.defaults
            .model_options_mut(HarnessId::Codex, "gpt-5.4")
            .clear();
        self.harnesses = Loadable::Ready(
            serde_json::from_value(serde_json::json!([
                {
                    "id":"codex",
                    "name":"Codex",
                    "installed":true,
                    "enabled":true,
                    "supportsSteering":true,
                    "steeringMode":"step-boundary",
                    "reasoningLevels":[]
                }
            ]))
            .unwrap(),
        );
        self.models.insert(
            HarnessId::Codex,
            Loadable::Ready(
                serde_json::from_value(serde_json::json!([
                    {
                        "id":"gpt-5.4",
                        "label":"GPT-5.4",
                        "description":"Best for complex coding and reasoning",
                        "reasoningLevels":["low","medium","high","xhigh"],
                        "options":[
                            {
                                "id":"serviceTier",
                                "label":"Service tier",
                                "defaultChoice":"standard",
                                "choices":[
                                    {"id":"standard","label":"Standard"},
                                    {"id":"fast","label":"Fast"}
                                ]
                            },
                            {
                                "id":"contextWindow",
                                "label":"Context window",
                                "defaultChoice":"standard",
                                "choices":[
                                    {"id":"standard","label":"Standard"},
                                    {"id":"1m","label":"1M tokens"}
                                ]
                            }
                        ]
                    },
                    {
                        "id":"gpt-5.3-codex",
                        "label":"GPT-5.3 Codex",
                        "description":"Optimized for agentic coding"
                    },
                    {
                        "id":"gpt-5.2",
                        "label":"GPT-5.2",
                        "description":"General purpose reasoning"
                    },
                    {
                        "id":"gpt-5.1-codex-mini",
                        "label":"GPT-5.1 Codex Mini",
                        "description":"Fast, efficient coding"
                    }
                ]))
                .unwrap(),
            ),
        );
        self.compact_model_list = false;
        self.compact_keyboard = false;
        self.active = 0;
        self.catalog_rev += 1;
        cx.notify();
    }

    pub fn fixture_compact_state(&self, cx: &App) -> CompactPickerFixtureState {
        let focused = self
            .compact_model_list
            .then(|| self.model_rows(cx).get(self.active).cloned())
            .flatten();
        CompactPickerFixtureState {
            model_list: self.compact_model_list,
            explicit_reasoning: self.config.reasoning,
            reasoning: self.effective_reasoning(cx),
            fast: self
                .compact_fast_choice(cx)
                .is_some_and(|(_, _, _, fast)| fast),
            focused_model_favorite: focused
                .as_ref()
                .is_some_and(|row| self.defaults.is_favorite(row.harness, &row.model.id)),
            focused_model: focused.map(|row| row.model.id),
        }
    }
}

impl popover::ScrollRailHost for Pickers {
    fn rail_bar(&mut self) -> &mut popover::MenuScrollbarState {
        &mut self.menu_bar
    }

    fn rail_scroll(&self) -> Option<gpui::ScrollHandle> {
        Some(self.active_menu_scroll())
    }
}

fn build_setting_groups(
    levels: Vec<ReasoningLevel>,
    reasoning: Option<ReasoningLevel>,
    model: Option<&Model>,
    selections: &serde_json::Map<String, serde_json::Value>,
) -> Vec<SettingGroup> {
    let mut groups = Vec::new();
    if !levels.is_empty() {
        let default = default_reasoning(&levels);
        groups.push(SettingGroup {
            id: ModelSetting::Reasoning,
            label: "Reasoning".into(),
            choices: levels
                .into_iter()
                .map(|level| SettingChoice {
                    label: reasoning_label(level).into(),
                    value: String::new(),
                    reasoning: Some(level),
                    selected: reasoning == Some(level),
                    default: default == Some(level),
                })
                .collect(),
        });
    }
    for option in model.map(|m| m.options.as_slice()).unwrap_or_default() {
        if option.choices.is_empty() {
            continue;
        }
        let selected = selections
            .get(&option.id)
            .and_then(|v| v.as_str())
            .unwrap_or(&option.default_choice);
        groups.push(SettingGroup {
            id: ModelSetting::Option(option.id.clone()),
            label: option.label.clone(),
            choices: option
                .choices
                .iter()
                .map(|choice| SettingChoice {
                    label: choice.label.clone(),
                    value: choice.id.clone(),
                    reasoning: None,
                    selected: selected == choice.id,
                    default: option.default_choice == choice.id,
                })
                .collect(),
        });
    }
    groups
}

fn default_badge(theme: &Theme) -> gpui::Div {
    div()
        .flex_none()
        .text_size(crate::typography::ui_rems(10.0))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(theme.for_popup().text_muted)
        .child(SharedString::from("Default"))
}

fn tab_indicator(tint: gpui::Hsla) -> gpui::Div {
    div()
        .absolute()
        .bottom(px(-4.0))
        .left(px(6.0))
        .right(px(6.0))
        .h(px(2.0))
        .rounded(px(1.0))
        .bg(tint)
}

fn scoped_model_rows<'a>(
    query: &str,
    rail: ModelRail,
    effective: Option<HarnessId>,
    descriptors: &[HarnessDescriptor],
    models_for: impl Fn(HarnessId) -> Option<&'a [Model]>,
    is_favorite: impl Fn(HarnessId, &str) -> bool,
) -> Vec<ModelRowData> {
    let row = |descriptor: &HarnessDescriptor, model: &Model| ModelRowData {
        harness: descriptor.id,
        harness_name: SharedString::from(descriptor.name.clone()),
        model: model.clone(),
        selected_only: false,
        ambiguous: false,
    };
    let in_scope = |descriptor: &HarnessDescriptor, model: &Model| match rail {
        ModelRail::All => true,
        ModelRail::Favorites => is_favorite(descriptor.id, &model.id),
        ModelRail::Harness => Some(descriptor.id) == effective,
    };
    if !query.is_empty() {
        let mut ranked: Vec<(usize, usize, usize, ModelRowData)> = Vec::new();
        let mut input_ix = 0usize;
        for descriptor in descriptors {
            let Some(models) = models_for(descriptor.id) else {
                continue;
            };
            for model in models {
                if !in_scope(descriptor, model) {
                    continue;
                }
                let by_label = popover::match_rank(query, &model.label);
                let by_description = popover::match_rank(
                    query,
                    &format!(
                        "{} {}",
                        model.description.as_deref().unwrap_or(""),
                        model.label
                    ),
                )
                .map(|rank| rank + 2);
                if let Some(rank) = by_label.into_iter().chain(by_description).min() {
                    let starred = !is_favorite(descriptor.id, &model.id);
                    ranked.push((rank, starred as usize, input_ix, row(descriptor, model)));
                }
                input_ix += 1;
            }
        }
        ranked.sort_by_key(|(rank, unstarred, ix, _)| {
            if rail == ModelRail::All {
                (*unstarred, *rank, *ix)
            } else {
                (*rank, *unstarred, *ix)
            }
        });
        return ranked.into_iter().map(|(_, _, _, row)| row).collect();
    }
    match rail {
        ModelRail::All | ModelRail::Favorites => {
            let mut rows = Vec::new();
            for descriptor in descriptors {
                let Some(models) = models_for(descriptor.id) else {
                    continue;
                };
                for model in models {
                    if rail == ModelRail::All || is_favorite(descriptor.id, &model.id) {
                        rows.push(row(descriptor, model));
                    }
                }
            }
            if rail == ModelRail::All {
                rows.sort_by_key(|row| !is_favorite(row.harness, &row.model.id));
            }
            rows
        }
        ModelRail::Harness => {
            let Some(descriptor) = descriptors.iter().find(|d| Some(d.id) == effective) else {
                return Vec::new();
            };
            let Some(models) = models_for(descriptor.id) else {
                return Vec::new();
            };
            let (starred, rest): (Vec<&Model>, Vec<&Model>) = models
                .iter()
                .partition(|m| is_favorite(descriptor.id, &m.id));
            starred
                .into_iter()
                .chain(rest)
                .map(|model| row(descriptor, model))
                .collect()
        }
    }
}

fn empty_list_note(theme: &Theme, copy: &str) -> AnyElement {
    div()
        .px(px(8.0))
        .py(px(24.0))
        .text_size(crate::typography::ui_rems(12.0))
        .text_color(theme.for_popup().text_muted)
        .text_center()
        .child(SharedString::from(copy.to_string()))
        .into_any_element()
}

pub(crate) fn normalize_model_rows(harness: HarnessId, models: Vec<Model>) -> Vec<Model> {
    fn strip_1m(id: &str) -> Option<&str> {
        id.strip_suffix("[1m]").or_else(|| id.strip_suffix("-1m"))
    }
    fn norm(id: &str) -> String {
        id.chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_lowercase()
    }
    let catalog = match harness {
        HarnessId::ClaudeCode => space_harness::claude::catalog::static_models(),
        _ => Vec::new(),
    };

    let curated_label = |id: &str| -> Option<String> {
        let id_norm = norm(id);
        if let Some(row) = catalog.iter().find(|m| norm(&m.id) == id_norm) {
            return Some(row.label.clone());
        }
        (!id_norm.is_empty() && id_norm.chars().all(|c| c.is_ascii_alphabetic()))
            .then(|| catalog.iter().find(|m| norm(&m.id).contains(&id_norm)))
            .flatten()
            .map(|m| m.label.clone())
    };
    let ids: Vec<String> = models.iter().map(|m| m.id.clone()).collect();
    let has_real = ids.iter().any(|id| !id.eq_ignore_ascii_case("default"));
    models
        .into_iter()
        .filter_map(|mut model| {
            if has_real && model.id.eq_ignore_ascii_case("default") {
                return None;
            }
            if let Some(base) = strip_1m(&model.id.clone()) {
                if ids.iter().any(|other| other == base) {
                    return None;
                }
                model.id = base.to_string();

                if let Some(at) = model.label.rfind(" (")
                    && model.label.ends_with(')')
                {
                    model.label.truncate(at);
                    while model.label.ends_with(' ') {
                        model.label.pop();
                    }
                }
                if !model.options.iter().any(|o| o.id == "contextWindow") {
                    model.options.push(space_proto::ModelOption {
                        id: "contextWindow".into(),
                        label: "Context Window".into(),
                        choices: vec![
                            space_proto::ModelOptionChoice {
                                id: "200k".into(),
                                label: "200K".into(),
                            },
                            space_proto::ModelOptionChoice {
                                id: "1m".into(),
                                label: "1M".into(),
                            },
                        ],
                        default_choice: "1m".into(),
                    });
                }
            }
            if let Some(label) = curated_label(&model.id) {
                model.label = label;
            }
            Some(model)
        })
        .collect()
}

pub(crate) fn harness_brand_icon(harness: HarnessId) -> (&'static str, Option<gpui::Hsla>) {
    match harness {
        HarnessId::ClaudeCode | HarnessId::Mock => (
            crate::icons::CLAUDE_MARK,
            Some(crate::icons::claude_brand()),
        ),
        HarnessId::Codex => (crate::icons::OPENAI_MARK, None),
        HarnessId::Cursor => (crate::icons::CURSOR_MARK, None),

        HarnessId::Devin => (crate::icons::DEVIN_MARK, None),

        HarnessId::Grok => (crate::icons::GROK_MARK, None),

        HarnessId::Hermes => (crate::icons::HERMES_MARK, None),
        HarnessId::Fx => (crate::icons::FX_MARK, None),
        HarnessId::Pi => (crate::icons::PI_MARK, None),

        HarnessId::Opencode => (crate::icons::OPENCODE_MARK, None),
        HarnessId::Antigravity => (crate::icons::ANTIGRAVITY_MARK, None),
        HarnessId::Muse => (crate::icons::MUSE_MARK, Some(crate::icons::muse_brand())),
    }
}

pub(crate) fn harness_display_name(harness: HarnessId) -> &'static str {
    match harness {
        HarnessId::ClaudeCode => "Claude Code",
        HarnessId::Codex => "Codex",
        HarnessId::Cursor => "Cursor",
        HarnessId::Devin => "Devin",
        HarnessId::Grok => "Grok",
        HarnessId::Hermes => "Hermes",
        HarnessId::Fx => "fx",
        HarnessId::Pi => "Pi",
        HarnessId::Opencode => "OpenCode",
        HarnessId::Antigravity => "Antigravity",
        HarnessId::Muse => "Muse Code",
        HarnessId::Mock => "Mock",
    }
}

fn mock_harness_enabled() -> bool {
    std::env::var("SPACE_HARNESS")
        .ok()
        .as_deref()
        .map(str::trim)
        == Some("mock")
}

pub fn visible_harnesses(list: &[HarnessDescriptor]) -> Vec<HarnessDescriptor> {
    visible_harnesses_impl(list, mock_harness_enabled())
}

fn visible_harnesses_impl(list: &[HarnessDescriptor], allow_mock: bool) -> Vec<HarnessDescriptor> {
    if allow_mock {
        return list.to_vec();
    }
    let real: Vec<HarnessDescriptor> = list
        .iter()
        .filter(|d| d.id != HarnessId::Mock)
        .cloned()
        .collect();
    if real.is_empty() { list.to_vec() } else { real }
}

pub fn offered_harnesses(list: &[HarnessDescriptor]) -> Vec<HarnessDescriptor> {
    offered_harnesses_impl(list, mock_harness_enabled())
}

fn offered_harnesses_impl(list: &[HarnessDescriptor], allow_mock: bool) -> Vec<HarnessDescriptor> {
    visible_harnesses_impl(list, allow_mock)
        .into_iter()
        .filter(|d| {
            d.installed
                && (space_engine::registry::descriptor_enabled(d)
                    || (allow_mock && d.id == HarnessId::Mock))
        })
        .collect()
}

fn measure_chip_text(window: &gpui::Window, text: &SharedString) -> f32 {
    let size = crate::typography::ui_rems(12.0).to_pixels(window.rem_size());
    let mut font = window.text_style().font();
    font.weight = gpui::FontWeight::MEDIUM;
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    f32::from(
        window
            .text_system()
            .shape_line(text.clone(), size, &[run], None)
            .width,
    )
    .ceil()
}

fn model_menu_height(setting_count: usize) -> f32 {
    let tray = if setting_count == 0 {
        0.0
    } else {
        (setting_count as f32 * 32.0 + 7.0).min(236.0)
    };
    82.0 + 216.0 + tray
}

fn model_menu_budgets(height: f32, setting_count: usize) -> (f32, f32) {
    let body = (height - 82.0).max(0.0);
    let desired_tray = if setting_count == 0 {
        0.0
    } else {
        (setting_count as f32 * 32.0 + 7.0).min(236.0)
    };
    let tray = desired_tray.min((body - 30.0).max(0.0));

    (body - tray, tray)
}

fn resizing_chip_text(
    id: SharedString,
    shrink: f32,
    color: Option<gpui::Hsla>,
    text: SharedString,
) -> AnyElement {
    let overflow = gpui::ScrollHandle::new();
    crate::edge_fade::edge_faded(
        16.0,
        false,
        false,
        div()
            .id(id)
            .flex_shrink(shrink)
            .min_w_0()
            .overflow_hidden()
            .track_scroll(&overflow)
            .flex()
            .when_some(color, |el, color| el.text_color(color))
            .child(div().flex_none().whitespace_nowrap().child(text)),
    )
    .fade_right(true)
    .fade_scroll_x(&overflow)
    .into_any_element()
}

fn fast_mode_values(option: &space_proto::ModelOption) -> Option<(&str, &str)> {
    let has = |id: &str| option.choices.iter().any(|choice| choice.id == id);
    let on = if matches!(option.id.as_str(), "fastMode" | "fast_mode") && has("on") {
        "on"
    } else if option.id == "fast" && has("true") {
        "true"
    } else if has("fast") {
        "fast"
    } else {
        return None;
    };
    let off = if option.default_choice != on && has(&option.default_choice) {
        option.default_choice.as_str()
    } else {
        option
            .choices
            .iter()
            .map(|choice| choice.id.as_str())
            .find(|id| *id != on)?
    };
    Some((on, off))
}

fn attach_overlay(
    chip: gpui::Stateful<gpui::Div>,
    overlay: &mut Option<(PickerKind, AnyElement)>,
    kind: PickerKind,
    id: &'static str,
    closing: (Option<std::time::Instant>, bool),
) -> gpui::Stateful<gpui::Div> {
    if overlay.as_ref().is_some_and(|(k, _)| *k == kind)
        && let Some((_, element)) = overlay.take()
    {
        return chip.child(if closing.1 {
            popover::anchored_menu_below(id, element, closing.0)
        } else {
            popover::anchored_menu_above(id, element, closing.0)
        });
    }
    chip
}

fn attach_overlay_below(
    chip: gpui::Stateful<gpui::Div>,
    overlay: &mut Option<(PickerKind, AnyElement)>,
    kind: PickerKind,
    id: &'static str,
    closing: (Option<std::time::Instant>, bool),
) -> gpui::Stateful<gpui::Div> {
    if overlay.as_ref().is_some_and(|(k, _)| *k == kind)
        && let Some((_, element)) = overlay.take()
    {
        return chip.child(popover::anchored_menu_below(id, element, closing.0));
    }
    chip
}

fn attach_overlay_end(
    chip: gpui::Stateful<gpui::Div>,
    overlay: &mut Option<(PickerKind, AnyElement)>,
    kind: PickerKind,
    id: &'static str,
    closing: (Option<std::time::Instant>, bool),
) -> gpui::Stateful<gpui::Div> {
    if overlay.as_ref().is_some_and(|(k, _)| *k == kind)
        && let Some((_, element)) = overlay.take()
    {
        return chip.relative().child(if closing.1 {
            popover::anchored_menu_below_end(id, element, closing.0)
        } else {
            popover::anchored_menu_above_end(id, element, closing.0)
        });
    }
    chip
}

impl Render for Pickers {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::of(cx).clone();

        if self.boot_focus_pending {
            match self.open_kind() {
                Some(PickerKind::Branch) => {
                    self.search.update(cx, |input, cx| {
                        input.set_placeholder("Search refs…", cx);
                    });
                    let handle = self.search.read(cx).focus_handle(cx);
                    if handle.is_focused(window) {
                        self.boot_focus_pending = false;
                    } else {
                        window.focus(&handle, cx);
                    }
                }
                Some(_) => {
                    if self.focus.is_focused(window) {
                        self.boot_focus_pending = false;
                    } else {
                        window.focus(&self.focus, cx);
                    }
                }
                None => self.boot_focus_pending = false,
            }
        }

        let focus_on_mount = std::mem::take(&mut self.focus_on_mount) && self.is_open();
        if focus_on_mount {
            window.focus(&self.focus, cx);
        }
        if self.is_open() {
            let search = self.search.focus_handle(cx);
            let frame = self.focus.clone();
            window.defer(cx, move |window, cx| {
                let has_search = frame.contains(&search, window);
                if focus_on_mount && frame.is_focused(window) && has_search {
                    window.focus(&search, cx);
                } else if search.is_focused(window) && !has_search {
                    window.focus(&frame, cx);
                }
            });
        }

        self.ensure_harnesses(false, cx);
        self.prefetch_models(false, cx);

        if matches!(
            self.open_kind(),
            Some(PickerKind::Branch) | Some(PickerKind::Checkout)
        ) && matches!(self.refs, Loadable::Idle)
        {
            self.ensure_refs(false, cx);
        }

        let no_agents = self.no_agents_available() && self.effective_harness(cx).is_none();
        let model_name = self.model_name(cx);
        let model_label: SharedString = if let Some(title) = &self.title {
            match (title.harness, title.model.as_deref()) {
                (None, _) => "Session agent".into(),
                (Some(_), None) => "Automatic".into(),
                (Some(harness), Some(id)) => self
                    .models
                    .get(&harness)
                    .and_then(Loadable::ready)
                    .and_then(|models| models.iter().find(|m| m.id == id))
                    .map(|m| m.label.clone())
                    .or_else(|| self.defaults.label_for(id).map(str::to_owned))
                    .unwrap_or_else(|| id.to_owned())
                    .into(),
            }
        } else {
            match &model_name {
                ModelName::Named(label) => label.clone(),
                ModelName::None { no_agents: true } => "No agents available".into(),
                ModelName::Loading | ModelName::None { .. } => SharedString::default(),
            }
        };

        let catalog_loading =
            self.harnesses_stale || matches!(self.harnesses, Loadable::Idle | Loadable::Loading);

        let chip_icon_loading = self.title.is_none()
            && self.effective_harness(cx).is_none()
            && !no_agents
            && catalog_loading;

        let chip_label_loading = self.title.is_none() && model_name == ModelName::Loading;
        let chip_harness = match &self.title {
            Some(title) => title.harness,
            None => self.effective_harness(cx),
        };
        let harness_icon: (&'static str, Option<gpui::Hsla>) = match chip_harness {
            Some(harness) => harness_brand_icon(harness),
            None if self.title.is_some() => (crate::icons::CHAT_ROUND_LINE, Some(theme.text_muted)),
            None if no_agents => (crate::icons::TERMINAL, Some(theme.text_muted)),
            None => (
                crate::icons::CLAUDE_MARK,
                Some(crate::icons::claude_brand()),
            ),
        };

        let effort = self.effective_reasoning(cx);

        let closing = (self.open.closing_since(), self.menu_geometry().below);
        let mut overlay: Option<(PickerKind, AnyElement)> = match self.mounted_kind() {
            Some(PickerKind::Branch) | Some(PickerKind::Checkout) | Some(PickerKind::Space) => None,
            Some(PickerKind::Access) => {
                let content = self.render_access_popover(cx);
                Some((PickerKind::Access, self.popover_frame(288.0, content, cx)))
            }
            Some(PickerKind::HarnessModel) => {
                let menu = if self.compact_model_picker(cx) {
                    self.render_compact_menu(window, cx)
                } else {
                    let content = self.render_harness_model_popover(cx);
                    self.popover_frame_flush(304.0, content, cx)
                };
                Some((PickerKind::HarnessModel, menu))
            }
            None => None,
        };

        let chip_suffix = effort
            .filter(|_| self.title.is_none())
            .map(|level| (SharedString::from(reasoning_label(level)), None))
            .or_else(|| {
                self.title
                    .is_none()
                    .then(|| self.compact_effort(cx))
                    .flatten()
                    .and_then(|e| e.labels.get(e.selected).cloned())
                    .map(|label| (label, None))
            });
        let fast = self.selected_model(cx).is_some_and(|model| {
            model.options.iter().any(|option| {
                fast_mode_values(option).is_some_and(|(on, _)| {
                    self.resolved(cx)
                        .model_options
                        .get(&option.id)
                        .and_then(|value| value.as_str())
                        .unwrap_or(&option.default_choice)
                        == on
                })
            })
        });
        let chip_width = self.model_chip_width(
            window,
            &model_label,
            chip_suffix.as_ref().map(|(text, _)| text),
            chip_label_loading,
            fast,
            cx,
        );
        let model_chip = self
            .trigger_chip(
                PickerKind::HarnessModel,
                model_label,
                true,
                Some(harness_icon),
                chip_icon_loading,
                chip_label_loading,
                chip_suffix,
                &theme,
                cx,
            )
            .when(fast, |chip| {
                chip.child(motion::fast_tier(
                    "composer-fast-tier",
                    div().flex_none().child(
                        crate::icons::icon(crate::icons::FAST_TIER_BOLD)
                            .size(px(13.0))
                            .text_color(theme.accent),
                    ),
                ))
            });
        let model_chip = model_chip.w(px(chip_width));
        let access_chip = self.access_chip(&theme, window, cx).map(|chip| {
            attach_overlay_end(
                chip,
                &mut overlay,
                PickerKind::Access,
                "access-popover",
                closing,
            )
        });

        let model_chip = attach_overlay_end(
            model_chip,
            &mut overlay,
            PickerKind::HarnessModel,
            "model-popover",
            closing,
        );
        div()
            .flex()
            .flex_row()
            .items_center()
            .min_w_0()
            .gap(px(4.0))
            .children(access_chip)
            .child(model_chip)
    }
}

fn access_row_text(label: &'static str, description: &'static str, theme: &Theme) -> gpui::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().truncate().child(SharedString::from(label)))
        .child(
            div()
                .text_size(crate::typography::ui_rems(11.0))
                .text_color(theme.text_muted)
                .child(SharedString::from(description)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use space_proto::{FolderEntry, Model, ModelOption, ModelOptionChoice};

    #[test]
    fn an_unoffered_access_mode_never_falls_back_to_more_access() {
        use AccessMode::*;
        assert_eq!(resolve_access(AutoAcceptEdits, &ALL_MODES), AutoAcceptEdits);

        let muse = [Supervised, FullAccess];
        assert_eq!(resolve_access(AutoAcceptEdits, &muse), Supervised);
        assert_eq!(resolve_access(FullAccess, &muse), FullAccess);

        assert_eq!(resolve_access(Supervised, &[FullAccess]), FullAccess);

        assert_eq!(resolve_access(Supervised, &[]), FullAccess);
    }

    const ALL_MODES: [AccessMode; 3] = AccessMode::ALL;

    struct ModelShortcutHost {
        focus_sub: Option<gpui::Subscription>,
        root: FocusHandle,
        editor: FocusHandle,
        neutral: FocusHandle,
        pickers: Entity<Pickers>,
    }

    impl Render for ModelShortcutHost {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            if self.focus_sub.is_none() {
                self.focus_sub = Some(cx.on_focus_lost(window, |this: &mut Self, window, cx| {
                    let root = this.root.clone();
                    let editor = this.editor.clone();
                    let neutral = this.neutral.clone();
                    window.on_next_frame(move |window, cx| {
                        crate::shell::restore_mounted_focus(&root, &editor, &neutral, window, cx);
                    });
                    cx.notify();
                }));
            }
            let root = self.root.clone();
            let editor = self.editor.clone();
            let neutral = self.neutral.clone();
            window.defer(cx, move |window, cx| {
                crate::shell::restore_mounted_focus(&root, &editor, &neutral, window, cx);
            });
            div()
                .size_full()
                .track_focus(&self.root)
                .on_action(
                    cx.listener(|this, _: &crate::shell::OpenModelPicker, window, cx| {
                        this.pickers
                            .update(cx, |pickers, cx| pickers.open_model_menu(window, cx));
                        cx.notify();
                    }),
                )
                .child(div().track_focus(&self.editor))
                .child(div().track_focus(&self.neutral))
                .child(self.pickers.clone())
        }
    }

    #[gpui::test]
    fn an_open_chat_offers_the_agents_of_its_own_host(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| cx.set_global(Theme::dark()));
        let state = cx.new(|_| {
            let mut state = AppState::new();
            state.local_device_id = Some("mac".into());
            state.chats.push(
                serde_json::from_value(serde_json::json!({
                    "id":"remote-chat", "deviceId":"remote-machine", "archived":false,
                    "createdAt":"2026-09-01T00:00:00Z",
                }))
                .unwrap(),
            );
            state
        });
        let pickers = cx.new(|cx| Pickers::new(state.clone(), cx));

        pickers.read_with(cx, |pickers, cx| assert_eq!(pickers.space_target(cx), None));

        state.update(cx, |state, cx| {
            state.selected_chat = Some("remote-chat".into());
            cx.notify();
        });
        cx.run_until_parked();
        pickers.read_with(cx, |pickers, cx| {
            assert_eq!(pickers.space_target(cx).as_deref(), Some("remote-machine"));
            assert_eq!(pickers.catalog_owner.as_deref(), Some("remote-machine"));
        });
        assert_eq!(
            state
                .read_with(cx, |state, _| state.effective_device_id())
                .as_deref(),
            Some("mac")
        );

        state.update(cx, |state, cx| {
            state.selected_chat = None;
            cx.notify();
        });
        cx.run_until_parked();
        pickers.read_with(cx, |pickers, cx| assert_eq!(pickers.space_target(cx), None));
    }

    #[gpui::test]
    fn saved_model_survives_a_fresh_catalog_without_becoming_a_new_choice(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| cx.set_global(Theme::dark()));
        for had_disk_catalog in [false, true] {
            let state = cx.new(|_| {
                let mut state = AppState::new();
                state.chats.push(serde_json::from_value(serde_json::json!({
                    "id":"saved-chat", "deviceId":"device", "archived":false, "createdAt":"2026-09-01T00:00:00Z",
                    "config":{"harness":"codex", "model":"saved-model", "reasoning":"high", "sandbox":"workspace-write", "modelOptions":{"serviceTier":"fast"}}
                })).unwrap());
                state.selected_chat = Some("saved-chat".into()); state
            });
            let pickers = cx.new(|cx| Pickers::new(state, cx));
            pickers.update(cx, |pickers, cx| {
                pickers.defaults = ComposerDefaults::default();
                pickers.harnesses = Loadable::Ready(vec![descriptor(HarnessId::Codex, "Codex")]);
                if had_disk_catalog {
                    pickers.apply_model_catalog(
                        HarnessId::Codex,
                        Loadable::Ready(vec![bare_model("saved-model", "Remembered model")]),
                        cx,
                    );
                }
                pickers.apply_model_catalog(
                    HarnessId::Codex,
                    Loadable::Ready(vec![bare_model("fresh-default", "Fresh default")]),
                    cx,
                );
                assert_eq!(pickers.resolved(cx).model.as_deref(), Some("saved-model"));
                assert_eq!(pickers.resolved(cx).reasoning, Some(ReasoningLevel::High));
                assert_eq!(pickers.resolved(cx).model_options["serviceTier"], "fast");
                assert_eq!(
                    pickers.selected_model_label(cx).as_deref(),
                    Some(if had_disk_catalog {
                        "Remembered model"
                    } else {
                        "saved-model"
                    })
                );
                let rows = pickers.model_rows(cx);
                assert_eq!(rows[0].model.id, "saved-model");
                assert!(rows[0].selected_only);
                assert_eq!(pickers.selected_model_index(cx), 0);
                assert_eq!(pickers.models[&HarnessId::Codex].ready().unwrap().len(), 1);
                pickers.activate_model_index(0, cx);
                assert_eq!(pickers.resolved(cx).model.as_deref(), Some("saved-model"));

                pickers.config.model = Some("fresh-default".into());
                let rows = pickers.model_rows(cx);
                assert_eq!(rows.len(), 1);
                assert!(!rows[0].selected_only);
                assert_eq!(
                    pickers.selected_model_label(cx).as_deref(),
                    Some("Fresh default")
                );
            });
        }
    }

    #[test]
    fn explicit_missing_model_does_not_resolve_to_the_catalog_default() {
        let rows = vec![bare_model("first", "First")];
        assert_eq!(selected_catalog_model(&rows, None).unwrap().id, "first");
        assert!(selected_catalog_model(&rows, Some("saved")).is_none());
    }

    fn side_chat_picker(unsaved: bool, cx: &mut App) -> (Entity<AppState>, Entity<Pickers>) {
        let parent = cx.new(|_| AppState::new());
        let chat = serde_json::from_value(serde_json::json!({
            "id": "side", "parentChatId": "main", "deviceId": "local",
            "cwd": "/tmp/main", "branch": "main", "archived": false,
            "createdAt": chrono::Utc::now(),
            "config": {
                "harness": "claude-code", "model": "parent-model", "reasoning": "high",
                "modelOptions": { "context": "1m" }, "sandbox": "read-only"
            }
        }))
        .unwrap();
        let state = cx.new(|cx| AppState::side_chat_state(&parent, chat, unsaved, cx));
        let pickers = cx.new(|cx| Pickers::new(state.clone(), cx));
        pickers.update(cx, |pickers, _| {
            pickers.harnesses = Loadable::Ready(vec![
                descriptor(HarnessId::ClaudeCode, "Claude Code"),
                descriptor(HarnessId::Codex, "Codex"),
            ]);
            pickers.models.insert(
                HarnessId::ClaudeCode,
                Loadable::Ready(vec![bare_model("parent-model", "Parent model")]),
            );
        });
        (state, pickers)
    }

    #[gpui::test]
    fn unsaved_side_chat_can_pick_another_harness_before_catalog_load(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            cx.set_global(Theme::dark());
            let (state, pickers) = side_chat_picker(true, cx);
            pickers.update(cx, |pickers, cx| {
                assert!(!pickers.harness_locked(cx));
                assert_eq!(pickers.rail_descriptors(cx).len(), 2);
                pickers.pick_harness(HarnessId::Codex, cx);
                let resolved = pickers.resolved(cx);
                assert_eq!(resolved.harness, Some(HarnessId::Codex));
                assert_eq!(resolved.model, None);
                assert_eq!(resolved.reasoning, None);
                assert!(resolved.model_options.is_empty());
                let create = state.read(cx).unsaved_side_chat_create("side").unwrap();
                assert_eq!(create["config"]["harness"], "codex");
                assert_eq!(create["config"]["model"], serde_json::Value::Null);
                assert_eq!(create["config"]["sandbox"], "read-only");
                assert_eq!(create["parentChatId"], "main");
                assert_eq!(create["cwd"], "/tmp/main");
                assert_eq!(create["branch"], "main");

                pickers.apply_model_catalog(
                    HarnessId::Codex,
                    Loadable::Ready(vec![bare_model("codex-model", "Codex model")]),
                    cx,
                );
                assert_eq!(pickers.resolved(cx).model.as_deref(), Some("codex-model"));
            });
        });
    }

    #[gpui::test]
    fn side_chat_favorites_switch_harness_locally_and_lock_after_creation(
        cx: &mut gpui::TestAppContext,
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _guard = runtime.enter();
        let (out, mut requests) = tokio::sync::mpsc::channel::<String>(256);
        let (_replies, inbound) = tokio::sync::mpsc::channel::<String>(256);
        cx.update(|cx| {
            cx.set_global(Theme::dark());
            let (state, pickers) = side_chat_picker(true, cx);
            state.update(cx, |state, _| {
                state.set_test_engine(EngineHandle::from_test_client(space_rpc::RpcClient::new(
                    out, inbound,
                )));
            });
            pickers.update(cx, |pickers, cx| {
                let mut model = bare_model("codex-model", "Codex model");
                model.reasoning_levels = vec![ReasoningLevel::Low, ReasoningLevel::Medium];
                pickers
                    .models
                    .insert(HarnessId::Codex, Loadable::Ready(vec![model]));
                pickers
                    .defaults
                    .toggle_favorite(HarnessId::Codex, "codex-model");
                pickers.model_rail = ModelRail::Favorites;
                let rows = pickers.model_rows(cx);
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].harness, HarnessId::Codex);
                pickers.activate_model_index(0, cx);
                pickers.pick_reasoning(ReasoningLevel::Low, cx);
                let create = state.read(cx).unsaved_side_chat_create("side").unwrap();
                assert_eq!(create["config"]["harness"], "codex");
                assert_eq!(create["config"]["model"], "codex-model");
                assert_eq!(create["config"]["reasoning"], "low");
                assert_eq!(create["config"]["modelOptions"], serde_json::json!({}));
                assert!(pickers.mutate_task.is_none());
            });
        });
        cx.run_until_parked();
        assert!(
            requests.try_recv().is_err(),
            "draft choices must not send RPCs"
        );

        cx.update(|cx| {
            let (fork_state, fork) = side_chat_picker(false, cx);
            fork_state.update(cx, |state, _| {
                state.apply_sessions(vec![running_session("side")]);
            });
            fork.update(cx, |pickers, cx| {
                assert!(pickers.harness_locked(cx), "locked mid-turn");
                assert_eq!(pickers.rail_descriptors(cx).len(), 1);
                pickers.pick_harness(HarnessId::Codex, cx);
                assert_eq!(pickers.resolved(cx).harness, Some(HarnessId::ClaudeCode));
            });
            let (state, pickers) = side_chat_picker(true, cx);
            state.update(cx, |state, _| {
                state.begin_pending_send("side", "first", chrono::Utc::now());
            });
            pickers.update(cx, |pickers, cx| {
                assert!(
                    pickers.harness_locked(cx),
                    "first send fixes the harness before the RPC finishes"
                );
                pickers.pick_harness(HarnessId::Codex, cx);
                assert_eq!(pickers.resolved(cx).harness, Some(HarnessId::ClaudeCode));
            });
            state.update(cx, |state, _| state.end_pending_send("side", "first"));
            assert!(
                !pickers.read(cx).harness_locked(cx),
                "failed creation remains editable"
            );
            state.update(cx, |state, cx| state.side_chat_saved("side", cx));
            state.update(cx, |state, _| {
                state.apply_sessions(vec![running_session("side")]);
            });
            pickers.update(cx, |pickers, cx| {
                assert!(pickers.harness_locked(cx));
                pickers.pick_harness(HarnessId::Codex, cx);
                assert_eq!(pickers.resolved(cx).harness, Some(HarnessId::ClaudeCode));
            });
        });
    }

    fn running_session(chat_id: &str) -> space_proto::Session {
        space_proto::Session {
            last_completed_turn: None,
            chat_id: chat_id.into(),
            device_id: "local".into(),
            status: space_proto::SessionStatus::Working,
            started_at: Some(chrono::Utc::now()),
            updated_at: chrono::Utc::now(),
            running_subagents: 0,
            background_tasks: Vec::new(),
            last_turn_outcome: None,
            terminal_activity: None,
        }
    }

    #[gpui::test]
    fn saved_chat_switches_provider_between_turns_and_persists_it(cx: &mut gpui::TestAppContext) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _guard = runtime.enter();
        let (out, mut requests) = tokio::sync::mpsc::channel::<String>(256);
        let (_replies, inbound) = tokio::sync::mpsc::channel::<String>(256);
        let (state, pickers) = cx.update(|cx| {
            cx.set_global(Theme::dark());
            let (state, pickers) = side_chat_picker(false, cx);
            state.update(cx, |state, _| {
                state.set_test_engine(EngineHandle::from_test_client(space_rpc::RpcClient::new(
                    out, inbound,
                )));
            });
            pickers.update(cx, |pickers, cx| {
                assert!(!pickers.harness_locked(cx), "idle saved chat can switch");
                assert_eq!(pickers.rail_descriptors(cx).len(), 2);
                pickers.pick_harness(HarnessId::Codex, cx);
                let resolved = pickers.resolved(cx);
                assert_eq!(resolved.harness, Some(HarnessId::Codex));
                assert_eq!(
                    resolved.model, None,
                    "the old provider's model must not linger"
                );
                assert!(resolved.model_options.is_empty());
                assert!(
                    pickers.mutate_task.is_some(),
                    "a saved chat persists the switch"
                );
            });
            (state, pickers)
        });
        cx.run_until_parked();
        let sent = requests.try_recv().expect("setChatConfig went out");
        assert!(
            sent.contains("setChatConfig") && sent.contains("\"codex\""),
            "{sent}"
        );
        cx.update(|cx| {
            let row = state
                .read(cx)
                .selected_chat_row()
                .unwrap()
                .config
                .clone()
                .unwrap();
            assert_eq!(row.harness, HarnessId::Codex);
            assert_eq!(
                row.sandbox,
                space_proto::SandboxLevel::ReadOnly,
                "sandbox is kept"
            );

            state.update(cx, |state, _| {
                state.apply_sessions(vec![running_session("side")]);
            });
            pickers.update(cx, |pickers, cx| {
                assert!(pickers.harness_locked(cx));
                pickers.pick_harness(HarnessId::ClaudeCode, cx);
                assert_eq!(pickers.resolved(cx).harness, Some(HarnessId::Codex));
            });
            state.update(cx, |state, _| state.apply_sessions(Vec::new()));
            assert!(
                !pickers.read(cx).harness_locked(cx),
                "unlocks when the turn ends"
            );
        });
    }

    #[gpui::test]
    fn compact_saved_chat_can_switch_provider_only_between_turns(cx: &mut gpui::TestAppContext) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _guard = runtime.enter();
        let (out, _requests) = tokio::sync::mpsc::channel::<String>(256);
        let (_replies, inbound) = tokio::sync::mpsc::channel::<String>(256);
        cx.update(|cx| {
            cx.set_global(Theme::dark());
            let (state, pickers) = side_chat_picker(false, cx);

            state.update(cx, |state, _| {
                state.set_test_engine(EngineHandle::from_test_client(space_rpc::RpcClient::new(
                    out, inbound,
                )));
            });
            let providers = |pickers: &Pickers, cx: &App| {
                pickers
                    .rail_descriptors(cx)
                    .into_iter()
                    .map(|d| d.id)
                    .collect::<Vec<_>>()
            };
            pickers.update(cx, |pickers, cx| {
                pickers.show_compact_models(cx);
                assert_eq!(pickers.model_rail, ModelRail::All);
                assert_eq!(providers(pickers, cx).len(), 2, "every provider is offered");
                pickers.pick_compact_provider(HarnessId::Codex, cx);
                assert_eq!(pickers.resolved(cx).harness, Some(HarnessId::Codex));
                assert_eq!(pickers.resolved(cx).model, None);
                assert!(!pickers.compact_model_list);
            });
            state.update(cx, |state, _| {
                state.apply_sessions(vec![running_session("side")])
            });
            pickers.update(cx, |pickers, cx| {
                pickers.show_compact_models(cx);
                assert_eq!(pickers.model_rail, ModelRail::Harness);
                assert_eq!(
                    providers(pickers, cx),
                    vec![HarnessId::Codex],
                    "locked mid-turn"
                );
                pickers.pick_compact_provider(HarnessId::ClaudeCode, cx);
                assert_eq!(pickers.resolved(cx).harness, Some(HarnessId::Codex));
            });
            state.update(cx, |state, _| state.apply_sessions(Vec::new()));
            pickers.update(cx, |pickers, cx| {
                pickers.show_compact_models(cx);
                assert_eq!(pickers.model_rail, ModelRail::All);
                pickers.pick_compact_provider(HarnessId::ClaudeCode, cx);
                assert_eq!(pickers.resolved(cx).harness, Some(HarnessId::ClaudeCode));
            });
        });
    }

    #[gpui::test]
    fn missing_selected_harness_is_not_reintroduced_into_the_rail(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Theme::dark());
            let state = cx.new(|_| AppState::new());
            let pickers = cx.new(|cx| Pickers::new(state, cx));
            pickers.update(cx, |pickers, cx| {
                pickers.config.harness = Some(HarnessId::Codex);
                let mut missing = descriptor(HarnessId::Codex, "Codex");
                missing.installed = false;
                pickers.harnesses = Loadable::Ready(vec![missing]);
                assert!(pickers.rail_descriptors(cx).is_empty());
            });
        });
    }

    #[gpui::test]
    fn refresh_failure_keeps_rows_and_catalog_change_reanchors_selection(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| cx.set_global(Theme::dark()));
        let handle = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            let mut pickers = Pickers::new(state, cx);
            pickers.config.harness = Some(HarnessId::ClaudeCode);
            pickers.config.model = Some("chosen".into());
            pickers.harnesses =
                Loadable::Ready(vec![descriptor(HarnessId::ClaudeCode, "Claude Code")]);
            pickers
        });
        handle
            .update(cx, |pickers, window, cx| {
                let rows = vec![bare_model("chosen", "Chosen"), bare_model("other", "Other")];
                pickers.apply_model_catalog(
                    HarnessId::ClaudeCode,
                    Loadable::Ready(rows.clone()),
                    cx,
                );
                pickers.open_model_menu(window, cx);
                assert_eq!(pickers.active, 0);
                pickers.apply_model_catalog(
                    HarnessId::ClaudeCode,
                    Loadable::Error("refresh failed".into()),
                    cx,
                );
                assert_eq!(
                    pickers.models[&HarnessId::ClaudeCode],
                    Loadable::Ready(rows.clone())
                );
                assert_eq!(
                    pickers
                        .model_refresh_errors
                        .get(&HarnessId::ClaudeCode)
                        .map(String::as_str),
                    Some("refresh failed")
                );
                pickers.apply_model_catalog(
                    HarnessId::ClaudeCode,
                    Loadable::Ready(rows.into_iter().rev().collect()),
                    cx,
                );
                assert_eq!(pickers.active, 1);
                assert!(
                    !pickers
                        .model_refresh_errors
                        .contains_key(&HarnessId::ClaudeCode)
                );
                pickers.apply_model_catalog(
                    HarnessId::Codex,
                    Loadable::Error("cold failure".into()),
                    cx,
                );
                assert!(matches!(
                    pickers.models[&HarnessId::Codex],
                    Loadable::Error(_)
                ));
            })
            .unwrap();
    }

    #[gpui::test]
    fn model_shortcut_focuses_mounted_picker_and_routes_navigation(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Theme::dark());
            crate::composer::init(cx, Default::default());
            cx.bind_keys([gpui::KeyBinding::new(
                "cmd-/",
                crate::shell::OpenModelPicker,
                None,
            )]);
        });
        let handle = cx.add_window(|_, cx| ModelShortcutHost {
            focus_sub: None,
            root: cx.focus_handle(),
            editor: cx.focus_handle(),
            neutral: cx.focus_handle(),
            pickers: cx.new(|cx| {
                let state = cx.new(|_| AppState::new());
                let mut pickers = Pickers::new(state, cx);
                pickers.config.harness = Some(HarnessId::ClaudeCode);
                pickers.config.model = Some("first".into());
                pickers.harnesses =
                    Loadable::Ready(vec![descriptor(HarnessId::ClaudeCode, "Claude Code")]);
                pickers.models.insert(
                    HarnessId::ClaudeCode,
                    Loadable::Ready(vec![
                        bare_model("first", "First"),
                        bare_model("second", "Second"),
                    ]),
                );
                pickers
            }),
        });
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
            .unwrap();
        handle
            .update(cx, |host, window, cx| window.focus(&host.editor, cx))
            .unwrap();
        cx.simulate_keystrokes(handle.into(), "cmd-/");
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
            .unwrap();
        handle
            .update(cx, |host, window, cx| {
                host.pickers.read_with(cx, |pickers, cx| {
                    assert!(pickers.is_open());
                    assert!(
                        pickers.focus.contains_focused(window, cx),
                        "shortcut must transfer focus into the mounted picker"
                    );
                });
            })
            .unwrap();
        cx.simulate_keystrokes(handle.into(), "down");
        handle
            .read_with(cx, |host, cx| assert_eq!(host.pickers.read(cx).active, 1))
            .unwrap();
        cx.simulate_keystrokes(handle.into(), "up");
        handle
            .read_with(cx, |host, cx| assert_eq!(host.pickers.read(cx).active, 0))
            .unwrap();
        cx.simulate_keystrokes(handle.into(), "escape");
        handle
            .read_with(cx, |host, cx| assert!(!host.pickers.read(cx).is_open()))
            .unwrap();

        for catalog in [
            Loadable::Loading,
            Loadable::Error("offline".into()),
            Loadable::Ready(vec![]),
        ] {
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
            handle
                .update(cx, |host, window, cx| {
                    host.pickers.update(cx, |pickers, cx| {
                        pickers.config.harness = None;
                        pickers.defaults.harness = None;
                        pickers.harnesses = catalog;
                        cx.notify();
                    });
                    window.focus(&host.editor, cx);
                })
                .unwrap();
            cx.simulate_keystrokes(handle.into(), "cmd-/");
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
                .unwrap();
            handle
                .update(cx, |host, window, cx| {
                    assert!(host.pickers.read(cx).focus.contains_focused(window, cx));
                })
                .unwrap();
            cx.simulate_keystrokes(handle.into(), "escape");
            handle
                .read_with(cx, |host, cx| assert!(!host.pickers.read(cx).is_open()))
                .unwrap();
        }
    }

    #[test]
    fn model_menu_height_tracks_both_sides_and_long_settings() {
        for (top, bottom, viewport, below) in [
            (80.0, 112.0, 500.0, true),
            (430.0, 462.0, 500.0, false),
            (190.0, 222.0, 360.0, false),
        ] {
            let geometry = popover::menu_geometry(top, bottom, viewport);
            assert_eq!(geometry.below, below);
            for settings in [0, 1, 3, 20] {
                let height = geometry.height.min(model_menu_height(settings));
                let (list, tray) = model_menu_budgets(height, settings);
                assert!(list + tray + 82.0 <= geometry.height);
                assert!((0.0..=216.0).contains(&list));
                assert!((0.0..=236.0).contains(&tray));
                if settings == 0 {
                    assert_eq!(tray, 0.0);
                }
            }
        }
        assert!(model_menu_budgets(180.0, 2).0 < model_menu_budgets(400.0, 2).0);
    }

    #[gpui::test]
    fn new_thread_model_menu_prefers_below_but_retains_room_for_choices(
        cx: &mut gpui::TestAppContext,
    ) {
        struct Fixture(Entity<Pickers>, bool);
        impl Render for Fixture {
            fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let top = if self.1 {
                    window.viewport_size().height - px(50.0)
                } else {
                    px(300.0)
                };
                div().size_full().relative().child(
                    div()
                        .absolute()
                        .top(top)
                        .left(px(200.0))
                        .child(self.0.clone()),
                )
            }
        }
        cx.update(|cx| cx.set_global(Theme::dark()));
        let handle = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Fixture(cx.new(|cx| Pickers::new(state, cx)), false)
        });
        for (new_thread, near_bottom) in
            [(true, false), (true, true), (false, false), (false, true)]
        {
            handle
                .update(cx, |fixture, _, cx| {
                    fixture.1 = near_bottom;
                    fixture.0.update(cx, |picker, cx| {
                        picker.state.update(cx, |state, cx| {
                            state.selected_chat = (!new_thread).then(|| "thread".into());
                            cx.notify();
                        });
                        cx.notify();
                    });
                    cx.notify();
                })
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
                .unwrap();
            handle
                .read_with(cx, |fixture, cx| {
                    let picker = fixture.0.read(cx);
                    let geometry = picker.menu_geometry[&PickerKind::HarnessModel];
                    assert_eq!(geometry.below, new_thread && !near_bottom);
                    assert!(geometry.height > 180.0);
                    assert!(
                        model_menu_budgets(geometry.height.min(model_menu_height(2)), 2).0 >= 30.0
                    );
                })
                .unwrap();
        }
    }

    #[test]
    fn every_fast_mode_encoding_gets_the_same_controls() {
        let option = |id: &str, choices: &[&str], default: &str| ModelOption {
            id: id.into(),
            label: id.into(),
            choices: choices
                .iter()
                .map(|c| ModelOptionChoice {
                    id: (*c).into(),
                    label: (*c).into(),
                })
                .collect(),
            default_choice: default.into(),
        };

        assert_eq!(
            fast_mode_values(&option("serviceTier", &["default", "fast"], "default")),
            Some(("fast", "default"))
        );
        assert_eq!(
            fast_mode_values(&option("fastMode", &["off", "on"], "off")),
            Some(("on", "off"))
        );
        assert_eq!(
            fast_mode_values(&option("speed", &["standard", "fast"], "standard")),
            Some(("fast", "standard"))
        );
        assert_eq!(
            fast_mode_values(&option("fast_mode", &["off", "on"], "off")),
            Some(("on", "off"))
        );

        assert_eq!(
            fast_mode_values(&option("fast", &["false", "true"], "false")),
            Some(("true", "false"))
        );
        assert_eq!(
            fast_mode_values(&option("fast", &["false", "true"], "true")),
            Some(("true", "false"))
        );
        assert_eq!(
            fast_mode_values(&option("serviceTier", &["default", "fast"], "fast")),
            Some(("fast", "default"))
        );

        assert_eq!(
            fast_mode_values(&option("thinking", &["off", "on"], "off")),
            None
        );
        assert_eq!(
            fast_mode_values(&option("thinking", &["false", "true"], "true")),
            None
        );
        assert_eq!(
            fast_mode_values(&option("contextWindow", &["200k", "1m"], "200k")),
            None
        );
    }

    #[gpui::test]
    fn open_model_trigger_follows_the_selection_while_open(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Theme::dark());

            motion::set_reduced_motion(cx, true);
        });
        let handle = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            let mut pickers = Pickers::new(state, cx);
            pickers.config.harness = Some(HarnessId::Codex);
            pickers.config.model = Some("short".into());
            pickers.harnesses = Loadable::Ready(vec![descriptor(HarnessId::Codex, "Codex")]);
            let mut long = bare_model("long", "A much longer model name");
            long.reasoning_levels = vec![ReasoningLevel::Low, ReasoningLevel::High];
            long.options.push(ModelOption {
                id: "serviceTier".into(),
                label: "Service tier".into(),
                default_choice: "default".into(),
                choices: vec![
                    ModelOptionChoice {
                        id: "default".into(),
                        label: "Standard".into(),
                    },
                    ModelOptionChoice {
                        id: "fast".into(),
                        label: "Fast".into(),
                    },
                ],
            });
            pickers.models.insert(
                HarnessId::Codex,
                Loadable::Ready(vec![bare_model("short", "Short"), long]),
            );
            pickers
        });
        let draw = |cx: &mut gpui::TestAppContext| {
            cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
                .unwrap();
            handle
                .read_with(cx, |pickers, _| {
                    pickers.model_trigger_bounds.unwrap().size.width
                })
                .unwrap()
        };
        let short = draw(cx);
        handle
            .update(cx, |pickers, window, cx| {
                pickers.open_model_menu(window, cx)
            })
            .unwrap();
        let mut widths = Vec::new();
        for (model, fast) in [("long", false), ("long", true), ("short", false)] {
            handle
                .update(cx, |pickers, _, cx| {
                    pickers.config.model = Some(model.into());
                    pickers
                        .defaults
                        .model_options_mut(HarnessId::Codex, model)
                        .insert(
                            "serviceTier".into(),
                            if fast { "fast" } else { "default" }.into(),
                        );
                    cx.notify();
                })
                .unwrap();
            widths.push(draw(cx));
        }

        assert!(widths[0] > short, "{widths:?} vs {short:?}");
        assert!(widths[1] > widths[0], "{widths:?}");
        assert_eq!(widths[2], short);
    }

    #[gpui::test]
    fn open_model_card_keeps_height_when_options_change(cx: &mut gpui::TestAppContext) {
        use std::{cell::Cell, rc::Rc};
        struct Fixture {
            pickers: Entity<Pickers>,
            bounds: Rc<Cell<gpui::Bounds<gpui::Pixels>>>,
        }
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let measured = self.bounds.clone();
                let menu = self.pickers.update(cx, |pickers, cx| {
                    let content = pickers.render_harness_model_popover(cx);
                    pickers.popover_frame_flush(304.0, content, cx)
                });
                div().size_full().relative().child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(px(304.0))
                        .child(menu)
                        .child(
                            gpui::canvas(move |bounds, _, _| measured.set(bounds), |_, _, _, _| {})
                                .absolute()
                                .inset_0(),
                        ),
                )
            }
        }
        cx.update(|cx| cx.set_global(Theme::dark()));
        let bounds = Rc::new(Cell::new(gpui::Bounds::default()));
        let handle = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            let pickers = cx.new(|cx| {
                let mut pickers = Pickers::new(state, cx);
                pickers.config.harness = Some(HarnessId::Codex);
                pickers.config.model = Some("model".into());
                pickers.harnesses = Loadable::Ready(vec![descriptor(HarnessId::Codex, "Codex")]);
                pickers.open_model_height = model_menu_height(2);
                pickers.menu_geometry.insert(
                    PickerKind::HarnessModel,
                    popover::MenuGeometry {
                        height: 500.0,
                        below: false,
                    },
                );
                pickers.open.open(PickerKind::HarnessModel);
                pickers
            });
            Fixture {
                pickers,
                bounds: bounds.clone(),
            }
        });
        for available in [500.0, 200.0, 500.0] {
            for settings in [0, 1, 3, 0] {
                handle
                    .update(cx, |fixture, _, cx| {
                        fixture.pickers.update(cx, |pickers, cx| {
                            let mut model = bare_model("model", "Model");
                            model.options = (0..settings)
                                .map(|i| ModelOption {
                                    id: format!("option-{i}"),
                                    label: format!("Option {i}"),
                                    default_choice: "on".into(),
                                    choices: vec![
                                        ModelOptionChoice {
                                            id: "on".into(),
                                            label: "On".into(),
                                        },
                                        ModelOptionChoice {
                                            id: "off".into(),
                                            label: "Off".into(),
                                        },
                                    ],
                                })
                                .collect();
                            pickers
                                .models
                                .insert(HarnessId::Codex, Loadable::Ready(vec![model]));
                            pickers
                                .menu_geometry
                                .get_mut(&PickerKind::HarnessModel)
                                .unwrap()
                                .height = available;
                            cx.notify();
                        });
                        cx.notify();
                    })
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
                    .unwrap();
                assert!(
                    (f32::from(bounds.get().size.height) - available.min(model_menu_height(2)))
                        .abs()
                        < 0.1,
                    "settings={settings}, available={available}, bounds={:?}",
                    bounds.get()
                );
            }
        }
    }

    #[gpui::test]
    fn workspace_footer_pair_keeps_its_leading_edge_and_gap(cx: &mut gpui::TestAppContext) {
        struct Fixture {
            width: f32,
            bounds: std::rc::Rc<std::cell::RefCell<Vec<gpui::Bounds<gpui::Pixels>>>>,
        }
        impl gpui::Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let chip = |width| {
                    let measured = self.bounds.clone();
                    gpui::canvas(
                        move |bounds, _, _| measured.borrow_mut().push(bounds),
                        |_, _, _, _| {},
                    )
                    .w(px(width))
                    .h(px(20.0))
                    .flex_none()
                };
                div().w(px(self.width)).child(
                    workspace_footer_row()
                        .px(px(10.0))
                        .child(chip(120.0))
                        .child(chip(90.0))
                        .child(div().flex_1().min_w_0())
                        .child(chip(60.0)),
                )
            }
        }
        let bounds = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let handle = cx.add_window(|_, _| Fixture {
            width: 320.0,
            bounds: bounds.clone(),
        });
        let mut first_left = None;
        for width in [320.0, 680.0, 1000.0, 320.0] {
            handle
                .update(cx, |fixture, _, cx| {
                    fixture.width = width;
                    cx.notify();
                })
                .unwrap();
            bounds.borrow_mut().clear();
            cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
                .unwrap();
            let measured = bounds.borrow();
            let pair = &measured[measured.len() - 3..];
            assert_eq!(pair[0].left(), *first_left.get_or_insert(pair[0].left()));
            assert!((f32::from(pair[1].left() - pair[0].right()) - 4.0).abs() < 0.1);
            assert_eq!(pair[0].top(), pair[1].top());
            assert!((f32::from(pair[2].right() - pair[0].left()) - (width - 20.0)).abs() < 0.1);
        }
    }

    #[gpui::test]
    fn picker_completion_and_dismissal_have_distinct_focus_behavior(cx: &mut gpui::TestAppContext) {
        use std::cell::Cell;
        use std::rc::Rc;
        cx.update(|cx| cx.set_global(Theme::dark()));
        let handle = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Pickers::new(state, cx)
        });
        let returned = Rc::new(Cell::new(0));
        let observed = returned.clone();
        let _sub = cx.update(|cx| {
            cx.subscribe(
                &handle.entity(cx).unwrap(),
                move |_, _: &ReturnComposerFocus, _| observed.set(observed.get() + 1),
            )
        });
        handle
            .update(cx, |pickers, _, cx| {
                pickers.open.open(PickerKind::Checkout);
                pickers.pick_checkout(CheckoutKind::Local, cx);
            })
            .unwrap();
        assert_eq!(returned.get(), 1);
        handle
            .update(cx, |pickers, _, cx| {
                pickers.open.open(PickerKind::HarnessModel);
                pickers.pick_model("test-model".into(), cx);
                assert!(
                    pickers.is_open(),
                    "model options remain available after a selection"
                );
                pickers.dismiss(cx);
            })
            .unwrap();
        assert_eq!(
            returned.get(),
            1,
            "outside clicks must not request composer focus"
        );
        handle
            .update(cx, |pickers, window, cx| {
                pickers.open.open(PickerKind::Checkout);
                pickers.open.note_trigger_press();
                pickers.dismiss(cx);
                pickers.toggle(PickerKind::Checkout, window, cx);
            })
            .unwrap();
        assert_eq!(
            returned.get(),
            2,
            "closing via the trigger returns to the composer"
        );
    }

    #[gpui::test]
    fn projectless_picker_clears_checkout_and_supports_keyboard_selection(
        cx: &mut gpui::TestAppContext,
    ) {
        let state = cx.new(|_| {
            let mut state = AppState::new();
            state.local_device_id = Some("local".into());
            state.apply_spaces(vec![Space {
                id: "repo".into(),
                device_id: "local".into(),
                path: "/repo".into(),
                name: None,
                git_detected: true,
                git_checked_at: None,
                checkout_id: None,
                repository_id: None,
                github_repo: None,
                created_at: chrono::Utc::now(),
            }]);
            state
        });
        let pickers = cx.new(|cx| Pickers::new(state.clone(), cx));
        pickers.update(cx, |pickers, cx| {
            pickers.config.branch = Some("old-branch".into());
            pickers.config.checkout = CheckoutKind::NewWorktree;
            pickers.open.open(PickerKind::Space);
            pickers.active = 1;
            pickers.on_search_submit(cx);
        });
        cx.run_until_parked();
        pickers.update(cx, |pickers, cx| {
            assert!(pickers.config.branch.is_none());
            assert_eq!(pickers.config.checkout, CheckoutKind::default());
            assert!(pickers.defaults.no_project);
            assert!(pickers.state.read(cx).auto_selected);
            assert!(pickers.defaults.project.is_none());
            assert_eq!(pickers.selected_project_index(cx), 1);
        });
    }

    fn git_space(id: &str, device: &str) -> Space {
        Space {
            id: id.into(),
            device_id: device.into(),
            path: format!("/{device}/{id}"),
            name: None,
            git_detected: true,
            git_checked_at: None,
            checkout_id: None,
            repository_id: None,
            github_repo: None,
            created_at: chrono::Utc::now(),
        }
    }

    fn repo_ref(name: &str, current: bool, worktree: Option<&str>) -> RepoRef {
        RepoRef {
            name: name.into(),
            current,
            worktree_path: worktree.map(str::to_string),
        }
    }

    #[gpui::test]
    fn project_switch_keeps_the_model_catalog(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|_| {
            let mut state = AppState::new();
            state.local_device_id = Some("local".into());
            state.apply_spaces(vec![git_space("a", "local"), git_space("b", "local")]);
            state.selected_space = Some("a".into());
            state
        });
        let pickers = cx.new(|cx| Pickers::new(state.clone(), cx));
        pickers.update(cx, |pickers, cx| {
            pickers.defaults = ComposerDefaults::default();
            pickers.harnesses = Loadable::Ready(vec![descriptor(HarnessId::Codex, "Codex")]);
            pickers.apply_model_catalog(
                HarnessId::Codex,
                Loadable::Ready(vec![bare_model("gpt", "GPT")]),
                cx,
            );
            assert_eq!(pickers.model_name(cx), ModelName::Named("GPT".into()));
        });
        state.update(cx, |state, cx| state.select_space(Some("b".into()), cx));
        cx.run_until_parked();
        pickers.update(cx, |pickers, cx| {
            assert_eq!(pickers.model_name(cx), ModelName::Named("GPT".into()));
            assert!(matches!(pickers.harnesses, Loadable::Ready(_)));
            assert!(!pickers.harnesses_stale && pickers.stale_models.is_empty());
        });
    }

    #[gpui::test]
    fn refresh_failure_keeps_the_loaded_rows(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|_| {
            let mut state = AppState::new();
            state.local_device_id = Some("local".into());
            state.apply_spaces(vec![git_space("a", "local")]);
            state.selected_space = Some("a".into());
            state
        });
        let pickers = cx.new(|cx| Pickers::new(state, cx));
        pickers.update(cx, |pickers, cx| {
            pickers.defaults = ComposerDefaults::default();
            pickers.harnesses = Loadable::Ready(vec![descriptor(HarnessId::Codex, "Codex")]);
            pickers.apply_model_catalog(
                HarnessId::Codex,
                Loadable::Ready(vec![bare_model("gpt", "GPT")]),
                cx,
            );
            pickers.land_model_reload(HarnessId::Codex, Loadable::Error("flaky".into()), cx);
            assert_eq!(pickers.model_name(cx), ModelName::Named("GPT".into()));
            assert!(matches!(
                pickers.models.get(&HarnessId::Codex),
                Some(Loadable::Ready(_))
            ));
        });
    }

    #[gpui::test]
    fn project_switch_holds_the_ref_labels_until_refs_land(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|_| {
            let mut state = AppState::new();
            state.local_device_id = Some("local".into());
            state.apply_spaces(vec![git_space("a", "local"), git_space("b", "local")]);
            state.selected_space = Some("a".into());
            state
        });
        let pickers = cx.new(|cx| Pickers::new(state.clone(), cx));
        pickers.update(cx, |pickers, _| {
            pickers.refs = Loadable::Ready(vec![
                repo_ref("main", false, None),
                repo_ref("feature", true, Some("/wt/feature")),
            ]);
            pickers.refs_space = Some("a".into());
            assert_eq!(pickers.ref_label(), SharedString::from("feature"));
            assert_eq!(pickers.checkout_label(), "Current worktree");
        });
        state.update(cx, |state, cx| state.select_space(Some("b".into()), cx));
        cx.run_until_parked();
        pickers.update(cx, |pickers, cx| {
            assert!(matches!(pickers.refs, Loadable::Idle));
            assert_eq!(pickers.ref_label(), SharedString::from("feature"));
            assert_eq!(pickers.checkout_label(), "Current worktree");

            assert!(pickers.filtered_ref_rows(cx).is_empty());
            assert_eq!(
                pickers.checkout_plan(),
                CheckoutPlan::CurrentCheckout { branch: None }
            );
            pickers.refs = Loadable::Ready(vec![repo_ref("trunk", true, None)]);
            pickers.held_ref = None;
            assert_eq!(pickers.ref_label(), SharedString::from("trunk"));
            assert_eq!(pickers.checkout_label(), "Current checkout");
        });
    }

    #[gpui::test]
    fn project_round_trip_puts_the_canvas_checkout_back(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|_| {
            let mut state = AppState::new();
            state.local_device_id = Some("local".into());
            state.apply_spaces(vec![git_space("a", "local"), git_space("b", "local")]);
            state.selected_space = Some("a".into());
            state
        });
        let pickers = cx.new(|cx| Pickers::new(state.clone(), cx));
        pickers.update(cx, |pickers, cx| {
            pickers.pick_checkout(CheckoutKind::NewWorktree, cx);
            pickers.config.branch = Some("main".into());
        });
        state.update(cx, |state, cx| state.select_space(Some("b".into()), cx));
        cx.run_until_parked();

        pickers.read_with(cx, |pickers, _| {
            assert_eq!(pickers.config.checkout, CheckoutKind::Local);
        });
        state.update(cx, |state, cx| state.select_space(Some("a".into()), cx));
        cx.run_until_parked();
        pickers.read_with(cx, |pickers, _| {
            assert_eq!(pickers.config.checkout, CheckoutKind::NewWorktree);
            assert_eq!(pickers.checkout_label(), "New worktree");

            assert_eq!(pickers.config.branch, None);
        });
    }

    #[gpui::test]
    fn canvas_reopens_with_its_checkout_after_another_projects_chat(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|_| {
            let mut state = AppState::new();
            state.local_device_id = Some("local".into());
            state.apply_spaces(vec![git_space("a", "local"), git_space("b", "local")]);
            state.apply_chats(vec![
                serde_json::from_value(serde_json::json!({
                    "id":"in-b", "deviceId":"local", "spaceId":"b", "archived":false,
                    "createdAt":"2026-09-01T00:00:00Z",
                }))
                .unwrap(),
            ]);
            state.selected_space = Some("a".into());
            state
        });
        let pickers = cx.new(|cx| Pickers::new(state.clone(), cx));
        pickers.update(cx, |pickers, cx| {
            pickers.pick_checkout(CheckoutKind::NewWorktree, cx);
        });
        state.update(cx, |state, cx| state.select_chat(Some("in-b".into()), cx));
        cx.run_until_parked();

        state.update(cx, |state, cx| state.select_chat(None, cx));
        cx.run_until_parked();
        pickers.read_with(cx, |pickers, cx| {
            assert_eq!(pickers.state.read(cx).selected_space.as_deref(), Some("a"));
            assert_eq!(pickers.config.checkout, CheckoutKind::NewWorktree);
        });
    }

    #[gpui::test]
    fn a_project_that_lost_git_never_gets_a_worktree_back(cx: &mut gpui::TestAppContext) {
        let state = cx.new(|_| {
            let mut state = AppState::new();
            state.local_device_id = Some("local".into());
            state.apply_spaces(vec![git_space("a", "local"), git_space("b", "local")]);
            state.selected_space = Some("a".into());
            state
        });
        let pickers = cx.new(|cx| Pickers::new(state.clone(), cx));
        pickers.update(cx, |pickers, cx| {
            pickers.pick_checkout(CheckoutKind::NewWorktree, cx);
        });
        state.update(cx, |state, cx| state.select_space(Some("b".into()), cx));
        cx.run_until_parked();
        state.update(cx, |state, _| {
            state.apply_spaces(vec![
                Space {
                    git_detected: false,
                    ..git_space("a", "local")
                },
                git_space("b", "local"),
            ]);
        });
        state.update(cx, |state, cx| state.select_space(Some("a".into()), cx));
        cx.run_until_parked();

        pickers.read_with(cx, |pickers, _| {
            assert_eq!(pickers.config.checkout, CheckoutKind::Local);
        });
    }

    fn bare_model(id: &str, label: &str) -> Model {
        Model {
            id: id.into(),
            label: label.into(),
            description: None,
            reasoning_levels: Vec::new(),
            options: Vec::new(),
        }
    }

    #[gpui::test]
    fn nested_model_settings_navigate_and_preserve_independent_choices(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            cx.set_global(Theme::dark());
            crate::composer::init(cx, Default::default());
        });
        let handle = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Pickers::new(state, cx)
        });
        handle
            .update(cx, |pickers, window, cx| {
                let mut model = bare_model("opus", "Opus");
                model.reasoning_levels = vec![ReasoningLevel::Low, ReasoningLevel::High];
                model.options = ["contextWindow", "serviceTier"]
                    .map(|id| ModelOption {
                        id: id.into(),
                        label: id.into(),
                        default_choice: "standard".into(),
                        choices: ["standard", "extended"]
                            .map(|id| ModelOptionChoice {
                                id: id.into(),
                                label: id.into(),
                            })
                            .into(),
                    })
                    .into();
                pickers.config.harness = Some(HarnessId::ClaudeCode);
                pickers.harnesses =
                    Loadable::Ready(vec![descriptor(HarnessId::ClaudeCode, "Claude Code")]);
                pickers.models.insert(
                    HarnessId::ClaudeCode,
                    Loadable::Ready(vec![model, bare_model("haiku", "Haiku")]),
                );
                pickers.pick_model("opus".into(), cx);
                pickers.open.open(PickerKind::HarnessModel);
                window.focus(&pickers.focus, cx);
                assert_eq!(pickers.setting_groups(cx).len(), 3);
                let key = |key: &str| KeyDownEvent {
                    keystroke: gpui::Keystroke::parse(key).unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                };
                pickers.active = pickers.model_rows_len(cx);
                pickers.on_key_down(&key("right"), window, cx);
                assert_eq!(pickers.setting_menu, Some(ModelSetting::Reasoning));
                pickers.on_key_down(&key("up"), window, cx);
                pickers.on_key_down(&key("enter"), window, cx);
                assert_eq!(pickers.effective_reasoning(cx), Some(ReasoningLevel::Low));
                assert!(pickers.setting_menu.is_none());
                assert!(pickers.is_open());
                for id in ["contextWindow", "serviceTier"] {
                    pickers.open_setting(SettingScope::Tray, ModelSetting::Option(id.into()), cx);
                    assert_eq!(pickers.setting_active, 0);
                    pickers.on_key_down(&key("down"), window, cx);
                    pickers.on_key_down(&key("enter"), window, cx);
                    assert_eq!(pickers.resolved(cx).model_options[id], "extended");
                }

                pickers.open_setting(
                    SettingScope::Tray,
                    ModelSetting::Option("contextWindow".into()),
                    cx,
                );
                assert_eq!(pickers.setting_active, 1);
                pickers.on_key_down(&key("up"), window, cx);
                pickers.on_key_down(&key("enter"), window, cx);
                assert!(
                    !pickers
                        .resolved(cx)
                        .model_options
                        .contains_key("contextWindow")
                );
                assert_eq!(
                    pickers.resolved(cx).model_options["serviceTier"],
                    "extended"
                );
                pickers.open_setting(SettingScope::Tray, ModelSetting::Reasoning, cx);
                pickers.on_key_down(&key("escape"), window, cx);
                assert!(pickers.is_open());
                assert!(pickers.setting_menu.is_none());
                pickers.open_setting(SettingScope::Tray, ModelSetting::Reasoning, cx);
                pickers.pick_model("haiku".into(), cx);
                assert!(pickers.setting_menu.is_none());
                assert!(pickers.setting_groups(cx).is_empty());
            })
            .unwrap();
        for setting in [
            ModelSetting::Reasoning,
            ModelSetting::Option("contextWindow".into()),
            ModelSetting::Option("serviceTier".into()),
        ] {
            handle
                .update(cx, |pickers, _, cx| {
                    pickers.pick_model("opus".into(), cx);
                    pickers.open_setting(SettingScope::Tray, setting, cx);
                })
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
                .unwrap();
        }
        handle
            .update(cx, |pickers, window, cx| {
                pickers.setting_menu = None;
                pickers.active = 0;
                window.focus(&pickers.search.read(cx).focus_handle(cx), cx);
            })
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
            .unwrap();
        cx.simulate_keystrokes(handle.into(), "down down right");
        handle
            .read_with(cx, |pickers, _| {
                assert_eq!(pickers.setting_menu, Some(ModelSetting::Reasoning))
            })
            .unwrap();
        cx.simulate_keystrokes(handle.into(), "down enter");
        handle
            .read_with(cx, |pickers, cx| {
                assert_eq!(pickers.effective_reasoning(cx), Some(ReasoningLevel::High));
                assert!(pickers.setting_menu.is_none());
                assert!(pickers.is_open());
            })
            .unwrap();
    }

    #[gpui::test]
    fn fusion_card_configures_and_selects_the_model(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Theme::dark());
            crate::composer::init(cx, Default::default());
        });
        let handle = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Pickers::new(state, cx)
        });
        let option = |id: &str, label: &str, choices: &[(&str, &str)]| ModelOption {
            id: id.into(),
            label: label.into(),
            default_choice: choices[0].0.into(),
            choices: choices
                .iter()
                .map(|(id, label)| ModelOptionChoice {
                    id: (*id).into(),
                    label: (*label).into(),
                })
                .collect(),
        };
        handle
            .update(cx, |pickers, window, cx| {
                let mut fusion = bare_model("fusion", "Fusion");
                fusion.reasoning_levels = vec![
                    ReasoningLevel::Low,
                    ReasoningLevel::Medium,
                    ReasoningLevel::High,
                    ReasoningLevel::XHigh,
                ];
                fusion.options = vec![
                    option(
                        "lead",
                        "Lead",
                        &[
                            ("claude-fable-5-1", "Claude Fable 5.1"),
                            ("gpt-6-sol", "GPT-6 Sol"),
                        ],
                    ),
                    option(
                        "sidekick",
                        "Sidekick",
                        &[
                            ("swe-2-medium", "SWE-2 Medium"),
                            ("swe-2-high", "SWE-2 High"),
                        ],
                    ),
                    option(
                        "speed",
                        "Fast Mode",
                        &[("standard", "Standard"), ("fast", "Fast")],
                    ),
                ];
                pickers.config.harness = Some(HarnessId::Devin);
                pickers.harnesses = Loadable::Ready(vec![descriptor(HarnessId::Devin, "Devin")]);
                pickers.models.insert(
                    HarnessId::Devin,
                    Loadable::Ready(vec![
                        bare_model("adaptive", "Adaptive"),
                        fusion,
                        bare_model("swe-2-high", "SWE-2"),
                    ]),
                );
                pickers.pick_model("adaptive".into(), cx);
                pickers.open.open(PickerKind::HarnessModel);
                window.focus(&pickers.focus, cx);

                let rows = pickers.model_rows(cx);
                let configured: Vec<_> =
                    rows.iter().map(|r| configured_in_place(&r.model)).collect();
                assert_eq!(configured, [false, true, false]);

                pickers.open_config(1, cx);
                let labels: Vec<_> = pickers
                    .card_groups(cx)
                    .iter()
                    .map(|g| g.label.clone())
                    .collect();
                assert_eq!(labels, ["Lead", "Effort", "Sidekick", "Fast Mode"]);

                assert_eq!(pickers.resolved(cx).model.as_deref(), Some("adaptive"));

                pickers.open_setting(SettingScope::Card, ModelSetting::Option("lead".into()), cx);
                pickers.setting_active = 1;
                pickers.activate_setting_choice(cx);
                assert_eq!(pickers.resolved(cx).model.as_deref(), Some("fusion"));
                assert_eq!(pickers.resolved(cx).model_options["lead"], "gpt-6-sol");

                pickers.open_setting(SettingScope::Card, ModelSetting::Reasoning, cx);
                pickers.setting_active = 3;
                pickers.activate_setting_choice(cx);
                assert_eq!(pickers.effective_reasoning(cx), Some(ReasoningLevel::XHigh));

                let fast = pickers
                    .card_groups(cx)
                    .into_iter()
                    .find(|g| g.label == "Fast Mode")
                    .unwrap();
                assert!(is_toggle(&fast));
                pickers.toggle_card_option(fast, cx);
                let resolved = pickers.resolved(cx);
                assert_eq!(resolved.model_options["speed"], "fast");
                assert_eq!(resolved.model_options["lead"], "gpt-6-sol");

                pickers.open_setting(
                    SettingScope::Card,
                    ModelSetting::Option("sidekick".into()),
                    cx,
                );
                assert_eq!(pickers.setting_scope, SettingScope::Card);
                pickers.close_config();
                assert!(pickers.setting_menu.is_none());
                assert!(pickers.config_row.is_none());
            })
            .unwrap();

        handle
            .update(cx, |pickers, _, cx| {
                pickers.open_config(1, cx);
            })
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
            .unwrap();
        handle
            .update(cx, |pickers, _, cx| {
                pickers.open_setting(SettingScope::Card, ModelSetting::Option("lead".into()), cx);
            })
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
            .unwrap();
        handle
            .read_with(cx, |pickers, _| {
                assert_eq!(pickers.config_row, Some(1));
                assert_eq!(
                    pickers.setting_menu,
                    Some(ModelSetting::Option("lead".into()))
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn fusion_card_mouse_paths(cx: &mut gpui::TestAppContext) {
        use std::{cell::Cell, rc::Rc};
        struct CardFixture {
            pickers: Entity<Pickers>,
            bounds: Rc<Cell<gpui::Bounds<gpui::Pixels>>>,
        }
        impl Render for CardFixture {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let measured = self.bounds.clone();
                let menu = self.pickers.update(cx, |pickers, cx| {
                    let content = pickers.render_harness_model_popover(cx);
                    pickers.popover_frame_flush(304.0, content, cx)
                });
                div().size_full().relative().child(
                    div()
                        .absolute()
                        .top(px(60.0))
                        .left(px(32.0))
                        .w(px(304.0))
                        .child(menu)
                        .child(
                            gpui::canvas(move |bounds, _, _| measured.set(bounds), |_, _, _, _| {})
                                .absolute()
                                .inset_0(),
                        ),
                )
            }
        }
        cx.update(|cx| cx.set_global(Theme::dark()));
        let measured = Rc::new(Cell::new(gpui::Bounds::default()));
        let handle = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            let pickers = cx.new(|cx| Pickers::new(state, cx));
            pickers.update(cx, |pickers, cx| {
                let option = |id: &str, label: &str, choices: &[(&str, &str)]| ModelOption {
                    id: id.into(),
                    label: label.into(),
                    default_choice: choices[0].0.into(),
                    choices: choices
                        .iter()
                        .map(|(id, label)| ModelOptionChoice {
                            id: (*id).into(),
                            label: (*label).into(),
                        })
                        .collect(),
                };
                let mut fusion = bare_model("fusion", "Fusion");
                fusion.reasoning_levels = vec![ReasoningLevel::Medium, ReasoningLevel::High];
                fusion.options = vec![
                    option(
                        "lead",
                        "Lead",
                        &[("a", "Lead A"), ("b", "Lead B"), ("c", "Lead C")],
                    ),
                    option("sidekick", "Sidekick", &[("x", "Side X"), ("y", "Side Y")]),
                    option(
                        "speed",
                        "Fast Mode",
                        &[("standard", "Standard"), ("fast", "Fast")],
                    ),
                ];
                pickers.config.harness = Some(HarnessId::Devin);
                pickers.harnesses = Loadable::Ready(vec![descriptor(HarnessId::Devin, "Devin")]);
                pickers.models.insert(
                    HarnessId::Devin,
                    Loadable::Ready(vec![bare_model("adaptive", "Adaptive"), fusion]),
                );
                pickers.open.open(PickerKind::HarnessModel);
                pickers.pick_model("adaptive".into(), cx);
            });
            CardFixture {
                pickers,
                bounds: measured.clone(),
            }
        });
        let pickers = handle
            .read_with(cx, |fixture, _| fixture.pickers.clone())
            .unwrap();
        let hover = |window: &mut Window, cx: &mut App, position| {
            window.dispatch_event(
                gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                    position,
                    ..Default::default()
                }),
                cx,
            );
            window.draw(cx).clear();
            window.draw(cx).clear();
        };
        let click = |window: &mut Window, cx: &mut App, position| {
            for input in [
                gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                    button: gpui::MouseButton::Left,
                    position,
                    click_count: 1,
                    ..Default::default()
                }),
                gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                    button: gpui::MouseButton::Left,
                    position,
                    click_count: 1,
                    ..Default::default()
                }),
            ] {
                window.dispatch_event(input, cx);
            }
            window.draw(cx).clear();
            window.draw(cx).clear();
        };
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
            .unwrap();
        let parent = measured.get();

        let mut row = None;
        for step in 0..60 {
            let at = gpui::point(
                parent.left() + px(60.0),
                parent.top() + px(4.0 * step as f32),
            );
            cx.update_window(handle.into(), |_, window, cx| hover(window, cx, at))
                .unwrap();
            if pickers.read_with(cx, |p, _| p.config_row) == Some(1) {
                row = Some(at);
                break;
            }
        }
        row.expect("hovering the Fusion row opens its card");
        let card = pickers
            .read_with(cx, |p, _| p.config_bounds)
            .expect("card measured");
        assert!(card.left() > parent.right(), "card opens beside the menu");

        let mut lead = None;
        for step in 0..40 {
            let at = gpui::point(card.left() + px(40.0), card.top() + px(3.0 * step as f32));
            cx.update_window(handle.into(), |_, window, cx| hover(window, cx, at))
                .unwrap();
            if pickers.read_with(cx, |p, _| p.setting_menu.clone())
                == Some(ModelSetting::Option("lead".into()))
            {
                lead = Some(at);
                break;
            }
        }
        let lead = lead.expect("hovering Lead opens its choices");
        let list = pickers
            .read_with(cx, |p, _| p.setting_bounds)
            .expect("choices measured");
        assert!(list.left() > card.right());

        let target = gpui::point(list.left() + px(12.0), list.bottom() - px(10.0));
        for t in 1..=10 {
            let f = t as f32 / 10.0;
            let at = gpui::point(
                lead.x + (target.x - lead.x) * f,
                lead.y + (target.y - lead.y) * f,
            );
            cx.update_window(handle.into(), |_, window, cx| hover(window, cx, at))
                .unwrap();
            pickers.read_with(cx, |p, _| {
                assert_eq!(p.config_row, Some(1), "card closed at step {t}");
                assert_eq!(
                    p.setting_menu,
                    Some(ModelSetting::Option("lead".into())),
                    "choices closed at step {t}"
                );
            });
        }

        cx.update_window(handle.into(), |_, window, cx| {
            click(window, cx, target);
            hover(window, cx, target + gpui::point(px(3.0), px(-2.0)));
        })
        .unwrap();
        pickers.read_with(cx, |p, cx| {
            assert_eq!(p.resolved(cx).model.as_deref(), Some("fusion"));
            assert_eq!(p.resolved(cx).model_options["lead"], "c");
            assert!(p.setting_menu.is_none());
            assert_eq!(p.config_row, Some(1), "a pick keeps the card open");

            assert!(p.setting_groups(cx).is_empty());
            assert!(!p.card_groups(cx).is_empty());
        });

        cx.update_window(handle.into(), |_, window, cx| {
            hover(window, cx, card.center());
            hover(window, cx, gpui::point(px(4.0), px(4.0)));
        })
        .unwrap();
        pickers.read_with(cx, |p, _| assert!(p.config_row.is_none()));
    }

    #[gpui::test]
    fn nested_model_menu_mouse_paths_work_on_both_sides(cx: &mut gpui::TestAppContext) {
        use std::{cell::Cell, rc::Rc};
        struct MouseFixture {
            pickers: Entity<Pickers>,
            on_left: bool,
            bounds: Rc<Cell<gpui::Bounds<gpui::Pixels>>>,
        }
        impl Render for MouseFixture {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let measured = self.bounds.clone();
                let menu = self.pickers.update(cx, |pickers, cx| {
                    let content = pickers.render_harness_model_popover(cx);
                    pickers.popover_frame_flush(304.0, content, cx)
                });
                div().size_full().relative().child(
                    div()
                        .absolute()
                        .top(px(100.0))
                        .w(px(304.0))
                        .when(self.on_left, |el| el.right(px(32.0)))
                        .when(!self.on_left, |el| el.left(px(32.0)))
                        .child(menu)
                        .child(
                            gpui::canvas(move |bounds, _, _| measured.set(bounds), |_, _, _, _| {})
                                .absolute()
                                .inset_0(),
                        ),
                )
            }
        }
        cx.update(|cx| cx.set_global(Theme::dark()));
        for on_left in [false, true] {
            let measured = Rc::new(Cell::new(gpui::Bounds::default()));
            let handle = cx.add_window(|_, cx| {
                let state = cx.new(|_| AppState::new());
                let pickers = cx.new(|cx| Pickers::new(state, cx));
                pickers.update(cx, |pickers, cx| {
                    let mut model = bare_model("test", "Test model");
                    model.reasoning_levels = vec![ReasoningLevel::Low, ReasoningLevel::High];
                    model.options.push(ModelOption {
                        id: "contextWindow".into(),
                        label: "Context window".into(),
                        choices: ["200k", "1m"]
                            .map(|id| ModelOptionChoice {
                                id: id.into(),
                                label: id.into(),
                            })
                            .into(),
                        default_choice: "200k".into(),
                    });
                    pickers.config.harness = Some(HarnessId::ClaudeCode);
                    pickers.harnesses =
                        Loadable::Ready(vec![descriptor(HarnessId::ClaudeCode, "Claude Code")]);
                    pickers
                        .models
                        .insert(HarnessId::ClaudeCode, Loadable::Ready(vec![model]));
                    pickers.open.open(PickerKind::HarnessModel);
                    pickers.pick_model("test".into(), cx);
                });
                MouseFixture {
                    pickers,
                    on_left,
                    bounds: measured.clone(),
                }
            });
            let pickers = handle
                .read_with(cx, |fixture, _| fixture.pickers.clone())
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
                .unwrap();
            let parent = measured.get();
            let trigger = gpui::point(
                parent.center().x,
                parent.bottom() - px(popover::CARD_INSET + 30.0 + popover::MENU_GAP + 15.0),
            );
            let click = |window: &mut Window, cx: &mut App, position| {
                window.dispatch_event(
                    gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                        position,
                        ..Default::default()
                    }),
                    cx,
                );
                window.dispatch_event(
                    gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                        button: gpui::MouseButton::Left,
                        position,
                        click_count: 1,
                        ..Default::default()
                    }),
                    cx,
                );
                window.dispatch_event(
                    gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                        button: gpui::MouseButton::Left,
                        position,
                        click_count: 1,
                        ..Default::default()
                    }),
                    cx,
                );
            };
            let hover = |window: &mut Window, cx: &mut App, position| {
                window.dispatch_event(
                    gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                        position,
                        ..Default::default()
                    }),
                    cx,
                );
                window.draw(cx).clear();
                window.draw(cx).clear();
            };
            cx.update_window(handle.into(), |_, window, cx| {
                hover(window, cx, trigger);
                window.draw(cx).clear();
                window.draw(cx).clear();
            })
            .unwrap();
            let submenu = pickers.read_with(cx, |pickers, _| {
                assert_eq!(pickers.setting_menu, Some(ModelSetting::Reasoning));
                assert_eq!(pickers.setting_on_left, on_left);
                pickers
                    .setting_bounds
                    .expect("submenu measured after opening")
            });
            if on_left {
                assert!(submenu.right() < parent.left());
            } else {
                assert!(submenu.left() > parent.right());
            }

            cx.update_window(handle.into(), |_, window, cx| {
                click(window, cx, trigger);
                window.draw(cx).clear();
            })
            .unwrap();
            pickers.read_with(cx, |pickers, _| {
                assert!(
                    pickers.setting_menu.is_none(),
                    "trigger click dismisses the hovered submenu"
                );
                assert!(pickers.is_open());
            });
            cx.update_window(handle.into(), |_, window, cx| {
                hover(window, cx, trigger + gpui::point(px(2.0), px(0.0)));
                assert!(pickers.read(cx).setting_menu.is_none());
                hover(window, cx, gpui::point(px(8.0), px(8.0)));
                hover(window, cx, trigger);
            })
            .unwrap();

            let diagonal = gpui::point(
                if on_left {
                    parent.left() + px(8.0)
                } else {
                    parent.right() - px(8.0)
                },
                trigger.y + px(32.0),
            );
            cx.update_window(handle.into(), |_, window, cx| {
                hover(window, cx, diagonal);
                assert_eq!(pickers.read(cx).setting_menu, Some(ModelSetting::Reasoning));
                assert!(pickers.read(cx).setting_hover.pending().is_some());
            })
            .unwrap();
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(200));
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                hover(
                    window,
                    cx,
                    diagonal + gpui::point(px(if on_left { -3.0 } else { 3.0 }), px(0.0)),
                );
            })
            .unwrap();
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(200));
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                assert_eq!(
                    pickers.read(cx).setting_menu,
                    Some(ModelSetting::Reasoning),
                    "forward progress renews grace"
                );
                hover(window, cx, submenu.center());
            })
            .unwrap();
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(400));
            cx.run_until_parked();
            pickers.read_with(cx, |pickers, _| {
                assert_eq!(pickers.setting_menu, Some(ModelSetting::Reasoning));
                assert!(pickers.setting_hover.pending().is_none());
            });

            cx.update_window(handle.into(), |_, window, cx| {
                hover(window, cx, trigger);
                hover(window, cx, diagonal);
            })
            .unwrap();
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(350));
            cx.run_until_parked();
            pickers.read_with(cx, |pickers, _| {
                assert_eq!(
                    pickers.setting_menu,
                    Some(ModelSetting::Option("contextWindow".into()))
                );
            });

            cx.update_window(handle.into(), |_, window, cx| {
                hover(window, cx, trigger);
                hover(window, cx, diagonal);
                hover(window, cx, trigger + gpui::point(px(0.0), px(32.0)));
                assert_eq!(
                    pickers.read(cx).setting_menu,
                    Some(ModelSetting::Option("contextWindow".into()))
                );
                hover(window, cx, trigger);
                hover(window, cx, diagonal);
                click(window, cx, diagonal);
                window.draw(cx).clear();
            })
            .unwrap();
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(400));
            cx.run_until_parked();
            pickers.read_with(cx, |pickers, _| {
                assert!(pickers.setting_menu.is_none());
                assert!(pickers.setting_hover.pending().is_none());
                assert!(pickers.is_open());
            });
            cx.update_window(handle.into(), |_, window, cx| hover(window, cx, trigger))
                .unwrap();
            let gap_x = if on_left {
                (submenu.right() + parent.left()) / 2.0
            } else {
                (parent.right() + submenu.left()) / 2.0
            };

            for outside in [
                gpui::point(gap_x, submenu.bottom() + px(20.0)),
                gpui::point(parent.center().x, parent.top() + px(60.0)),
                gpui::point(px(8.0), px(8.0)),
            ] {
                cx.update_window(handle.into(), |_, window, cx| {
                    hover(window, cx, outside);
                    assert!(pickers.read(cx).setting_menu.is_none());
                    assert_eq!(pickers.read(cx).active, 0);
                    assert!(pickers.read(cx).is_open());
                    hover(window, cx, trigger);
                    assert_eq!(pickers.read(cx).setting_menu, Some(ModelSetting::Reasoning));
                })
                .unwrap();
            }

            let target = gpui::point(
                submenu.left() + px(30.0),
                submenu.bottom() - px(popover::CARD_INSET + 30.0 + popover::MENU_GAP + 15.0),
            );
            for position in [gpui::point(gap_x, trigger.y + px(16.0)), target] {
                cx.update_window(handle.into(), |_, window, cx| {
                    window.dispatch_event(
                        gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                            position,
                            ..Default::default()
                        }),
                        cx,
                    );
                    window.draw(cx).clear();
                })
                .unwrap();
                cx.executor().advance_clock(Duration::from_secs(2));
                cx.run_until_parked();
                pickers.read_with(cx, |pickers, _| {
                    assert!(pickers.is_open());
                    assert_eq!(pickers.setting_menu, Some(ModelSetting::Reasoning));
                });
            }
            cx.update_window(handle.into(), |_, window, cx| click(window, cx, target))
                .unwrap();
            pickers.read_with(cx, |pickers, cx| {
                assert_eq!(pickers.effective_reasoning(cx), Some(ReasoningLevel::Low));
                assert!(pickers.setting_menu.is_none());
                assert!(pickers.is_open());
            });

            cx.update_window(handle.into(), |_, window, cx| {
                window.draw(cx).clear();
                hover(window, cx, trigger);
                hover(window, cx, trigger + gpui::point(px(0.0), px(32.0)));
                window.draw(cx).clear();
                window.draw(cx).clear();
            })
            .unwrap();
            pickers.read_with(cx, |pickers, _| {
                assert_eq!(
                    pickers.setting_menu,
                    Some(ModelSetting::Option("contextWindow".into()))
                );
                assert!(pickers.is_open());
            });

            cx.update_window(handle.into(), |_, window, cx| {
                click(
                    window,
                    cx,
                    gpui::point(parent.center().x, parent.top() + px(60.0)),
                );
                pickers.read_with(cx, |pickers, cx| {
                    assert!(pickers.setting_menu.is_none());
                    assert!(pickers.is_open());
                    assert!(pickers.search.read(cx).focus_handle(cx).is_focused(window));
                });
                window.draw(cx).clear();
                hover(window, cx, trigger);
                window.draw(cx).clear();
                window.draw(cx).clear();
            })
            .unwrap();
            pickers.read_with(cx, |pickers, _| assert!(pickers.setting_menu.is_some()));
            cx.update_window(handle.into(), |_, window, cx| {
                click(window, cx, gpui::point(px(8.0), px(8.0)))
            })
            .unwrap();
            pickers.read_with(cx, |pickers, _| assert!(!pickers.is_open()));
        }
    }

    #[gpui::test]
    fn remembered_options_stay_valid_for_the_sent_model_without_a_catalog(
        cx: &mut gpui::TestAppContext,
    ) {
        let one_m = serde_json::Value::String("1m".into());
        let mut opus = bare_model("opus", "Opus");
        opus.options.push(ModelOption {
            id: "contextWindow".into(),
            label: "Context window".into(),
            choices: ["200k", "1m"]
                .map(|id| ModelOptionChoice {
                    id: id.into(),
                    label: id.into(),
                })
                .into(),
            default_choice: "200k".into(),
        });
        let state = cx.new(|_| AppState::new());
        let pickers = cx.new(|cx| Pickers::new(state, cx));
        pickers.update(cx, |pickers, cx| {
            pickers.defaults.harness = Some(HarnessId::ClaudeCode);
            pickers.models.insert(
                HarnessId::ClaudeCode,
                Loadable::Ready(vec![opus.clone(), bare_model("haiku", "Haiku")]),
            );
            pickers.pick_model("opus".into(), cx);
            pickers.pick_option("contextWindow".into(), "1m".into(), false, cx);
            let resolved = pickers.resolved(cx);
            assert_eq!(resolved.model.as_deref(), Some("opus"));
            assert_eq!(resolved.model_options.get("contextWindow"), Some(&one_m));

            pickers.pick_model("haiku".into(), cx);
            assert!(pickers.resolved(cx).model_options.is_empty());

            for catalog in [
                Loadable::Idle,
                Loadable::Loading,
                Loadable::Error("down".into()),
            ] {
                pickers.config = DraftConfig::default();
                pickers.models.insert(HarnessId::ClaudeCode, catalog);
                let resolved = pickers.resolved(cx);
                assert_eq!(resolved.model.as_deref(), Some("haiku"));
                assert!(
                    resolved.model_options.is_empty(),
                    "Opus's 1M pick must not ride along with Haiku"
                );
            }

            pickers.pick_model("opus".into(), cx);
            let resolved = pickers.resolved(cx);
            assert_eq!(resolved.model.as_deref(), Some("opus"));
            assert_eq!(resolved.model_options.get("contextWindow"), Some(&one_m));
        });
    }

    fn descriptor(id: HarnessId, name: &str) -> HarnessDescriptor {
        HarnessDescriptor {
            id,
            name: name.into(),
            installed: true,
            can_install: false,
            enabled: Some(true),
            reasoning_levels: Vec::new(),
            steering_mode: space_proto::SteeringMode::StepBoundary,
            supports_steering: false,
            access_modes: Vec::new(),
            supports_plan: false,
        }
    }
    #[gpui::test]
    fn model_name_never_reads_select_model_while_anything_can_still_name_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            cx.set_global(Theme::dark());
            let mut settings = crate::settings::UiSettings::default();
            settings.compact_model_picker = true;
            crate::settings::init(settings, dir.path(), cx);
        });
        let handle = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Pickers::new(state, cx)
        });
        let named = |label: &str| ModelName::Named(label.into());
        handle
            .update(cx, |picker, _, cx| {
                picker.config.harness = Some(HarnessId::Codex);
                picker.defaults.remember_model(
                    HarnessId::Codex,
                    "gpt-6-luna".into(),
                    "GPT-6-Luna".into(),
                );
                assert_eq!(picker.model_name(cx), named("GPT-6-Luna"));

                picker.harnesses = Loadable::Ready(vec![descriptor(HarnessId::Codex, "Codex")]);
                picker.models.insert(HarnessId::Codex, Loadable::Loading);
                assert_eq!(picker.model_name(cx), named("GPT-6-Luna"));

                picker.config.model = Some("gpt-7".into());
                assert_eq!(picker.model_name(cx), named("gpt-7"));

                picker.config.model = None;
                picker.defaults.model_by_harness.clear();
                assert_eq!(picker.model_name(cx), ModelName::Loading);
                picker.harnesses = Loadable::Loading;
                assert_eq!(picker.model_name(cx), ModelName::Loading);

                picker.harnesses = Loadable::Ready(vec![descriptor(HarnessId::Codex, "Codex")]);
                picker.models.insert(
                    HarnessId::Codex,
                    Loadable::Ready(vec![bare_model("gpt-a", "A"), bare_model("gpt-b", "B")]),
                );
                assert_eq!(picker.model_name(cx), named("A"));

                picker
                    .models
                    .insert(HarnessId::Codex, Loadable::Ready(Vec::new()));
                assert_eq!(picker.model_name(cx), ModelName::None { no_agents: false });
                picker
                    .models
                    .insert(HarnessId::Codex, Loadable::Error("offline".into()));
                assert_eq!(picker.model_name(cx), ModelName::None { no_agents: false });

                picker.defaults.remember_model(
                    HarnessId::Codex,
                    "gpt-6-luna".into(),
                    "GPT-6-Luna".into(),
                );
                assert_eq!(picker.model_name(cx), named("GPT-6-Luna"));
            })
            .unwrap();
    }

    #[gpui::test]
    fn compact_panel_shortcuts_drive_models_providers_and_effort(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            cx.set_global(Theme::dark());
            let mut settings = crate::settings::UiSettings::default();
            settings.compact_model_picker = true;
            crate::settings::init(settings, dir.path(), cx);
        });
        let laddered = |id: &str, label: &str| {
            let mut model = bare_model(id, label);
            model.reasoning_levels = vec![ReasoningLevel::Low, ReasoningLevel::High];
            model
        };
        let handle = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            let mut picker = Pickers::new(state, cx);
            picker.config.harness = Some(HarnessId::Codex);
            picker.harnesses = Loadable::Ready(vec![
                descriptor(HarnessId::Codex, "Codex"),
                descriptor(HarnessId::ClaudeCode, "Claude"),
            ]);
            picker.models.insert(
                HarnessId::Codex,
                Loadable::Ready(vec![
                    laddered("model", "Model"),
                    laddered("other", "Other model"),
                    laddered("third", "Third model"),
                ]),
            );
            picker.models.insert(
                HarnessId::ClaudeCode,
                Loadable::Ready(vec![laddered("claude", "Claude model")]),
            );
            picker
        });
        handle
            .update(cx, |picker, window, cx| picker.open_model_menu(window, cx))
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
            .unwrap();

        cx.simulate_keystrokes(handle.into(), "down");
        handle
            .read_with(cx, |picker, cx| {
                assert!(picker.compact_model_list);
                assert_eq!(picker.model_rows(cx)[picker.active].model.id, "other");
            })
            .unwrap();
        cx.simulate_keystrokes(handle.into(), "enter");
        handle
            .read_with(cx, |picker, cx| {
                assert!(!picker.compact_model_list);
                assert_eq!(picker.selected_model(cx).unwrap().id, "other");
            })
            .unwrap();

        cx.simulate_keystrokes(handle.into(), "up");
        handle
            .read_with(cx, |picker, cx| {
                assert!(picker.compact_model_list);
                assert_eq!(picker.model_rows(cx)[picker.active].model.id, "model");
            })
            .unwrap();
        cx.simulate_keystrokes(handle.into(), "escape");
        handle
            .read_with(cx, |picker, cx| {
                assert!(!picker.compact_model_list);
                assert_eq!(picker.selected_model(cx).unwrap().id, "other");
            })
            .unwrap();

        cx.simulate_keystrokes(handle.into(), "down");
        cx.simulate_keystrokes(handle.into(), "cmd-shift-f");
        handle
            .read_with(cx, |picker, cx| {
                assert!(picker.defaults.is_favorite(HarnessId::Codex, "third"));
                assert_eq!(picker.active, 0, "Favorite should move to the first row");
                assert_eq!(picker.model_rows(cx)[picker.active].model.id, "third");
                assert_eq!(picker.selected_model(cx).unwrap().id, "other");
            })
            .unwrap();
        cx.simulate_keystrokes(handle.into(), "cmd-shift-f");
        handle
            .read_with(cx, |picker, cx| {
                assert!(!picker.defaults.is_favorite(HarnessId::Codex, "third"));
                assert_eq!(
                    picker.active, 2,
                    "Focus must follow the unstarred model back"
                );
                assert_eq!(picker.model_rows(cx)[picker.active].model.id, "third");
            })
            .unwrap();

        cx.simulate_keystrokes(handle.into(), "escape");
        cx.simulate_keystrokes(handle.into(), "tab");
        handle
            .read_with(cx, |picker, cx| {
                assert!(!picker.compact_model_list);
                assert_eq!(picker.resolved(cx).harness, Some(HarnessId::ClaudeCode));
            })
            .unwrap();
        cx.simulate_keystrokes(handle.into(), "tab");
        handle
            .read_with(cx, |picker, cx| {
                assert_eq!(picker.resolved(cx).harness, Some(HarnessId::Codex));
                assert_eq!(picker.selected_model(cx).unwrap().id, "other");
            })
            .unwrap();
        cx.simulate_keystrokes(handle.into(), "shift-tab");
        handle
            .read_with(cx, |picker, cx| {
                assert_eq!(picker.resolved(cx).harness, Some(HarnessId::ClaudeCode));
            })
            .unwrap();

        let haptics_before = handle
            .read_with(cx, |_, _| crate::haptics::step_count())
            .unwrap();
        cx.simulate_keystrokes(handle.into(), "home home");
        handle
            .read_with(cx, |picker, cx| {
                assert_eq!(picker.effective_reasoning(cx), Some(ReasoningLevel::Low))
            })
            .unwrap();
        cx.simulate_keystrokes(handle.into(), "right right left right");
        handle
            .read_with(cx, |picker, cx| {
                assert_eq!(picker.effective_reasoning(cx), Some(ReasoningLevel::High));
                assert_eq!(crate::haptics::step_count() - haptics_before, 4);
            })
            .unwrap();
    }

    #[gpui::test]
    fn compact_panel_lists_settings_of_models_configured_in_place(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            cx.set_global(Theme::dark());
            let mut settings = crate::settings::UiSettings::default();
            settings.compact_model_picker = true;
            crate::settings::init(settings, dir.path(), cx);
        });
        let handle = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Pickers::new(state, cx)
        });
        let option = |id: &str, label: &str, choices: &[(&str, &str)]| ModelOption {
            id: id.into(),
            label: label.into(),
            default_choice: choices[0].0.into(),
            choices: choices
                .iter()
                .map(|(id, label)| ModelOptionChoice {
                    id: (*id).into(),
                    label: (*label).into(),
                })
                .collect(),
        };
        handle
            .update(cx, |pickers, _, cx| {
                let mut fusion = bare_model("fusion", "Fusion");
                fusion.reasoning_levels = vec![ReasoningLevel::Medium, ReasoningLevel::High];
                fusion.options = vec![
                    option(
                        "sidekick",
                        "Sidekick",
                        &[("swe-2", "SWE-2"), ("swe-3", "SWE-3")],
                    ),
                    option("lead", "Lead", &[("fable", "Fable"), ("sol", "Sol")]),
                ];
                pickers.config.harness = Some(HarnessId::Devin);
                pickers.harnesses = Loadable::Ready(vec![descriptor(HarnessId::Devin, "Devin")]);
                pickers.models.insert(
                    HarnessId::Devin,
                    Loadable::Ready(vec![bare_model("adaptive", "Adaptive"), fusion]),
                );
                pickers.pick_model("fusion".into(), cx);

                let hidden = pickers.compact_hidden_options(cx);
                let visible: Vec<_> = pickers
                    .setting_groups(cx)
                    .into_iter()
                    .filter(|g| Pickers::compact_option_visible(&g.id, &hidden))
                    .map(|g| g.id)
                    .collect();
                assert_eq!(
                    visible,
                    [
                        ModelSetting::Option("lead".into()),
                        ModelSetting::Option("sidekick".into())
                    ]
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn compact_fast_button_toggles_cursor_fast_by_default_models(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            cx.set_global(Theme::dark());
            let mut settings = crate::settings::UiSettings::default();
            settings.compact_model_picker = true;
            crate::settings::init(settings, dir.path(), cx);
        });
        let handle = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Pickers::new(state, cx)
        });
        handle
            .update(cx, |pickers, window, cx| {
                let mut grok = bare_model("grok-4.6", "Grok 4.6");
                grok.options = vec![ModelOption {
                    id: "fast".into(),
                    label: "Fast".into(),
                    default_choice: "true".into(),
                    choices: [("false", "false"), ("true", "Fast\u{200b}")]
                        .iter()
                        .map(|(id, label)| ModelOptionChoice {
                            id: (*id).into(),
                            label: (*label).into(),
                        })
                        .collect(),
                }];
                pickers.config.harness = Some(HarnessId::Cursor);
                pickers.harnesses = Loadable::Ready(vec![descriptor(HarnessId::Cursor, "Cursor")]);
                pickers
                    .models
                    .insert(HarnessId::Cursor, Loadable::Ready(vec![grok]));
                pickers.pick_model("grok-4.6".into(), cx);

                let (option, next, default, fast) = pickers.compact_fast_choice(cx).unwrap();
                assert_eq!((next.as_str(), default, fast), ("false", false, true));
                pickers.pick_option(option, next, default, cx);
                let (option, next, default, fast) = pickers.compact_fast_choice(cx).unwrap();
                assert_eq!((next.as_str(), default, fast), ("true", true, false));
                pickers.pick_option(option, next, default, cx);
                assert!(pickers.compact_fast_choice(cx).unwrap().3);
                assert!(!pickers.explicit_options(cx).contains_key("fast"));

                pickers.open.open(PickerKind::HarnessModel);
                let key = |key: &str| KeyDownEvent {
                    keystroke: gpui::Keystroke::parse(key).unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                };
                pickers.on_key_down(&key("f"), window, cx);
                assert!(!pickers.compact_fast_choice(cx).unwrap().3);
                pickers.on_key_down(&key("cmd-f"), window, cx);
                assert!(!pickers.compact_fast_choice(cx).unwrap().3);
                pickers.on_key_down(&key("f"), window, cx);
                assert!(pickers.compact_fast_choice(cx).unwrap().3);
            })
            .unwrap();
    }

    #[gpui::test]
    fn compact_list_hides_loading_and_failed_harnesses(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            cx.set_global(Theme::dark());
            let mut settings = crate::settings::UiSettings::default();
            settings.compact_model_picker = true;
            crate::settings::init(settings, dir.path(), cx);
        });
        let handle = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            let mut picker = Pickers::new(state, cx);
            picker.config.harness = Some(HarnessId::Codex);
            picker.harnesses = Loadable::Ready(vec![
                descriptor(HarnessId::Codex, "Codex"),
                descriptor(HarnessId::ClaudeCode, "Claude"),
                descriptor(HarnessId::Grok, "Grok"),
            ]);
            picker.models.insert(
                HarnessId::Codex,
                Loadable::Ready(vec![bare_model("model", "Model")]),
            );
            picker.models.insert(
                HarnessId::ClaudeCode,
                Loadable::Error("Catalog timed out".into()),
            );
            picker.models.insert(HarnessId::Grok, Loadable::Loading);
            picker
        });
        handle
            .update(cx, |picker, window, cx| {
                picker.open_model_menu(window, cx);
                picker.show_compact_models(cx);
                assert_eq!(picker.model_rows_len(cx), 1);
            })
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
            .unwrap();

        cx.simulate_keystrokes(handle.into(), "down");
        handle
            .read_with(cx, |picker, _| assert_eq!(picker.active, 0))
            .unwrap();
        handle
            .update(cx, |picker, _, cx| {
                picker.models.insert(
                    HarnessId::ClaudeCode,
                    Loadable::Ready(vec![bare_model("claude", "Claude model")]),
                );
                picker.catalog_rev += 1;

                assert_eq!(picker.model_rows_len(cx), 2);
                assert_eq!(picker.model_rows(cx)[1].harness, HarnessId::ClaudeCode);
                picker.activate_model_index(1, cx);
                assert_eq!(picker.resolved(cx).harness, Some(HarnessId::ClaudeCode));
                assert_eq!(picker.resolved(cx).model.as_deref(), Some("claude"));
                picker.show_compact_models(cx);
                assert_eq!(picker.model_rows_len(cx), 2);
                assert_eq!(
                    picker.model_rows(cx)[picker.active].harness,
                    HarnessId::ClaudeCode
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn compact_slider_drives_cursor_effort_option(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            cx.set_global(Theme::dark());
            let mut settings = crate::settings::UiSettings::default();
            settings.compact_model_picker = true;
            crate::settings::init(settings, dir.path(), cx);
        });
        let handle = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Pickers::new(state, cx)
        });
        handle
            .update(cx, |picker, _, cx| {
                let mut opus = bare_model("claude-opus-5", "Claude Opus 5");
                opus.options = vec![ModelOption {
                    id: "effort".into(),
                    label: "Effort".into(),
                    default_choice: "high".into(),
                    choices: [("low", "Low"), ("medium", "Medium"), ("high", "High")]
                        .iter()
                        .map(|(id, label)| ModelOptionChoice {
                            id: (*id).into(),
                            label: (*label).into(),
                        })
                        .collect(),
                }];
                picker.config.harness = Some(HarnessId::Cursor);
                picker.harnesses = Loadable::Ready(vec![descriptor(HarnessId::Cursor, "Cursor")]);
                picker
                    .models
                    .insert(HarnessId::Cursor, Loadable::Ready(vec![opus]));
                picker.pick_model("claude-opus-5".into(), cx);
                let effort = picker.compact_effort(cx).unwrap();
                assert_eq!(effort.labels, ["Low", "Medium", "High"]);
                assert_eq!(effort.selected, 2);

                assert_eq!(picker.compact_hidden_options(cx), ["effort"]);
                picker.pick_compact_effort(effort, 0, cx);
                assert_eq!(picker.resolved(cx).model_options["effort"], "low");
                assert_eq!(picker.compact_effort(cx).unwrap().selected, 0);

                let effort = picker.compact_effort(cx).unwrap();
                picker.pick_compact_effort(effort, 2, cx);
                assert!(!picker.explicit_options(cx).contains_key("effort"));
            })
            .unwrap();
    }

    #[gpui::test]
    fn switching_provider_restores_its_last_model_and_effort(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            cx.set_global(Theme::dark());
            let mut settings = crate::settings::UiSettings::default();
            settings.compact_model_picker = true;
            crate::settings::init(settings, dir.path(), cx);
        });
        let handle = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            Pickers::new(state, cx)
        });
        let laddered = |id: &str, label: &str| {
            let mut model = bare_model(id, label);
            model.reasoning_levels = vec![
                ReasoningLevel::Low,
                ReasoningLevel::Medium,
                ReasoningLevel::High,
            ];
            model
        };
        handle
            .update(cx, |picker, _, cx| {
                picker.harnesses = Loadable::Ready(vec![
                    descriptor(HarnessId::Codex, "Codex"),
                    descriptor(HarnessId::ClaudeCode, "Claude"),
                ]);
                picker.models.insert(
                    HarnessId::Codex,
                    Loadable::Ready(vec![laddered("gpt-a", "A"), laddered("gpt-b", "B")]),
                );
                picker.models.insert(
                    HarnessId::ClaudeCode,
                    Loadable::Ready(vec![laddered("opus", "Opus")]),
                );
                picker.pick_harness(HarnessId::Codex, cx);
                picker.pick_model("gpt-b".into(), cx);
                picker.pick_reasoning(ReasoningLevel::Low, cx);
                picker.pick_compact_provider(HarnessId::ClaudeCode, cx);
                picker.pick_reasoning(ReasoningLevel::High, cx);

                picker.pick_compact_provider(HarnessId::Codex, cx);
                assert_eq!(picker.resolved(cx).model.as_deref(), Some("gpt-b"));
                assert_eq!(picker.effective_reasoning(cx), Some(ReasoningLevel::Low));

                picker.pick_model("gpt-a".into(), cx);
                assert_eq!(picker.effective_reasoning(cx), Some(ReasoningLevel::High));
                picker.pick_compact_provider(HarnessId::ClaudeCode, cx);
                assert_eq!(picker.resolved(cx).model.as_deref(), Some("opus"));
                assert_eq!(picker.effective_reasoning(cx), Some(ReasoningLevel::High));

                picker.show_compact_models(cx);
                assert_eq!(
                    picker.compact_groups(cx),
                    vec![
                        (Some(HarnessId::Codex), 0),
                        (Some(HarnessId::ClaudeCode), 2)
                    ]
                );
                picker.toggle_model_favorite(HarnessId::Codex, "gpt-a", cx);
                assert_eq!(
                    picker.compact_groups(cx),
                    vec![
                        (None, 0),
                        (Some(HarnessId::Codex), 1),
                        (Some(HarnessId::ClaudeCode), 2),
                    ]
                );
                let rows = picker.model_rows(cx);
                assert_eq!(
                    (rows[0].harness, rows[0].model.id.as_str()),
                    (HarnessId::Codex, "gpt-a")
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn compact_picker_shares_selection_reset_and_thread_restrictions(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            cx.set_global(Theme::dark());
            let mut settings = crate::settings::UiSettings::default();
            settings.compact_model_picker = true;
            crate::settings::init(settings, dir.path(), cx);
        });
        let handle = cx.add_window(|_, cx| {
            let state = cx.new(|_| AppState::new());
            let mut picker = Pickers::new(state, cx);
            picker.config.harness = Some(HarnessId::Codex);
            picker.config.model = Some("codex-model".into());
            picker.harnesses = Loadable::Ready(vec![
                descriptor(HarnessId::Codex, "Codex"),
                descriptor(HarnessId::ClaudeCode, "Claude"),
            ]);
            let mut model = bare_model("codex-model", "Codex model");
            model.reasoning_levels = vec![ReasoningLevel::Low, ReasoningLevel::High];
            picker
                .models
                .insert(HarnessId::Codex, Loadable::Ready(vec![model]));
            picker.models.insert(
                HarnessId::ClaudeCode,
                Loadable::Ready(vec![bare_model("claude-model", "Claude model")]),
            );
            picker
        });
        handle
            .update(cx, |picker, window, cx| {
                picker.open_model_menu(window, cx);
                assert!(!picker.compact_model_list);

                picker.show_compact_models(cx);
                assert_eq!(picker.model_rows_len(cx), 2);
                assert_eq!(picker.model_rows(cx)[0].harness, HarnessId::Codex);
                assert_eq!(picker.model_rows(cx)[1].harness, HarnessId::ClaudeCode);

                picker
                    .search
                    .update(cx, |input, cx| input.set_text("Claude", cx));
                assert_eq!(picker.model_rows_len(cx), 1);
                assert_eq!(picker.model_rows(cx)[0].harness, HarnessId::ClaudeCode);
                picker.activate_model_index(0, cx);
                assert!(!picker.compact_model_list);
                assert_eq!(picker.resolved(cx).harness, Some(HarnessId::ClaudeCode));
                assert_eq!(picker.resolved(cx).model.as_deref(), Some("claude-model"));
                picker.pick_harness(HarnessId::Codex, cx);

                picker.show_compact_models(cx);
                picker.activate_model_index(1, cx);
                assert_eq!(picker.resolved(cx).harness, Some(HarnessId::ClaudeCode));
                picker.pick_harness(HarnessId::Codex, cx);

                picker.pick_compact_provider(HarnessId::ClaudeCode, cx);
                assert!(!picker.compact_model_list);
                assert_eq!(picker.resolved(cx).harness, Some(HarnessId::ClaudeCode));
                assert_eq!(picker.resolved(cx).model.as_deref(), Some("claude-model"));
                picker.pick_harness(HarnessId::Codex, cx);
                picker.pick_model("codex-model".into(), cx);
                picker.pick_reasoning(ReasoningLevel::Low, cx);
                assert_eq!(picker.config.model.as_deref(), Some("codex-model"));
                picker.state.update(cx, |state, cx| {
                    state.selected_chat = Some("thread".into());
                    state.apply_sessions(vec![running_session("thread")]);
                    cx.notify();
                });
                picker.show_compact_models(cx);
                assert_eq!(picker.model_rows_len(cx), 1);
                assert_eq!(picker.rail_descriptors(cx)[0].id, HarnessId::Codex);
                picker
                    .search
                    .update(cx, |input, cx| input.set_text("Claude", cx));
                assert_eq!(picker.model_rows_len(cx), 0);
                picker.search.update(cx, |input, cx| input.set_text("", cx));

                assert_eq!(picker.compact_groups(cx), vec![(Some(HarnessId::Codex), 0)]);
                picker.compact_model_list = false;
                picker.focus_on_mount = true;
            })
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
            .unwrap();
        handle
            .read_with(cx, |picker, _| assert!(picker.effort_bounds.is_some()))
            .unwrap();
        handle
            .update(cx, |picker, _, cx| {
                picker.show_compact_models(cx);
                picker
                    .search
                    .update(cx, |input, cx| input.set_text("no-matching-model", cx));
                picker.active = 0;
                picker.activate_model_row(cx);
                assert!(
                    picker.setting_menu.is_none(),
                    "Empty search must not activate hidden settings"
                );
                picker.search.update(cx, |input, cx| input.set_text("", cx));
            })
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| window.draw(cx).clear())
            .unwrap();
    }

    #[test]
    fn compact_all_models_keeps_favorites_first_in_catalog_and_search() {
        let descriptors = vec![
            descriptor(HarnessId::ClaudeCode, "Claude"),
            descriptor(HarnessId::Codex, "Codex"),
        ];
        let claude = vec![
            bare_model("plain-a", "Model A"),
            bare_model("star-a", "My Model A"),
        ];
        let codex = vec![
            bare_model("plain-b", "Model B"),
            bare_model("star-b", "My Model B"),
        ];
        for query in ["", "model"] {
            let rows = scoped_model_rows(
                query,
                ModelRail::All,
                Some(HarnessId::Codex),
                &descriptors,
                |harness| match harness {
                    HarnessId::ClaudeCode => Some(claude.as_slice()),
                    HarnessId::Codex => Some(codex.as_slice()),
                    _ => None,
                },
                |_, id| id.starts_with("star"),
            );
            assert_eq!(
                rows.iter()
                    .map(|row| row.model.id.as_str())
                    .collect::<Vec<_>>(),
                vec!["star-a", "star-b", "plain-a", "plain-b"]
            );
        }
    }

    #[test]
    fn tab_search_never_leaves_the_viewed_harness() {
        let descriptors = vec![
            descriptor(HarnessId::ClaudeCode, "Claude Code"),
            descriptor(HarnessId::Codex, "Codex"),
        ];
        let claude = vec![bare_model("fable-5", "Fable 5")];
        let codex = vec![bare_model("gpt-fable", "Fable (Codex)")];
        let models_for = |harness: HarnessId| -> Option<&[Model]> {
            match harness {
                HarnessId::ClaudeCode => Some(claude.as_slice()),
                HarnessId::Codex => Some(codex.as_slice()),
                _ => None,
            }
        };

        let rows = scoped_model_rows(
            "fable",
            ModelRail::Harness,
            Some(HarnessId::ClaudeCode),
            &descriptors,
            models_for,
            |_, _| false,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].harness, HarnessId::ClaudeCode);
        assert_eq!(rows[0].model.id, "fable-5");
    }

    #[test]
    fn favorites_tab_search_ranks_only_starred_rows() {
        let descriptors = vec![
            descriptor(HarnessId::ClaudeCode, "Claude Code"),
            descriptor(HarnessId::Codex, "Codex"),
        ];
        let claude = vec![bare_model("fable-5", "Fable 5")];
        let codex = vec![bare_model("gpt-fable", "Fable (Codex)")];
        let models_for = |harness: HarnessId| -> Option<&[Model]> {
            match harness {
                HarnessId::ClaudeCode => Some(claude.as_slice()),
                HarnessId::Codex => Some(codex.as_slice()),
                _ => None,
            }
        };
        let starred =
            |harness: HarnessId, model: &str| harness == HarnessId::Codex && model == "gpt-fable";
        let rows = scoped_model_rows(
            "fable",
            ModelRail::Favorites,
            Some(HarnessId::ClaudeCode),
            &descriptors,
            models_for,
            starred,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].harness, HarnessId::Codex);

        let rows = scoped_model_rows(
            "",
            ModelRail::Favorites,
            Some(HarnessId::ClaudeCode),
            &descriptors,
            models_for,
            starred,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].model.id, "gpt-fable");
    }

    #[test]
    fn harness_tab_lists_stars_first_and_description_still_matches() {
        let descriptors = vec![descriptor(HarnessId::Opencode, "opencode")];
        let mut provider_a = bare_model("glm-5.2-a", "GLM-5.2");
        provider_a.description = Some("Anthropic".into());
        let mut provider_b = bare_model("glm-5.2-b", "GLM-5.2");
        provider_b.description = Some("Baseten".into());
        let models = vec![provider_a, provider_b];
        let models_for = |harness: HarnessId| -> Option<&[Model]> {
            (harness == HarnessId::Opencode).then_some(models.as_slice())
        };
        let starred = |harness: HarnessId, model: &str| {
            harness == HarnessId::Opencode && model == "glm-5.2-b"
        };

        let rows = scoped_model_rows(
            "",
            ModelRail::Harness,
            Some(HarnessId::Opencode),
            &descriptors,
            models_for,
            starred,
        );
        assert_eq!(rows[0].model.id, "glm-5.2-b");
        assert_eq!(rows[1].model.id, "glm-5.2-a");

        let rows = scoped_model_rows(
            "baseten",
            ModelRail::Harness,
            Some(HarnessId::Opencode),
            &descriptors,
            models_for,
            starred,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].model.id, "glm-5.2-b");
    }

    #[test]
    fn only_same_named_rows_are_ambiguous() {
        let descriptors = vec![
            descriptor(HarnessId::Opencode, "opencode"),
            descriptor(HarnessId::Devin, "Devin"),
        ];
        let mut glm_a = bare_model("glm-a", "GLM-5.2");
        glm_a.description = Some("Anthropic".into());
        let mut glm_b = bare_model("glm-b", "GLM-5.2");
        glm_b.description = Some("Baseten".into());
        let opencode = vec![glm_a, glm_b, bare_model("kimi", "Kimi")];
        let devin = vec![bare_model("glm", "GLM-5.2")];
        let mut rows = scoped_model_rows(
            "",
            ModelRail::Favorites,
            None,
            &descriptors,
            |harness| match harness {
                HarnessId::Opencode => Some(opencode.as_slice()),
                HarnessId::Devin => Some(devin.as_slice()),
                _ => None,
            },
            |_, _| true,
        );
        mark_ambiguous(&mut rows);
        let flags: Vec<_> = rows
            .iter()
            .map(|r| (r.model.id.as_str(), r.ambiguous))
            .collect();
        assert!(flags.contains(&("glm-a", true)));
        assert!(flags.contains(&("glm-b", true)));
        assert!(flags.contains(&("kimi", false)));
        assert!(
            flags.contains(&("glm", false)),
            "other harness: not a clash"
        );
    }

    #[test]
    fn normalize_drops_default_alias_and_folds_orphan_1m_rows() {
        let models = normalize_model_rows(
            HarnessId::Codex,
            vec![
                bare_model("default", "Default (recommended)"),
                bare_model("titan[1m]", "Titan (1M context)"),
                bare_model("gpt-x-9[1m]", "GPT X-9"),
                bare_model("nano", "Nano"),
            ],
        );
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["titan", "gpt-x-9", "nano"]
        );
        assert_eq!(models[0].label, "Titan");
        assert_eq!(models[1].label, "GPT X-9");

        assert!(
            models[0]
                .options
                .iter()
                .any(|o| o.id == "contextWindow" && o.default_choice == "1m")
        );
        assert!(models[2].options.is_empty());

        let only_default =
            normalize_model_rows(HarnessId::Codex, vec![bare_model("default", "Default")]);
        assert_eq!(only_default.len(), 1);

        let paired = normalize_model_rows(
            HarnessId::Codex,
            vec![
                bare_model("titan-5", "Titan 5"),
                bare_model("titan-5[1m]", "Titan 5 (1M)"),
            ],
        );
        assert_eq!(paired.len(), 1);
        assert_eq!(paired[0].id, "titan-5");

        let clean = vec![bare_model("titan-5", "Titan 5")];
        assert_eq!(normalize_model_rows(HarnessId::Codex, clean.clone()), clean);
    }

    #[test]
    fn normalize_gives_claude_rows_their_versioned_catalog_labels() {
        let models = normalize_model_rows(
            HarnessId::ClaudeCode,
            vec![
                bare_model("default", "Default (recommended)"),
                bare_model("opus[1m]", "Opus (1M context)"),
                bare_model("claude-fable-5[1m]", "Fable"),
                bare_model("sonnet", "Sonnet"),
                bare_model("haiku", "Haiku"),
                bare_model("claude-nova-1", "Nova 1"),
            ],
        );
        assert_eq!(
            models.iter().map(|m| m.label.as_str()).collect::<Vec<_>>(),
            vec!["Opus 5.6", "Fable 5", "Sonnet 5.6", "Haiku 5.5", "Nova 1"]
        );
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["opus", "claude-fable-5", "sonnet", "haiku", "claude-nova-1"]
        );
    }

    #[test]
    fn remembered_picks_keep_only_offered_options() {
        let mut model = bare_model("opus", "Opus");
        model.options = vec![ModelOption {
            id: "context".into(),
            label: "Context window".into(),
            choices: vec![
                ModelOptionChoice {
                    id: "standard".into(),
                    label: "Standard".into(),
                },
                ModelOptionChoice {
                    id: "1m".into(),
                    label: "1M".into(),
                },
            ],
            default_choice: "standard".into(),
        }];
        let mut remembered = serde_json::Map::new();
        remembered.insert("context".into(), serde_json::Value::String("1m".into()));
        remembered.insert("fastMode".into(), serde_json::Value::String("on".into()));
        let mut stale = remembered.clone();
        stale.insert("context".into(), serde_json::Value::String("2m".into()));
        let mut want = serde_json::Map::new();
        want.insert("context".into(), serde_json::Value::String("1m".into()));
        assert_eq!(offered_options(&model, remembered), want);
        assert!(offered_options(&model, stale).is_empty());
    }

    #[test]
    fn folder_paths_and_breadcrumbs() {
        assert_eq!(parent_path("/home/w/dev"), Some("/home/w".to_string()));
        assert_eq!(parent_path("/home"), Some("/".to_string()));
        assert_eq!(parent_path("/home/"), Some("/".to_string()));
        assert_eq!(parent_path("/"), None);
        assert_eq!(parent_path(""), None);
        assert_eq!(child_path("/home", "w"), "/home/w");
        assert_eq!(child_path("/", "home"), "/home");
        let crumbs = breadcrumbs("/home/w/dev");
        let labels: Vec<&str> = crumbs.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, ["/", "home", "w", "dev"]);
        assert_eq!(crumbs[2].1, "/home/w");
        assert_eq!(breadcrumbs("/").len(), 1);
    }

    #[test]
    fn windows_folder_paths_and_breadcrumbs() {
        assert_eq!(
            parent_path(r"D:\Random\space"),
            Some(r"D:\Random".to_string())
        );
        assert_eq!(parent_path(r"D:\Random"), Some(r"D:\".to_string()));
        assert_eq!(parent_path(r"D:\Random\"), Some(r"D:\".to_string()));
        assert_eq!(parent_path(r"D:\"), None);
        assert_eq!(parent_path("D:"), None);
        assert_eq!(child_path(r"D:\", "Random"), r"D:\Random");
        assert_eq!(child_path(r"D:\Random", "space"), r"D:\Random\space");
        let crumbs = breadcrumbs(r"D:\Random\space");
        let labels: Vec<&str> = crumbs.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(labels, [r"D:\", "Random", "space"]);
        assert_eq!(crumbs[0].1, r"D:\");
        assert_eq!(crumbs[1].1, r"D:\Random");
        assert_eq!(breadcrumbs(r"D:\").len(), 1);
        assert!(!is_windows_path("/D:/x"));
        assert!(!is_windows_path("ab:/x"));
    }

    #[test]
    fn extended_and_unc_folder_navigation_preserves_roots() {
        for root in [r"\\?\D:\", r"\\server\share\", r"\\?\UNC\server\share\"] {
            let folder = format!("{root}projects\\space");
            let parent = format!("{root}projects");
            assert_eq!(parent_path(&folder), Some(parent.clone()));
            assert_eq!(parent_path(&parent), Some(root.to_owned()));
            assert_eq!(parent_path(root), None);
            assert_eq!(child_path(&parent, "space"), folder);
            let crumbs = breadcrumbs(&folder);
            assert_eq!(
                crumbs,
                vec![
                    (root.to_owned(), root.to_owned()),
                    ("projects".into(), parent),
                    ("space".into(), folder.clone()),
                ]
            );
            assert!(is_typed_path(&folder));
            assert_eq!(
                typed_path_target(&format!("{folder}\\"), None),
                Some(folder)
            );
            assert_eq!(typed_path_target(root, None), Some(root.to_owned()));
        }

        assert!(!is_windows_path(r"\\server"));
        assert!(!is_windows_path(r"\\server\\repo"));
        assert!(!is_windows_path(r"\\.\C:\repo"));
        assert!(!is_windows_path(r"\\?\Volume{123}\repo"));
    }

    #[test]
    fn windows_folder_identity_handles_prefixes_without_changing_posix_names() {
        assert!(same_folder_path(
            r"C:\Users\User\repo",
            r"\\?\C:\Users\User\repo"
        ));
        assert!(same_folder_path(
            r"C:/Users/User/repo/",
            r"\\?\C:\Users\User\repo"
        ));
        assert!(same_folder_path(
            r"\\server\share\repo",
            r"\\?\UNC\server\share\repo"
        ));
        assert!(!same_folder_path(
            r"\\server\share\repo",
            r"\\server\other\repo"
        ));
        assert!(!same_folder_path(r"C:\repo", r"D:\repo"));
        assert!(!same_folder_path(r"C:\Repo", r"C:\repo"));

        assert!(same_folder_path(r"c:\Users\User", r"C:\Users\User"));
        assert!(same_folder_path(r"c:/Users/User/", r"\\?\C:\Users\User"));
        assert!(same_folder_path(r"\\?\c:\repo.", r"\\?\C:\repo."));
        assert!(same_folder_path(r"d:\", r"D:\"));
        assert!(!same_folder_path(r"c:\users\user", r"C:\Users\User"));

        for name in ["repo.", "repo ", "..", "NUL.txt", "COM¹"] {
            assert!(!same_folder_path(
                &format!(r"C:\{name}"),
                &format!(r"\\?\C:\{name}")
            ));
        }
        for path in [
            "/home/user/repo",
            "/Users/User/repo",
            r"/tmp/name\with\backslashes",
            "//server/share",
        ] {
            assert_eq!(folder_path_key(path), path);
        }
        assert!(!same_folder_path("/home/User", "/home/user"));
    }

    #[test]
    fn home_relative_jumps_use_the_remote_windows_separator() {
        for home in [
            r"C:\Users\User",
            r"\\?\C:\Users\User",
            r"\\server\share\User",
            r"\\?\UNC\server\share\User",
        ] {
            assert_eq!(
                typed_path_target("~/code/space/", Some(home)),
                Some(format!("{home}\\code\\space"))
            );
            assert_eq!(
                typed_path_target(r"~\code\space\", Some(home)),
                Some(format!("{home}\\code\\space"))
            );
        }
        assert_eq!(
            typed_path_target("~/code", Some("/home/user")),
            Some("/home/user/code".into())
        );
        assert_eq!(
            typed_path_target("~/code", Some("/Users/User")),
            Some("/Users/User/code".into())
        );
        assert_eq!(typed_path_target(r"~\code", Some("/home/user")), None);
    }

    #[test]
    fn completion_prefix_lengths() {
        assert_eq!(completion_prefix_len("Documents", "doc"), Some(3));
        assert_eq!(&"Documents"[3..], "uments");
        assert_eq!(completion_prefix_len("space", "space"), Some(5));
        assert_eq!(completion_prefix_len("space", ""), Some(0));
        assert_eq!(completion_prefix_len("space", "dev"), None);

        assert_eq!(completion_prefix_len("dev", "devel"), None);

        assert_eq!(completion_prefix_len("héllo", "hé"), Some(3));
        assert_eq!(&"héllo"[3..], "llo");
    }

    #[test]
    fn segment_target_resolution() {
        let names = ["github", "GitHub", "worktree"];

        assert_eq!(segment_target(&names, "GitHub"), Some(1));
        assert_eq!(segment_target(&names, "github"), Some(0));

        assert_eq!(segment_target(&names, "WORKTREE"), Some(2));

        assert_eq!(segment_target(&names, "work"), Some(2));
        assert_eq!(segment_target(&names, "g"), None);
        assert_eq!(segment_target(&names, "x"), None);
    }

    #[test]
    fn typed_path_target_expands_absolute_and_home_paths() {
        let home = Some("/home/user");
        assert_eq!(typed_path_target("/disk2/", home), Some("/disk2".into()));
        assert_eq!(
            typed_path_target("/disk2/projects", home),
            Some("/disk2/projects".into())
        );
        assert_eq!(typed_path_target("/", home), Some("/".into()));
        assert_eq!(typed_path_target("~", home), Some("/home/user".into()));
        assert_eq!(typed_path_target("~/", home), Some("/home/user".into()));
        assert_eq!(
            typed_path_target("~/github/", home),
            Some("/home/user/github".into())
        );

        assert_eq!(typed_path_target("~x", home), None);
        assert_eq!(typed_path_target("src", home), None);

        assert_eq!(typed_path_target("~/github", None), None);
        assert_eq!(typed_path_target("/disk2", None), Some("/disk2".into()));
    }

    #[test]
    fn typed_path_target_accepts_windows_drive_paths() {
        let home = Some(r"C:\Users\user");
        assert_eq!(typed_path_target(r"D:\", home), Some(r"D:\".into()));
        assert_eq!(typed_path_target("D:", home), Some(r"D:\".into()));
        assert_eq!(typed_path_target("D:/", home), Some(r"D:\".into()));
        assert_eq!(
            typed_path_target(r"D:\Random\space\", home),
            Some(r"D:\Random\space".into())
        );

        assert_eq!(
            typed_path_target("D:/Random/space", None),
            Some(r"D:\Random\space".into())
        );
        assert!(is_typed_path(r"D:\x"));
        assert!(is_typed_path("/x") && is_typed_path("~"));
        assert!(!is_typed_path("src") && !is_typed_path("ab:/x"));
    }

    #[test]
    fn pasted_paths_lose_quotes_and_shell_escapes() {
        let clean = |text| clean_typed_path(text, false);
        assert_eq!(clean("  /Users/user/code \n"), "/Users/user/code");
        assert_eq!(clean("'/Users/user/My Code'"), "/Users/user/My Code");
        assert_eq!(clean("\"~/My Code\""), "~/My Code");

        assert_eq!(
            clean(r"/Users/user/My\ Code\ \(old\)"),
            "/Users/user/My Code (old)"
        );

        assert_eq!(clean("'/tmp/x\""), "'/tmp/x\"");

        assert_eq!(clean(r"D:\Random\space"), r"D:\Random\space");
        assert_eq!(clean_typed_path(r"'..\site'", true), r"..\site");
        assert_eq!(clean_typed_path(r"~\code", true), r"~\code");
    }

    #[test]
    fn typed_paths_resolve_dots_home_and_the_open_folder() {
        let (base, home) = (Some("/home/user/code"), Some("/home/user"));
        let resolve = |text| resolve_typed_path(text, base, home, false);
        assert_eq!(resolve("/srv//data/"), Some("/srv/data".into()));
        assert_eq!(resolve("~/code/../notes"), Some("/home/user/notes".into()));
        assert_eq!(resolve("~"), Some("/home/user".into()));

        assert_eq!(
            resolve("space/src"),
            Some("/home/user/code/space/src".into())
        );
        assert_eq!(resolve("../site"), Some("/home/user/site".into()));
        assert_eq!(resolve("./"), Some("/home/user/code".into()));

        assert_eq!(resolve("/../../etc"), Some("/etc".into()));
        assert_eq!(resolve("/"), Some("/".into()));
        assert_eq!(resolve("  "), None);

        assert_eq!(resolve_typed_path("~/code", base, None, false), None);
        assert_eq!(resolve_typed_path("code", None, home, false), None);
        assert_eq!(
            resolve_typed_path("/srv/data", None, None, false),
            Some("/srv/data".into())
        );

        let written = escape_typed_path(r"/home/user/a\b/", false);
        assert_eq!(written, r"/home/user/a\\b/");
        assert_eq!(resolve(written.as_str()), Some(r"/home/user/a\b".into()));
    }

    #[test]
    fn typed_windows_paths_resolve_on_any_client() {
        let (base, home) = (Some(r"C:\Users\User\code"), Some(r"C:\Users\User"));
        let resolve = |text| resolve_typed_path(text, base, home, false);

        assert_eq!(resolve(r"\Projects"), Some(r"C:\Projects".into()));
        assert_eq!(resolve("/Projects"), Some(r"C:\Projects".into()));
        assert_eq!(resolve("D:work"), Some(r"D:\work".into()));

        assert_eq!(
            resolve("//nas/projects/app"),
            Some(r"\\nas\projects\app".into())
        );
        assert_eq!(escape_typed_path(r"C:\a", false), r"C:\a");

        assert_eq!(resolve_typed_path("/code", None, None, true), None);
        assert_eq!(resolve(r"D:\Random\..\space\"), Some(r"D:\space".into()));
        assert_eq!(
            resolve("D:/Random/./space"),
            Some(r"D:\Random\space".into())
        );
        assert_eq!(resolve(r"~\notes"), Some(r"C:\Users\User\notes".into()));
        assert_eq!(resolve(r"..\site"), Some(r"C:\Users\User\site".into()));
        assert_eq!(resolve(r"C:\.."), Some(r"C:\".into()));
        assert_eq!(
            resolve(r"\\server\share\team\..\repo"),
            Some(r"\\server\share\repo".into())
        );

        assert_eq!(normalize_browser_path(r"\\?\D:\a\..\b"), r"\\?\D:\a\..\b");
    }

    #[test]
    fn typed_paths_split_at_the_name_being_typed() {
        let split = |text| split_typed_leaf(text, false);
        assert_eq!(split("/home/user/co"), ("/home/user/", "co"));
        assert_eq!(split("~/"), ("~/", ""));
        assert_eq!(split("code"), ("", "code"));
        assert_eq!(split(r"D:\Random\ze"), (r"D:\Random\", "ze"));
        assert_eq!(split("D:/Random/ze"), ("D:/Random/", "ze"));

        assert_eq!(split(r"/tmp/a\b"), ("/tmp/", r"a\b"));
        assert_eq!(split_typed_leaf(r"code\ze", true), (r"code\", "ze"));
        assert_eq!(split_typed_leaf(r"~\co", true), (r"~\", "co"));
    }

    #[test]
    fn browser_navigation_reducer() {
        let listing = FolderListing {
            path: "/home/w".into(),
            entries: vec![
                FolderEntry {
                    name: "notes.txt".into(),
                    is_dir: false,
                    is_repo: false,
                },
                FolderEntry {
                    name: "dev".into(),
                    is_dir: true,
                    is_repo: false,
                },
                FolderEntry {
                    name: "space".into(),
                    is_dir: true,
                    is_repo: true,
                },
            ],
            truncated: false,
        };

        assert_eq!(browser_rows(&listing).len(), 2);
        assert_eq!(browser_rows(&listing)[1].name, "space");
    }

    #[test]
    fn resolved_chat_config_requires_harness() {
        let mut resolved = ResolvedRunConfig::default();
        assert!(resolved.chat_config().is_none());
        resolved.harness = Some(HarnessId::ClaudeCode);
        resolved.model = Some("opus".into());
        resolved.reasoning = Some(ReasoningLevel::High);
        let config = resolved.chat_config().expect("harness set");
        assert_eq!(config.harness, HarnessId::ClaudeCode);
        assert_eq!(config.model.as_deref(), Some("opus"));
        assert_eq!(config.sandbox, SandboxLevel::WorkspaceWrite);
    }

    #[test]
    fn default_model_is_first_catalog_row() {
        let models = vec![
            Model {
                id: "flagship".into(),
                label: "Flagship".into(),
                description: None,
                reasoning_levels: vec![],
                options: vec![],
            },
            Model {
                id: "fast".into(),
                label: "Fast".into(),
                description: None,
                reasoning_levels: vec![],
                options: vec![],
            },
        ];
        assert_eq!(default_model(&models).map(|m| &*m.id), Some("flagship"));
        assert!(default_model(&[]).is_none());
    }

    #[test]
    fn default_reasoning_prefers_high_then_medium() {
        use ReasoningLevel::*;

        assert_eq!(
            default_reasoning(&[Low, Medium, High, XHigh, Max, Ultracode, Ultrathink]),
            Some(High)
        );
        assert_eq!(default_reasoning(&[Low, Medium, High, Max]), Some(High));

        assert_eq!(default_reasoning(&[Minimal, Low, Medium]), Some(Medium));

        assert_eq!(default_reasoning(&[Minimal, Low]), Some(Minimal));

        assert_eq!(default_reasoning(&[]), None);
    }

    #[test]
    fn clamp_reasoning_keeps_offered_levels_and_heals_foreign_ones() {
        use ReasoningLevel::*;
        let ladder = [Low, Medium, High, Max];

        assert_eq!(clamp_reasoning(Some(Max), &ladder), Some(Max));

        assert_eq!(clamp_reasoning(Some(XHigh), &ladder), Some(High));

        assert_eq!(clamp_reasoning(None, &ladder), Some(High));
        assert_eq!(clamp_reasoning(Some(High), &[]), None);
    }

    #[test]
    fn mock_harness_hidden_unless_alone() {
        let descriptor = |id: HarnessId, name: &str| HarnessDescriptor {
            id,
            name: name.into(),
            supports_steering: true,
            steering_mode: space_proto::SteeringMode::StepBoundary,
            reasoning_levels: vec![],
            installed: true,
            can_install: false,
            enabled: None,
            access_modes: Vec::new(),
            supports_plan: false,
        };
        let mixed = vec![
            descriptor(HarnessId::Mock, "Mock"),
            descriptor(HarnessId::ClaudeCode, "Claude Code"),
        ];

        let visible = visible_harnesses_impl(&mixed, false);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, HarnessId::ClaudeCode);
        let only_mock = vec![descriptor(HarnessId::Mock, "Mock")];
        assert_eq!(visible_harnesses_impl(&only_mock, false).len(), 1);

        assert_eq!(visible_harnesses_impl(&mixed, true).len(), 2);
        assert_eq!(visible_harnesses_impl(&mixed, true)[0].id, HarnessId::Mock);
    }

    #[test]
    fn offered_harnesses_follow_the_catalog_enabled_flags() {
        let descriptor = |id: HarnessId, name: &str, enabled: Option<bool>| HarnessDescriptor {
            id,
            name: name.into(),
            supports_steering: true,
            steering_mode: space_proto::SteeringMode::StepBoundary,
            reasoning_levels: vec![],
            installed: true,
            can_install: false,
            enabled,
            access_modes: Vec::new(),
            supports_plan: false,
        };
        let catalog = |claude: Option<bool>, codex: Option<bool>, grok: Option<bool>| {
            vec![
                descriptor(HarnessId::Mock, "Mock", Some(false)),
                descriptor(HarnessId::ClaudeCode, "Claude Code", claude),
                descriptor(HarnessId::Codex, "Codex", codex),
                descriptor(HarnessId::Grok, "Grok", grok),
            ]
        };

        let offered = offered_harnesses_impl(&catalog(None, None, None), false);
        assert_eq!(
            offered.iter().map(|d| d.id).collect::<Vec<_>>(),
            vec![HarnessId::ClaudeCode, HarnessId::Codex, HarnessId::Grok]
        );

        let offered = offered_harnesses_impl(&catalog(Some(true), Some(false), Some(true)), false);
        assert_eq!(
            offered.iter().map(|d| d.id).collect::<Vec<_>>(),
            vec![HarnessId::ClaudeCode, HarnessId::Grok]
        );

        let offered = offered_harnesses_impl(&catalog(Some(true), Some(false), None), true);
        assert_eq!(
            offered.iter().map(|d| d.id).collect::<Vec<_>>(),
            vec![HarnessId::Mock, HarnessId::ClaudeCode, HarnessId::Grok]
        );

        let offered =
            offered_harnesses_impl(&catalog(Some(false), Some(false), Some(false)), false);
        assert!(offered.is_empty());

        let mut missing = catalog(None, None, None);
        missing.iter_mut().for_each(|d| d.installed = false);
        assert!(offered_harnesses_impl(&missing, false).is_empty());
    }

    #[test]
    fn offered_harnesses_require_an_installed_cli() {
        let descriptor =
            |id: HarnessId, name: &str, enabled: Option<bool>, installed: bool| HarnessDescriptor {
                id,
                name: name.into(),
                supports_steering: true,
                steering_mode: space_proto::SteeringMode::StepBoundary,
                reasoning_levels: vec![],
                installed,
                can_install: false,
                enabled,
                access_modes: Vec::new(),
                supports_plan: false,
            };

        let catalog = vec![
            descriptor(HarnessId::ClaudeCode, "Claude Code", Some(true), false),
            descriptor(HarnessId::Codex, "Codex", Some(true), false),
            descriptor(HarnessId::Grok, "Grok", Some(true), true),
        ];
        let offered = offered_harnesses_impl(&catalog, false);
        assert_eq!(
            offered.iter().map(|d| d.id).collect::<Vec<_>>(),
            vec![HarnessId::Grok]
        );

        let catalog = vec![
            descriptor(HarnessId::ClaudeCode, "Claude Code", Some(true), false),
            descriptor(HarnessId::Codex, "Codex", Some(false), false),
            descriptor(HarnessId::Grok, "Grok", Some(false), true),
        ];
        let offered = offered_harnesses_impl(&catalog, false);
        assert!(offered.is_empty());
    }
}

#[cfg(feature = "project-palette-fixture")]
impl Pickers {
    pub(crate) fn fixture_model_catalog(&mut self, cx: &mut Context<Self>) {
        if matches!(self.models.get(&HarnessId::Codex), Some(Loadable::Ready(_))) {
            return;
        }
        self.config.harness = Some(HarnessId::Codex);
        self.config.model = Some("gpt-5.4".into());
        self.harnesses = Loadable::Ready(serde_json::from_value(serde_json::json!([
            {"id":"codex","name":"Codex","supportsSteering":true,"steeringMode":"step-boundary","reasoningLevels":[]}
        ])).unwrap());
        self.models.insert(HarnessId::Codex, Loadable::Ready(serde_json::from_value(serde_json::json!([
            {"id":"gpt-5.4","label":"GPT-5.4","description":"For complex coding and reasoning", "reasoningLevels":["low","medium","high","xhigh"], "options":[
                {"id":"context-window","label":"Context window","defaultChoice":"standard","choices":[{"id":"standard","label":"Standard"},{"id":"1m","label":"1M tokens"}]},
                {"id":"service-tier","label":"Service tier","defaultChoice":"auto","choices":[{"id":"auto","label":"Standard"},{"id":"fast","label":"Fast"}]}
            ]},
            {"id":"gpt-5.3-codex","label":"GPT-5.3 Codex","description":"Optimized for agentic coding"},
            {"id":"gpt-5.2","label":"GPT-5.2","description":"General purpose reasoning"},
            {"id":"gpt-5.1-codex-mini","label":"GPT-5.1 Codex Mini","description":"Fast, efficient coding"}
        ])).unwrap()));
        self.catalog_rev += 1;
        cx.notify();
    }
}
